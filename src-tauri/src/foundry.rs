//! THE FOUNDRY — LoRA training bridge for the Tulpa engine workspace.
//!
//! Tulpa Studio's FOUNDRY tab drives the REAL local training stack in the
//! Tulpa engine workspace (`TULPA_WEIGHTS_HOME` — see paths.rs):
//!
//!   foundry_datasets() -> scan datasets/*/ for pairs*.jsonl (dropdown)
//!   foundry_busy()     -> is a pipeline running? (flock probe on
//!                         logs/pipeline.lock + pgrep belt-and-braces)
//!   foundry_train(..)  -> write configs/foundry_<ts>.yaml (shape of
//!                         configs/<name>.yaml) and launch
//!                         scripts/foundry_pipeline.sh via `setsid nohup`.
//!                         HONOURS DRY_RUN=1/true: writes the config, returns
//!                         the exact command it WOULD have run, spawns nothing.
//!   foundry_tail(n)    -> last N lines of the train log (train_log_path) + parsed
//!                         loss series for the sparkline.
//!   foundry_stop()     -> clean stop: SIGINT then SIGTERM to
//!                         `llamafactory-cli train` ONLY (never broader).
//!
//! Single-instance safety: foundry_pipeline.sh takes the SAME flock the
//! overnight pipeline holds, so the two can never train simultaneously.

use serde::Serialize;
use std::io::Seek;
use std::path::PathBuf;
use std::process::Command;

const LOCK_FILE: &str = "logs/pipeline.lock";
const STOP_PATTERN: &str = "llamafactory-cli train"; // pkill -f target, NOTHING broader

/// Everything here lives under the Tulpa engine workspace (paths.rs).
fn base_path(rel: &str) -> PathBuf {
    crate::paths::weights_home().join(rel)
}

fn dry_run() -> bool {
    std::env::var("DRY_RUN")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

// ---------------- datasets ----------------

#[derive(Serialize, Debug)]
pub struct DatasetChoice {
    /// dataset dir name, e.g. "my_character"
    pub dataset: String,
    /// jsonl file name, e.g. "pairs.jsonl"
    pub file: String,
    /// line count (training pairs)
    pub pairs: u64,
    /// "dataset/file" label for the dropdown
    pub label: String,
}

/// Scan `<BASE>/datasets/*/pairs*.jsonl` for trainable pair files.
#[tauri::command]
pub fn foundry_datasets() -> Result<Vec<DatasetChoice>, String> {
    let root = base_path("datasets");
    let mut out = Vec::new();
    let dirs = std::fs::read_dir(&root).map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    for entry in dirs.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let dname = entry.file_name().to_string_lossy().to_string();
        let files = match std::fs::read_dir(entry.path()) {
            Ok(f) => f,
            Err(_) => continue,
        };
        for f in files.flatten() {
            let fname = f.file_name().to_string_lossy().to_string();
            if !fname.starts_with("pairs") || !fname.ends_with(".jsonl") {
                continue;
            }
            let pairs = std::fs::read(f.path())
                .map(|bytes| bytes.iter().filter(|&&b| b == b'\n').count() as u64)
                .unwrap_or(0);
            out.push(DatasetChoice {
                label: format!("{}/{} ({} pairs)", dname, fname, pairs),
                dataset: dname.clone(),
                file: fname,
                pairs,
            });
        }
    }
    out.sort_by(|a, b| b.pairs.cmp(&a.pairs).then(a.label.cmp(&b.label)));
    Ok(out)
}

// ---------------- busy check ----------------

/// Probe the REAL pipeline lock (not a copy): `flock -n <lockfile> -c true`
/// acquires-and-releases instantly, so it reports free only when the running
/// pipeline does not hold it. Falls back to / additionally checks pgrep for a
/// live `llamafactory-cli train`. Returns (busy, human detail).
pub fn pipeline_busy() -> Result<(bool, String), String> {
    let lock = base_path(LOCK_FILE);
    let mut detail_parts: Vec<String> = Vec::new();
    let mut busy = false;

    if lock.exists() {
        match Command::new("flock").arg("-n").arg(&lock).arg("-c").arg("exit 0").status() {
            Ok(st) if st.success() => {} // nobody holds the lock
            Ok(_) => {
                let pid = std::fs::read_to_string(&lock)
                    .unwrap_or_default()
                    .trim()
                    .split_whitespace()
                    .next()
                    .unwrap_or("?")
                    .to_string();
                busy = true;
                detail_parts.push(format!("pipeline.lock held (pid {pid}) — a training pipeline is running"));
            }
            Err(e) => detail_parts.push(format!("(flock probe unavailable: {e})")),
        }
    }
    // Belt and braces: even with a free lock file, refuse if a python
    // trainer lives (v0.3.2: python-filtered — an echoing shell must not
    // phantom-block TRAIN).
    if !crate::memory::llamafactory_listings().is_empty() {
        busy = true;
        let first = crate::memory::llamafactory_listings()
            .first()
            .map(|(_, l)| l.chars().take(160).collect::<String>())
            .unwrap_or_default();
        detail_parts.push(format!("llamafactory-cli train running: {first}"));
    }
    let detail = if detail_parts.is_empty() {
        "idle — lock free, no trainer process".to_string()
    } else {
        detail_parts.join("; ")
    };
    Ok((busy, detail))
}

#[tauri::command]
pub fn foundry_busy() -> Result<serde_json::Value, String> {
    let (busy, detail) = pipeline_busy()?;
    Ok(serde_json::json!({ "busy": busy, "detail": detail }))
}

// ---------------- config builder ----------------

/// The engine's LoRA config shape with the FOUNDRY-chosen values substituted.
/// `template` stays TEMPLATE_PLACEHOLDER — the pipeline script patches it at
/// launch after detecting the installed llamafactory's GLM template name.
pub fn build_foundry_yaml(
    dataset: &str,
    rank: u32,
    alpha: u32,
    epochs: u32,
    lr: &str,
    cutoff: u32,
) -> String {
    // the engine workspace — resolved at runtime, never a baked-in path
    let base = crate::paths::weights_home();
    format!(
        r###"### FOUNDRY LoRA config — generated by Tulpa Studio (v0.2.0)
### dataset: {dataset} · rank {rank} · alpha {alpha} · epochs {epochs} · lr {lr} · cutoff {cutoff}
### template line is patched at launch by scripts/foundry_pipeline.sh.
model_name_or_path: {base}/models/glm-4.7-flash
trust_remote_code: true

### method
stage: sft
do_train: true
finetuning_type: lora
lora_rank: {rank}
lora_alpha: {alpha}
lora_target: all

### dataset
dataset: {dataset}
dataset_dir: {base}/datasets/{dataset}
template: TEMPLATE_PLACEHOLDER
cutoff_len: {cutoff}
val_size: 0.02
preprocessing_num_workers: 8

### output
output_dir: {base}/saves/{dataset}/lora
logging_steps: 10
save_steps: 300
plot_loss: true
overwrite_output_dir: true
report_to: none

### train
per_device_train_batch_size: 1
gradient_accumulation_steps: 16
learning_rate: {lr}
num_train_epochs: {epochs}.0
lr_scheduler_type: cosine
warmup_ratio: 0.1
bf16: true
gradient_checkpointing: true
ddp_timeout: 180000000
"###,
        dataset = dataset,
        rank = rank,
        alpha = alpha,
        epochs = epochs,
        lr = lr,
        cutoff = cutoff,
        base = base.display(),
    )
}

/// UTC "yyyymmdd_hhmmss" config-file stamp.
fn ts_for_config() -> String {
    crate::timestamp_utc_ms()[..15].to_string()
}

/// Validate + write the config, then (unless dry) launch
/// scripts/foundry_pipeline.sh detached exactly like launch_pipeline.sh does.
/// v0.3.2: dry is a PARAMETER (the #[tauri::command] wrapper reads the DRY_RUN
/// env exactly once at the app boundary) — the old per-call env read was the
/// same parallel-test race class as the TULPA_DRY_STOP incident.
#[tauri::command]
pub fn foundry_train(
    dataset: String,
    file: String,
    rank: u32,
    alpha: Option<u32>,
    epochs: u32,
    lr: String,
    cutoff: u32,
) -> Result<serde_json::Value, String> {
    foundry_train_impl(dataset, file, rank, alpha, epochs, lr, cutoff, dry_run())
}

pub fn foundry_train_impl(
    dataset: String,
    file: String,
    rank: u32,
    alpha: Option<u32>,
    epochs: u32,
    lr: String,
    cutoff: u32,
    dry: bool,
) -> Result<serde_json::Value, String> {
    // Only real pairs files found by foundry_datasets are accepted (no traversal).
    let choices = foundry_datasets()?;
    let choice = choices
        .iter()
        .find(|c| c.dataset == dataset && c.file == file)
        .ok_or_else(|| format!("unknown dataset file: {}/{}", dataset, file))?;

    if !(1..=5).contains(&epochs) {
        return Err(format!("epochs must be 1-5, got {epochs}"));
    }
    if ![8, 16, 32, 64].contains(&rank) {
        return Err(format!("rank must be one of 8/16/32/64, got {rank}"));
    }
    let lr_v: f64 = lr
        .trim()
        .parse()
        .map_err(|_| format!("learning rate {lr:?} is not a number (try 1.0e-4)"))?;
    if !(1e-7..=1e-2).contains(&lr_v) {
        return Err(format!("learning rate {lr} looks out of range (1e-7 .. 1e-2)"));
    }
    // canonical YAML float text (always a dot + exponent, e.g. 1.0e-4)
    let lr_txt = format!("{:e}", lr_v);
    let lr_txt = if lr_txt.contains('.') { lr_txt } else { lr_txt.replace('e', ".0e") };
    let alpha_v = alpha.unwrap_or(rank * 2);
    let cutoff_v = if cutoff == 0 { 2048 } else { cutoff };

    // busy? (real lock probe — refuse rather than double-train). Skipped in
    // DRY_RUN mode so the full write-config path can be verified while a real
    // pipeline trains (dry-run never spawns anything).
    if !dry {
        let (busy, detail) = pipeline_busy()?;
        if busy {
            return Err(format!("PIPELINE BUSY — {detail}"));
        }
    }

    let yaml = build_foundry_yaml(&dataset, rank, alpha_v, epochs, &lr_txt, cutoff_v);
    let cfg_path = base_path(&format!("configs/foundry_{}.yaml", ts_for_config()));
    std::fs::create_dir_all(cfg_path.parent().unwrap())
        .map_err(|e| format!("cannot create configs dir: {e}"))?;
    std::fs::write(&cfg_path, &yaml).map_err(|e| format!("cannot write {}: {e}", cfg_path.display()))?;

    let pipeline = base_path("scripts/foundry_pipeline.sh");
    let console_log = base_path("logs/foundry_console.log");
    let cmd = format!(
        "setsid nohup ./scripts/foundry_pipeline.sh {} > {} 2>&1 < /dev/null &",
        cfg_path.display(),
        console_log.display()
    );

    if dry {
        return Ok(serde_json::json!({
            "dry_run": true,
            "config_path": cfg_path.display().to_string(),
            "command": cmd,
            "pipeline_script": pipeline.display().to_string(),
            "pairs": choice.pairs,
            "note": "DRY_RUN=1 — config written, launch suppressed"
        }));
    }

    // The pipeline is a Linux shell script (bash, flock, /proc). Elsewhere it
    // is said here, rather than failing somewhere inside a shell that is not
    // there — or worse, inside a WSL bash that is.
    if cfg!(not(target_os = "linux")) {
        return Err(
            "local training is a Linux pipeline (bash, flock, /proc) and does not run on this system. Train in the cloud instead: RAISE → TRAIN".into(),
        );
    }

    if !pipeline.exists() {
        return Err(format!(
            "pipeline script missing: {} (expected from the glm_47 project)",
            pipeline.display()
        ));
    }
    let _ = std::fs::remove_file(&console_log);
    let st = Command::new("bash")
        .arg("-c")
        .arg(&cmd)
        .current_dir(crate::paths::weights_home())
        .status()
        .map_err(|e| format!("launch failed: {e}"))?;
    if !st.success() {
        return Err(format!("launch returned {:?} — see {}", st.code(), console_log.display()));
    }
    Ok(serde_json::json!({
        "dry_run": false,
        "config_path": cfg_path.display().to_string(),
        "command": cmd,
        "pairs": choice.pairs,
        "note": "launched detached (setsid nohup) — status panel tails the train log"
    }))
}

// ---------------- log tail + loss series ----------------

#[derive(Serialize)]
pub struct FoundryTail {
    pub exists: bool,
    pub lines: Vec<String>,
    pub losses: Vec<f64>,
}

/// Extract loss values from trainer log lines. Handles both the python-dict
/// style `{'loss': 0.1234, ...}` llamafactory emits and JSON `"loss": 0.1234`.
pub fn parse_losses(lines: &[String]) -> Vec<f64> {
    let mut out = Vec::new();
    for line in lines {
        for marker in ["'loss':", "\"loss\":"] {
            let mut rest: &str = line.as_str();
            while let Some(pos) = rest.find(marker) {
                let tail = &rest[pos + marker.len()..];
                let num: String = tail
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                    .collect();
                if let Ok(v) = num.parse::<f64>() {
                    out.push(v);
                }
                // advance past one char (char-boundary safe) before re-searching
                match tail.char_indices().nth(1) {
                    Some((i, _)) => rest = &tail[i..],
                    None => break,
                }
            }
        }
    }
    out
}

/// The pipeline's train log: `logs/train.log` when the engine writes it, else
/// the newest `logs/train_*.log` an older pipeline left. The app never names a
/// person's file.
pub(crate) fn train_log_path() -> PathBuf {
    let logs = base_path("logs");
    train_log_in(&logs)
}

fn train_log_in(logs: &std::path::Path) -> PathBuf {
    let canonical = logs.join("train.log");
    if canonical.is_file() {
        return canonical;
    }
    let newest = std::fs::read_dir(logs)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("train_") && name.ends_with(".log")
                })
                .filter_map(|e| e.metadata().ok()?.modified().ok().map(|t| (t, e.path())))
                .max_by_key(|(t, _)| *t)
                .map(|(_, p)| p)
        })
        .ok()
        .flatten();
    newest.unwrap_or(canonical)
}

/// Read the last ~96KB of the train log, return the final `n` lines (each
/// truncated to 400 chars) plus the parsed loss series (last 128 values).
#[tauri::command]
pub fn foundry_tail(n: Option<usize>) -> Result<FoundryTail, String> {
    let n = n.unwrap_or(40).clamp(5, 400);
    let path = train_log_path();
    if !path.exists() {
        return Ok(FoundryTail { exists: false, lines: vec![], losses: vec![] });
    }
    let mut file = std::fs::File::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let start = len.saturating_sub(96 * 1024);
    file.seek(std::io::SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut buf = String::new();
    use std::io::Read;
    file.read_to_string(&mut buf).map_err(|e| e.to_string())?;
    let mut lines: Vec<String> = buf
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take(400).collect())
        .collect();
    if lines.len() > n {
        lines = lines.split_off(lines.len() - n);
    }
    let losses = parse_losses(&lines);
    Ok(FoundryTail { exists: true, lines, losses: losses.into_iter().rev().take(128).collect::<Vec<_>>().into_iter().rev().collect() })
}

// ---------------- clean stop ----------------

/// Clean stop: SIGINT then (detached thread, 15s later) SIGTERM to python
/// `llamafactory-cli train` processes ONLY — never python/ollama/bun or
/// anything else, and never a bystander shell that merely quotes the pattern
/// (pid list comes from memory::llamafactory_listings, python-filtered).
/// v0.3.2: returns IMMEDIATELY after the SIGINT (the old version slept up to
/// 15 s on the main thread and froze the whole GTK window).
#[tauri::command]
pub fn foundry_stop() -> Result<String, String> {
    foundry_stop_impl(dry_run())
}

pub fn foundry_stop_impl(dry: bool) -> Result<String, String> {
    let targets = crate::memory::llamafactory_listings();
    if targets.is_empty() {
        return Ok("no `llamafactory-cli train` python process — nothing to stop".to_string());
    }
    let listing: Vec<String> = targets.iter().map(|(_, l)| l.clone()).collect();
    if dry {
        let msg = format!(
            "DRY_RUN=1 — would SIGINT (SIGTERM after 15s) python `llamafactory-cli train` ONLY:\n  {}",
            listing.join("\n  ")
        );
        eprintln!("{msg}");
        return Ok(msg);
    }
    crate::memory::kill_pids_pub(&targets.iter().map(|(p, _)| *p).collect::<Vec<_>>(), "INT");
    std::thread::spawn(|| {
        for _ in 0..15 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if crate::memory::llamafactory_pids().is_empty() {
                return;
            }
        }
        let pids = crate::memory::llamafactory_pids();
        if !pids.is_empty() {
            crate::memory::kill_pids_pub(&pids, "TERM");
            eprintln!("foundry_stop: SIGINT ignored for 15s — SIGTERM sent to python trainers only");
        }
    });
    Ok(format!(
        "SIGINT delivered to {} python trainer{} — SIGTERM fallback armed (+15s, python `llamafactory-cli train` only)",
        listing.len(),
        if listing.len() == 1 { "" } else { "s" }
    ))
}

// ---------------- train_running (v0.3.0 poll gate) ----------------

/// pgrep -f helper: does ANY process match `pattern`?
fn pgrep_matches(pattern: &str) -> bool {
    Command::new("pgrep")
        .args(["-f", pattern])
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

/// v0.3.0: cheap gate for the FOUNDRY poll loop — true iff a
/// `llamafactory-cli train` process is alive (same STOP_PATTERN the stop path
/// uses, nothing broader). The UI caches this before each 15s poll tick and
/// quiets the polling once training is done (one final tail read, then stop
/// until the tab is re-entered).
#[tauri::command]
pub fn train_running() -> bool {
    pgrep_matches(STOP_PATTERN)
}

// ---------------- tests (dry-run evidence) ---------------------------------
//
// Tests marked `ignore` write through / depend on a real Tulpa engine
// workspace. They run with `cargo test -- --ignored` on a rig that has one
// (TULPA_WEIGHTS_HOME); the default `cargo test` stays green everywhere.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn datasets_scan_finds_a_registered_pairs_file() {
        let ds = foundry_datasets().expect("datasets scan");
        assert!(
            ds.iter().any(|d| d.file.starts_with("pairs") && d.pairs > 0),
            "no dataset with a non-empty pairs file under the engine: {ds:?}"
        );
    }

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn busy_probe_reports_current_state() {
        // Evidence test: prints whether the real pipeline lock is held RIGHT
        // NOW (it was held during the v0.2.0 build — training live).
        let (busy, detail) = pipeline_busy().expect("busy probe");
        println!("pipeline busy={busy} detail={detail}");
    }

    #[test]
    fn yaml_shape_mirrors_the_engine_config() {
        let y = build_foundry_yaml("my_character", 32, 64, 3, "5.0e-5", 1024);
        assert!(y.contains("lora_rank: 32"));
        assert!(y.contains("lora_alpha: 64"));
        assert!(y.contains("num_train_epochs: 3.0"));
        assert!(y.contains("learning_rate: 5.0e-5"));
        assert!(y.contains("cutoff_len: 1024"));
        assert!(y.contains("dataset: my_character"));
        assert!(y.contains("template: TEMPLATE_PLACEHOLDER"));
        assert!(y.contains("finetuning_type: lora"));
        // every path is anchored on the runtime engine workspace — no machine
        // path is ever baked into a generated config
        let base = crate::paths::weights_home().display().to_string();
        assert!(y.contains(&format!("model_name_or_path: {base}/models/glm-4.7-flash")), "{y}");
        assert!(y.contains(&format!("dataset_dir: {base}/datasets/my_character")));
        assert!(y.contains(&format!("output_dir: {base}/saves/my_character/lora")));
        // every absolute path is anchored on the runtime engine workspace —
        // nothing is baked in at compile time
        for line in y.lines() {
            for token in line.split_whitespace() {
                if token.starts_with('/') {
                    assert!(token.starts_with(base.as_str()), "path outside the engine workspace: {token}");
                }
            }
        }
    }

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn train_dry_run_writes_config_but_never_spawns() {
        // v0.3.2: dry passed as a PARAMETER — no env mutation, so parallel
        // tests can never flip this into a real launch (incident class fix).
        match foundry_train_impl(
            "my_character".into(), "pairs.jsonl".into(), 8, None, 1, "1.0e-4".into(), 2048, true,
        ) {
            Ok(v) => {
                // DRY_RUN bypasses the busy gate — this must succeed even with
                // the live overnight pipeline training right now.
                assert_eq!(v["dry_run"], serde_json::json!(true));
                let cfg = v["config_path"].as_str().unwrap();
                assert!(cfg.contains("configs/foundry_"), "{cfg}");
                assert!(std::path::Path::new(cfg).exists(), "config file not written: {cfg}");
                assert!(v["command"].as_str().unwrap().contains("setsid nohup"));
                println!("DRY-RUN OK — config: {cfg}");
                println!("             cmd:   {}", v["command"].as_str().unwrap());
                let _ = std::fs::remove_file(cfg); // clean the test artifact
            }
            Err(e) => panic!("DRY-RUN must succeed even while pipeline is busy — got: {e}"),
        }
    }

    #[test]
    fn loss_parser_handles_both_log_styles() {
        let lines = vec![
            "{'loss': 0.5123, 'grad_norm': 1.2, 'learning_rate': 1e-4}".to_string(),
            "noise without loss here".to_string(),
            "{\"loss\": 0.4987, \"epoch\": 0.1}".to_string(),
        ];
        let losses = parse_losses(&lines);
        assert_eq!(losses, vec![0.5123, 0.4987]);
    }

    #[test]
    fn tail_returns_something_or_reports_missing() {
        let t = foundry_tail(Some(10)).expect("tail");
        if t.exists {
            assert!(!t.lines.is_empty());
            println!("tail ok: {} lines, {} losses", t.lines.len(), t.losses.len());
        } else {
            println!("train log does not exist yet (fresh project) — ok");
        }
    }

    #[test]
    fn train_running_negative_on_impossible_pattern() {
        // A pattern no process can match must answer false — proves the pgrep
        // plumbing + stdout parsing (the positive case is environment-
        // dependent: a real trainer may legitimately be running).
        assert!(!pgrep_matches("tulpa-definitely-not-a-real-process-xyz"));
        let _ = train_running(); // must answer (bool), never panic
    }

    #[test]
    fn the_train_log_is_canonical_else_the_newest_train_file() {
        let dir = std::env::temp_dir().join(format!("tulpa-train-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // nothing written yet: the canonical path, which does not exist
        assert_eq!(train_log_in(&dir), dir.join("train.log"));
        assert!(!train_log_in(&dir).exists());
        let old = dir.join("train_old.log");
        let new = dir.join("train_newer.log");
        std::fs::write(&old, "a").unwrap();
        std::fs::write(&new, "b").unwrap();
        std::fs::File::options().write(true).open(&old).unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000)).unwrap();
        std::fs::File::options().write(true).open(&new).unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2_000)).unwrap();
        assert_eq!(train_log_in(&dir), new);
        std::fs::write(dir.join("train.log"), "c").unwrap();
        assert_eq!(train_log_in(&dir), dir.join("train.log"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
