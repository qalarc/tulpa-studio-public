//! ▚ RUNPOD — the TRAIN step's cloud card (v0.4.2, reconciled with engine v3).
//!
//! The engine moved under the card on 2026-09-09 (the engine's cloud-training design,
//! its design doc is the operator's manual): runpod_train.py v3 is
//! REST-v2 + GIST-TRANSPORT — the dataset kit goes out as an encrypted
//! ephemeral public gist, an A100 pod trains it, and the adapter comes back
//! via fetch_adapter.py to saves/<version>/adapter.tar.gz. NO HuggingFace
//! anywhere — the old hf-auth prerequisite is gone from the gate. Cleanup
//! (pod DELETE + gist delete) is a TERMINAL step gated on VERIFIED retrieval
//! (>50MB + decrypt + extract) — error handling never destroys the artifact.
//! This module is the studio wiring around it:
//!
//!   runpod_key_write(key)          save the RunPod API key to
//!                                  ~/.config/tulpa/runpod_key (0600,
//!                                  mkdir -p) — the engine reads exactly
//!                                  this file; the UI field alone never
//!                                  arms anything
//!   runpod_key_status()            file exists ✓ / missing ⚠ (+ size, mtime)
//!   runpod_scan()                  datasets/*/pairs_alpaca.jsonl (name +
//!                                  pair count + dataset_info.json flag —
//!                                  exactly what the engine validates) and
//!                                  configs/*.yaml for the dropdowns
//!   runpod_cloud_status()          job lock + the two job status files
//!                                  (runpod-train / runpod-deploy) via the
//!                                  hf_job_status polling shape, PLUS the
//!                                  runner's log tail — the job log tees the
//!                                  runner's [1/6]..[6/6] stage lines; falls
//!                                  back to logs/cloud_waiter.log when the
//!                                  job log is empty (a job that wrapped the
//!                                  waiter instead of the bare runner)
//!   runpod_launch(dataset,         THE GATED SPEND: validate names →
//!                 config, version) dataset+config must appear in the real
//!                                  scans (traversal-impossible) → one-cloud-
//!                                  -job lock (flock + status file) → key
//!                                  file check → generate the job script
//!                                  into logs/tulpa_jobs/ and spawn
//!                                  setsid-detached. Job script: generated,
//!                                  inspectable, NEVER signals a process —
//!                                  the engine terminates its own pod via
//!                                  the API, only AFTER verified retrieval.
//!   runpod_deploy(version)         the deploy chain as a second job, v3
//!                                  layout — the engine's deploy chain): tar xzf
//!                                  saves/<v>/adapter.tar.gz -C saves/<v>/
//!                                  → find adapter_model.safetensors under
//!                                  it → PYTHONNOUSERSITE=1 venv
//!                                  convert_lora_to_gguf.py →
//!                                  adapters/<v>.gguf → Modelfile FROM
//!                                  glm-4.7-flash:32k + ADAPTER → ollama
//!                                  create glm-4.7-flash:<v>. A failed
//!                                  convert is reported honestly (adapter
//!                                  path in the failure reason).
//!   cloud_progress()               v0.4.3 PROGRESS — reads the workspace
//!                                  snapshot fetch_adapter.py publishes
//!                                  (logs/cloud_progress.json) and derives
//!                                  the card's display strings: 24-cell
//!                                  stage-weighted bar, TRAIN label, GPU/
//!                                  VRAM load bars, ETA + spend line
//!   local_progress()               v0.4.3 PROGRESS for the FOUNDRY local
//!                                  run — gated on train_running(), tails
//!                                  the train log (foundry::train_log_path) for the same
//!                                  tqdm shape (stage TRAIN, no spend)
//!
//! GATING (defense in depth — the UI mirrors this but Rust is the authority):
//!   key file exists ∧ dataset in scan ∧ config in scan ∧ version valid
//!   ∧ no cloud job already live. Missing pieces come back as ONE precise
//!   message (the UI tooltip shows the same list).
//!
//! SEQUENTIAL ENFORCEMENT: one cloud job at a time — `flock -n` probe on
//! logs/tulpa_jobs/runpod-train.lock, belt-and-braces fresh "running" status
//! file (6h window — a budget-capped A100 run can legitimately run for
//! hours). The job script itself re-checks flock and fails closed.
//!
//! SAFETY (AGENTS.md, unchanged): nothing here ever signals a process. The
//! pod is terminated BY THE ENGINE through the RunPod API — and only after
//! the adapter is verified on disk; the local wrappers only run
//! tar/python/convert/ollama-create and write status files. Tests assert
//! the generated scripts contain no kill/pkill.

use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::shelf::{
    hf_base, hf_path, job_script_header, job_status_inner, read_tail, spawn_job_script, JOBS_DIR,
};

const RUNPOD_TRAIN_JOB: &str = "runpod-train";
const RUNPOD_DEPLOY_JOB: &str = "runpod-deploy";
/// engine default (runpod_train.py --max-budget)
const MAX_BUDGET: f64 = 5.0;
/// a "running" status file older than this no longer blocks (flock is the
/// primary gate; this only covers flock-less filesystems)
const RUNNING_BLOCK_WINDOW: Duration = Duration::from_secs(6 * 3600);

fn weights_path(rel: &str) -> PathBuf {
    hf_base().join(rel)
}

fn jobs_dir() -> PathBuf {
    hf_path(JOBS_DIR)
}

/// ~/.config/tulpa — the engine's key home (RUNPOD_API_KEY env still wins
/// inside the engine; the file is the studio-managed path).
fn default_config_dir() -> PathBuf {
    crate::paths::home()
        .unwrap_or_else(std::env::temp_dir)
        .join(".config/tulpa")
}

pub fn key_path() -> PathBuf {
    default_config_dir().join("runpod_key")
}

// ---------------------------------------------------------------------------
// key file
// ---------------------------------------------------------------------------

/// Write the key with 0600 perms, creating the dir if needed. Trims
/// whitespace, refuses degenerate keys, appends a trailing newline (the
/// engine `.strip()`s anyway). Injectable dir for tests.
pub fn runpod_key_write_impl(dir: &Path, key: &str) -> Result<PathBuf, String> {
    let k = key.trim();
    if k.chars().count() < 8 {
        return Err("that looks too short to be a RunPod key (< 8 chars) — paste the full key from runpod.io/console".into());
    }
    if k.len() > 300 {
        return Err("that key is suspiciously long (> 300 chars) — paste just the key".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    // best-effort private dir (new dirs only; never fails the write)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let p = dir.join("runpod_key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&p)
            .map_err(|e| format!("cannot open {}: {e}", p.display()))?;
        f.write_all(format!("{k}\n").as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", p.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&p, format!("{k}\n")).map_err(|e| e.to_string())?;
    }
    Ok(p)
}

/// The app boundary — real home dir.
#[tauri::command]
pub fn runpod_key_write(key: String) -> Result<String, String> {
    let p = runpod_key_write_impl(&default_config_dir(), &key)?;
    Ok(format!(
        "key saved ✓ {} (0600) — the RUNPOD card reads this file",
        p.display()
    ))
}

#[derive(Serialize, Debug)]
pub struct KeyStatus {
    pub exists: bool,
    pub path: String,
    /// key length in chars (never the key itself)
    pub chars: u64,
    pub modified: String,
}

fn mtime_string(p: &Path) -> String {
    p.metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| {
            let secs = d.as_secs();
            let days = secs / 86400;
            if days == 0 {
                "today".into()
            } else {
                format!("{days}d ago")
            }
        })
        .unwrap_or_default()
}

/// Cheap file check — polled at card render + manual refresh.
pub fn key_status_impl(p: &Path) -> KeyStatus {
    let exists = p.is_file();
    let chars = if exists {
        std::fs::read_to_string(p).map(|s| s.trim().chars().count() as u64).unwrap_or(0)
    } else {
        0
    };
    KeyStatus {
        exists,
        path: p.display().to_string(),
        chars,
        modified: if exists { mtime_string(p) } else { String::new() },
    }
}

#[tauri::command]
pub fn runpod_key_status() -> KeyStatus {
    key_status_impl(&key_path())
}

// ---------------------------------------------------------------------------
// scans — datasets + configs for the dropdowns
// ---------------------------------------------------------------------------

#[derive(Serialize, Debug, Clone)]
pub struct RunpodDataset {
    pub dataset: String,
    pub pairs: u64,
    /// runpod_train.py refuses to run without datasets/<name>/dataset_info.json
    pub has_info: bool,
}

/// Scan `<workspace>/datasets/*/pairs_alpaca.jsonl` — exactly the sets the
/// engine accepts (it also requires dataset_info.json, reported honestly).
pub fn scan_datasets_impl(root: &Path) -> Result<Vec<RunpodDataset>, String> {
    let dirs = std::fs::read_dir(root)
        .map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    let mut out = Vec::new();
    for entry in dirs.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let dname = entry.file_name().to_string_lossy().to_string();
        let pairs_file = entry.path().join("pairs_alpaca.jsonl");
        if !pairs_file.is_file() {
            continue;
        }
        let pairs = std::fs::read(&pairs_file)
            .map(|b| b.iter().filter(|&&c| c == b'\n').count() as u64)
            .unwrap_or(0);
        out.push(RunpodDataset {
            dataset: dname,
            pairs,
            has_info: entry.path().join("dataset_info.json").is_file(),
        });
    }
    out.sort_by(|a, b| b.pairs.cmp(&a.pairs).then(a.dataset.cmp(&b.dataset)));
    Ok(out)
}

/// Scan `<workspace>/configs/*.yaml` (file names, sorted).
pub fn scan_configs_impl(root: &Path) -> Result<Vec<String>, String> {
    let dirs = std::fs::read_dir(root)
        .map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    let mut out: Vec<String> = dirs
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".yaml"))
        .collect();
    out.sort();
    Ok(out)
}

/// Both scans + the key state in one payload (card render).
#[tauri::command]
pub fn runpod_scan() -> Result<serde_json::Value, String> {
    let datasets = scan_datasets_impl(&weights_path("datasets"))?;
    let configs = scan_configs_impl(&weights_path("configs"))?;
    let key = key_status_impl(&key_path());
    Ok(serde_json::json!({
        "datasets": datasets,
        "configs": configs,
        "key": key,
    }))
}

// ---------------------------------------------------------------------------
// sequential enforcement — the cloud lock
// ---------------------------------------------------------------------------

/// (busy, human detail). Primary gate: `flock -n <job>.lock -c true` — held
/// while the job script lives (fd released even on crash). Belt-and-braces:
/// a fresh "running" status file also blocks (covers flock-less mounts);
/// a STALE running file does not — the budget-capped engine run is long but
/// not eternal, 6h is the honest window.
pub fn cloud_busy_impl(jobs: &Path, job: &str) -> (bool, String) {
    let mut busy = false;
    let mut parts: Vec<String> = Vec::new();
    let lock = jobs.join(format!("{job}.lock"));
    if lock.exists() {
        match Command::new("flock").arg("-n").arg(&lock).arg("-c").arg("exit 0").status() {
            Ok(st) if st.success() => {}
            Ok(_) => {
                busy = true;
                parts.push(format!("{job}.lock held — a cloud job is live"));
            }
            Err(e) => parts.push(format!("(flock probe unavailable: {e})")),
        }
    }
    let st = jobs.join(format!("{job}.status"));
    if let Ok(raw) = std::fs::read_to_string(&st) {
        let first = raw.lines().next().unwrap_or("").trim();
        if first == "running" {
            let age = std::fs::metadata(&st)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .unwrap_or(Duration::ZERO);
            if age < RUNNING_BLOCK_WINDOW {
                busy = true;
                parts.push(format!("{job} status=running ({}m old)", age.as_secs() / 60));
            } else {
                parts.push(format!(
                    "(stale {job} running-status {}h old ignored — flock decides)",
                    age.as_secs() / 3600
                ));
            }
        }
    }
    let detail = if parts.is_empty() { "idle — no cloud job".to_string() } else { parts.join("; ") };
    (busy, detail)
}

// ---------------------------------------------------------------------------
// gating (pure — unit-tested) + validation
// ---------------------------------------------------------------------------

/// version = tag suffix of `glm-4.7-flash:<version>` — lowercase a-z 0-9 - _
/// (ollama tag rules), 1-48 chars, must start alnum.
pub fn valid_version(s: &str) -> bool {
    let mut it = s.chars();
    match it.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    s.len() <= 48
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// THE gate — every missing prerequisite in ONE precise message (the UI
/// tooltip renders the same list). Order: key, dataset, config, version.
/// (v0.4.2: hf login is GONE — the v3 engine's transport is an ephemeral
/// encrypted gist, no HuggingFace involvement anywhere.)
pub fn gate_check(
    key_exists: bool,
    dataset: Option<&str>,
    config: Option<&str>,
    version: &str,
) -> Result<(), String> {
    let mut missing: Vec<String> = Vec::new();
    if !key_exists {
        missing.push("RunPod key file (~/.config/tulpa/runpod_key — paste key + [ SAVE KEY ])".into());
    }
    if dataset.is_none() {
        missing.push("dataset with pairs_alpaca.jsonl".into());
    }
    if config.is_none() {
        missing.push("config yaml (configs/*.yaml)".into());
    }
    if version.trim().is_empty() {
        missing.push("version (names the tag glm-4.7-flash:<version>)".into());
    } else if !valid_version(version) {
        return Err(format!(
            "bad version {version:?} — lowercase a-z 0-9 - _ (tag becomes glm-4.7-flash:<version>)"
        ));
    }
    if !missing.is_empty() {
        return Err(format!("not armed — missing: {}", missing.join(" · ")));
    }
    Ok(())
}

/// "my_character.yaml" → "configs/my_character.yaml" (the engine takes
/// workspace-relative paths; idempotent).
pub fn normalize_config(cfg: &str) -> String {
    let c = cfg.trim().trim_start_matches("configs/");
    format!("configs/{c}")
}

// ---------------------------------------------------------------------------
// job scripts (generated, inspectable, NEVER signal anything)
// ---------------------------------------------------------------------------

/// The TRAIN wrapper. The engine (runpod_train.py) does the real work
/// including pod termination via the RunPod API — this wrapper only holds
/// the lock, streams the log, and writes the status file.
pub fn build_runpod_train_script(header: &str, base_repo: &str, dataset: &str, config: &str, version: &str, max_budget: f64) -> String {
    format!(
        r#"{header}
# ▚ RUNPOD cloud train — engine: scripts/runpod_train.py (v3: REST v2 +
#   encrypted-gist transport; NO HuggingFace). A100 pod → llamafactory train
#   → the adapter is fetched back to saves/{version}/adapter.tar.gz by
#   fetch_adapter.py → cleanup LAST: pod + gist deleted only AFTER the
#   artifact is verified (budget cap enforced engine-side).
#   This wrapper NEVER signals a process — it runs python and writes files.
export PATH="$PATH:$HOME/.local/bin"
exec 9>"$JOBS/{lock}"
flock -n 9 || {{ echo "failed:a cloud run is already active" > "$JOBS/$JOB.status"; exit 1; }}

python3.11 "$BASE/scripts/runpod_train.py" \
  --dataset {dataset} \
  --config {config} \
  --version {version} \
  --base {base_repo} \
  --max-budget {budget} \
  >> "$JOBS/$JOB.log" 2>&1 \
  || fail "runpod_train.py exited non-zero — the engine preserves the pod on any unverified state; read the log"

echo "ok:glm-4.7-flash:{version}" > "$JOBS/$JOB.status"
echo "done: glm-4.7-flash:{version} — adapter in saves/{version}/adapter.tar.gz"
"#,
        header = header,
        lock = format!("{RUNPOD_TRAIN_JOB}.lock"),
        dataset = dataset,
        config = config,
        version = version,
        base_repo = base_repo,
        budget = max_budget,
    )
}

/// The DEPLOY wrapper — the v3 chain, the engine's deploy chain:
/// tar xzf the landed adapter.tar.gz IN PLACE → find
/// adapter_model.safetensors under the save dir → convert → Modelfile →
/// ollama create. Every failure names the artifact it kept (nothing destroyed).
pub fn build_runpod_deploy_script(header: &str, version: &str) -> String {
    format!(
        r#"{header}
# ▚ RUNPOD deploy chain — v3 layout: the train job landed the adapter as
#   saves/{version}/adapter.tar.gz (fetch_adapter.py). Extract → find →
#   convert → ollama create. This wrapper NEVER signals a process.
exec 9>"$JOBS/{lock}"
flock -n 9 || {{ echo "failed:a deploy job is already active" > "$JOBS/$JOB.status"; exit 1; }}

SAVE="$BASE/saves/{version}"
TAR="$SAVE/adapter.tar.gz"
OUT="$BASE/adapters/{version}.gguf"
TAG="glm-4.7-flash:{version}"

[ -f "$TAR" ] \
  || fail "adapter tar missing at $TAR — the train job lands it before it finishes; check the train job's log"

# 1. extract IN PLACE (v3: the tar IS the artifact — never removed on failure)
tar xzf "$TAR" -C "$SAVE" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "tar xzf failed — tar kept intact at $TAR"

# 2. find the peft adapter wherever the pod packed it inside the save dir
ADAPTER="$(find "$SAVE" -name adapter_model.safetensors 2>/dev/null | head -1)"
[ -n "$ADAPTER" ] \
  || fail "adapter_model.safetensors not found under $SAVE — tar kept at $TAR for inspection"

# 3. peft -> GGUF (proven invocation; tensor mismatch fails HERE, adapter kept)
PYTHONNOUSERSITE=1 "$BASE/venv/bin/python" "$BASE/tools/llama.cpp/convert_lora_to_gguf.py" \
  "$(dirname "$ADAPTER")" --outtype f16 --outfile "$OUT" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "convert_lora_to_gguf failed (tensor mismatch?) — adapter kept at $(dirname "$ADAPTER")"

# 4. Modelfile: proven FROM-base + ADAPTER pattern
printf 'FROM glm-4.7-flash:32k\nADAPTER %s\n' "$OUT" > "$BASE/Modelfile.tulpa_$JOB"

# 5. tag
ollama create "$TAG" -f "$BASE/Modelfile.tulpa_$JOB" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "ollama create failed (is the base glm-4.7-flash:32k present?)"

echo "ok:$TAG" > "$JOBS/$JOB.status"
echo "done: $TAG — run GATES on it from the TRAIN card"
"#,
        header = header,
        lock = format!("{RUNPOD_DEPLOY_JOB}.lock"),
        version = version,
    )
}

// ---------------------------------------------------------------------------
// launch + deploy (the gated spends)
// ---------------------------------------------------------------------------

/// Full validation + gating + (unless dry) spawn. Injectable key path + jobs
/// dir for tests. `dry` prints the exact plan without spawning anything.
pub const BASE_REPOS: &[(&str, &str)] = &[
    ("stock", "zai-org/GLM-4.7-Flash"),
    ("abl", "huihui-ai/Huihui-GLM-4.7-Flash-abliterated"),
];

pub fn runpod_launch_impl(
    base: &str,
    dataset: &str,
    config: &str,
    version: &str,
    dry: bool,
    key_file: &Path,
    jobs: &Path,
) -> Result<serde_json::Value, String> {
    let base_repo = BASE_REPOS
        .iter()
        .find(|(k, _)| *k == base)
        .map(|(_, r)| *r)
        .unwrap_or(BASE_REPOS[0].1);
    if !crate::raise::valid_dataset_name(dataset) {
        return Err(format!("bad dataset name: {dataset:?} (a-z 0-9 _ - only)"));
    }
    if !valid_version(version) {
        return Err(format!(
            "bad version {version:?} — lowercase a-z 0-9 - _ (tag becomes glm-4.7-flash:{version})"
        ));
    }
    let config = normalize_config(config);
    let config_name = config.trim_start_matches("configs/").to_string();

    // membership in the REAL scans — traversal-impossible by construction
    let dss = scan_datasets_impl(&weights_path("datasets"))?;
    let ds = dss
        .iter()
        .find(|d| d.dataset == dataset)
        .ok_or_else(|| format!("unknown dataset {dataset:?} — no datasets/{dataset}/pairs_alpaca.jsonl in the workspace"))?;
    if ds.pairs == 0 {
        return Err(format!("{dataset}: pairs_alpaca.jsonl is empty — nothing to train"));
    }
    if !ds.has_info {
        return Err(format!(
            "{dataset}: datasets/{dataset}/dataset_info.json missing — register the set first (SUMMARY → VERIFY, or raise_finalize_dataset writes it)"
        ));
    }
    let cfgs = scan_configs_impl(&weights_path("configs"))?;
    if !cfgs.iter().any(|c| *c == config_name) {
        return Err(format!(
            "unknown config {config:?} — not in configs/*.yaml (write it with WRITE CONFIG YAML first)"
        ));
    }

    // sequential: one cloud job at a time
    let (busy, detail) = cloud_busy_impl(jobs, RUNPOD_TRAIN_JOB);
    if busy {
        return Err(format!("a cloud run is active — {detail}. One RunPod job at a time; the queue panel picks up the next set when it finishes."));
    }

    // THE gate (Rust is the authority; the UI mirrors it) — v0.4.2: the
    // key FILE is the only credential; transport is the engine's ephemeral
    // gist, so there is no hf login to demand anymore
    let key_ok = key_file.is_file();
    if !key_ok {
        return Err(format!(
            "no RunPod key file at {} — paste the key on the TRAIN card and press [ SAVE KEY ] (nothing was launched)",
            key_file.display()
        ));
    }

    let script = build_runpod_train_script(
        &job_script_header(RUNPOD_TRAIN_JOB),
        base_repo,
        dataset,
        &config,
        version,
        MAX_BUDGET,
    );
    let tag = format!("glm-4.7-flash:{version}");
    if dry {
        return Ok(serde_json::json!({
            "dry_run": true,
            "job": RUNPOD_TRAIN_JOB,
            "tag": tag,
            "dataset": dataset,
            "config": config,
            "version": version,
            "pairs": ds.pairs,
            "max_budget": MAX_BUDGET,
            "script": script,
            "note": "DRY — full plan shown, nothing spawned, no credit spent",
        }));
    }
    let sh = spawn_job_script(RUNPOD_TRAIN_JOB, &script)?;
    Ok(serde_json::json!({
        "started": true,
        "job": RUNPOD_TRAIN_JOB,
        "tag": tag,
        "dataset": dataset,
        "pairs": ds.pairs,
        "max_budget": MAX_BUDGET,
        "script": sh,
        "note": "spending real credit — poll runpod_cloud_status; the engine cleans up (pod + gist delete) only AFTER the adapter is verified on disk (budget cap $5)"
    }))
}

/// The app boundary (DRY_RUN env honored exactly like foundry_train).
#[tauri::command]
pub fn runpod_launch(base: Option<String>, dataset: String, config: String, version: String) -> Result<serde_json::Value, String> {
    let dry = std::env::var("DRY_RUN")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    runpod_launch_impl("stock", &dataset, &config, &version, dry, &key_path(), &jobs_dir())
}

/// v3 artifact check: the train job lands `saves/<v>/adapter.tar.gz`.
/// An already-extracted adapter (the deploy job itself unpacks the tar, e.g.
/// before a previously-failed convert) also counts — RETRY DEPLOY keeps
/// working even after the tar is cleaned up by hand.
fn adapter_landed(base: &Path, version: &str) -> bool {
    let save = base.join("saves").join(version);
    if save.join("adapter.tar.gz").is_file() {
        return true;
    }
    find_adapter_model(&save, 0).is_some()
}

/// Recursive `find <dir> -name adapter_model.safetensors` (bounded depth,
/// symlinks never followed — file_type() does not traverse them).
fn find_adapter_model(dir: &Path, depth: u8) -> Option<PathBuf> {
    if depth > 8 {
        return None;
    }
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            if let Some(f) = find_adapter_model(&p, depth + 1) {
                return Some(f);
            }
        } else if ft.is_file() && e.file_name() == "adapter_model.safetensors" {
            return Some(p);
        }
    }
    None
}

/// Deploy = the v3 chain (tar → find → convert → Modelfile → ollama create),
/// as a job. Refuses honestly when the adapter tar hasn't landed.
pub fn runpod_deploy_impl(
    version: &str,
    dry: bool,
    jobs: &Path,
    base: &Path,
) -> Result<serde_json::Value, String> {
    if !valid_version(version) {
        return Err(format!("bad version {version:?} — lowercase a-z 0-9 - _"));
    }
    let tar = base.join("saves").join(version).join("adapter.tar.gz");
    if !adapter_landed(base, version) {
        return Err(format!(
            "adapter not landed yet — expected saves/{version}/adapter.tar.gz (the v3 engine writes it via fetch_adapter.py before the job finishes; check the train job's log)"
        ));
    }
    let (busy, detail) = cloud_busy_impl(jobs, RUNPOD_DEPLOY_JOB);
    if busy {
        return Err(format!("a deploy job is already running — {detail}"));
    }
    let script = build_runpod_deploy_script(&job_script_header(RUNPOD_DEPLOY_JOB), version);
    let tag = format!("glm-4.7-flash:{version}");
    if dry {
        return Ok(serde_json::json!({
            "dry_run": true,
            "job": RUNPOD_DEPLOY_JOB,
            "tag": tag,
            "adapter_tar": tar.display().to_string(),
            "script": script,
            "note": "DRY — plan shown, nothing spawned",
        }));
    }
    let sh = spawn_job_script(RUNPOD_DEPLOY_JOB, &script)?;
    Ok(serde_json::json!({
        "started": true,
        "job": RUNPOD_DEPLOY_JOB,
        "tag": tag,
        "adapter_tar": tar.display().to_string(),
        "script": sh,
        "note": "tar → convert → GGUF → ollama tag (detached; poll runpod_cloud_status)"
    }))
}

#[tauri::command]
pub fn runpod_deploy(version: String) -> Result<serde_json::Value, String> {
    let dry = std::env::var("DRY_RUN")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    runpod_deploy_impl(&version, dry, &jobs_dir(), &hf_base())
}

/// The runner's live log tail for the card. Primary source: the job's own
/// log — `logs/tulpa_jobs/runpod-train.log` tees the runner's stdout, which
/// includes the [1/6]..[6/6] stage lines. Fallback: `logs/cloud_waiter.log`
/// (the chain script's own log) for any job that wrapped the waiter instead
/// of the bare runner. Whichever has content wins.
pub fn runner_log_tail(jobs: &Path) -> String {
    let job_log = jobs.join(format!("{RUNPOD_TRAIN_JOB}.log"));
    let primary = read_tail(&job_log, 1200);
    if !primary.trim().is_empty() {
        return primary;
    }
    read_tail(&weights_path("logs/cloud_waiter.log"), 1200)
}

// ---------------------------------------------------------------------------
// v0.4.3 ▚ PROGRESS — live %, load (GPU/VRAM) + ETA for cloud and local runs
//
// Cloud: the engine's fetch_adapter.py publishes one snapshot per poll to
// <workspace>/logs/cloud_progress.json (tmp+rename atomic); this module reads
// it and derives the display strings the card renders. Local: the FOUNDRY
// train log gets the same tqdm parse, gated on train_running() so the poll
// stays quiet when nothing trains.
// ---------------------------------------------------------------------------

/// fetch_adapter.py publishes its live snapshot here (workspace-relative).
pub const CLOUD_PROGRESS_FILE: &str = "logs/cloud_progress.json";
/// A snapshot older than this renders as the dim "stage unknown" state
/// (the engine publishes at 60-120s cadence, so 90s is the honest cutoff).
pub const PROGRESS_STALE_SECS: u64 = 90;
const PROG_BAR_CELLS: usize = 24;
const LOAD_BAR_CELLS: usize = 5;

/// Final `max` bytes of `text`, snapped to a char boundary (tqdm bars are
/// unicode — a naive slice at len-max could split a multibyte char and panic).
fn tail_window(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    &text[start..]
}

/// One tqdm progress frame.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TqdmStep {
    pub pct: f64,
    pub done: u64,
    pub total: u64,
    /// tqdm's `<remaining>` field parsed to seconds (None when unparseable)
    pub eta_sec: Option<u64>,
}

/// The LAST tqdm frame in the final 4KB. tqdm redraws ONE line with carriage
/// returns, so the newest frame is the RIGHTMOST match — scan the window,
/// never line-split. Structural chars (%|/[]<,) are ASCII, so byte scanning
/// is safe even between unicode bar glyphs.
pub fn parse_tqdm(text: &str) -> Option<TqdmStep> {
    let window = tail_window(text, 4096);
    let b = window.as_bytes();
    let n = b.len();
    let mut best: Option<TqdmStep> = None;
    let mut i = 0usize;
    while i + 2 <= n {
        if b[i] == b'%' && b[i + 1] == b'|' {
            // walk back over the 1-3 pct digits
            let mut s = i;
            let mut digits = 0;
            while s > 0 && b[s - 1].is_ascii_digit() && digits < 3 {
                s -= 1;
                digits += 1;
            }
            if digits > 0 {
                if let Some(step) = parse_tqdm_frame(&window[s..], digits) {
                    best = Some(step); // keep scanning — later frames are newer
                }
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    best
}

/// Parse one frame starting at its pct digits:
/// `45%|████▌     | 90/200 [01:23<01:30, 1.22it/s]`
fn parse_tqdm_frame(f: &str, pct_digits: usize) -> Option<TqdmStep> {
    let pct: f64 = f[..pct_digits].parse().ok()?;
    let rest = &f[pct_digits + 2..]; // past "%|"
    let bar_end = rest.find('|')?;
    let after = rest[bar_end + 1..].trim_start();
    let slash = after.find('/')?;
    let done: u64 = after[..slash].trim().parse().ok()?;
    let after2 = &after[slash + 1..];
    let digits_end = after2.find(|c: char| !c.is_ascii_digit())?;
    let total: u64 = after2[..digits_end].parse().ok()?;
    let after3 = &after2[digits_end..];
    let br = after3.find('[')?;
    let inside = &after3[br + 1..];
    let lt = inside.find('<')?;
    let rem = inside[lt + 1..].split([',', ']']).next()?.trim();
    Some(TqdmStep { pct, done, total, eta_sec: parse_hms(rem) })
}

/// `MM:SS` / `HH:MM:SS` / `SS` → seconds; None on garbage.
fn parse_hms(s: &str) -> Option<u64> {
    let mut sec: f64 = 0.0;
    for p in s.split(':') {
        sec = sec * 60.0 + p.trim().parse::<f64>().ok()?;
    }
    Some(sec as u64)
}

/// Last `'loss': X` in the final 4KB (llamafactory's logged loss dict).
pub fn last_loss_value(text: &str) -> Option<f64> {
    let window = tail_window(text, 4096);
    let marker = "'loss':";
    let mut hit: Option<f64> = None;
    let mut from = 0usize;
    while let Some(p) = window[from..].find(marker) {
        let s = window[from + p + marker.len()..].trim_start();
        let num: String = s
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+'))
            .collect();
        if let Ok(v) = num.parse::<f64>() {
            hit = Some(v);
        }
        from += p + marker.len();
    }
    hit
}

/// Stage-weighted pct (mirrors fetch_adapter.py progress_snapshot):
///   boot → 2 · pull (no train.log yet: kit, pip, base-model download) →
///   10 + 50 × min(uptime/25min, 1) · train → 60 + 40 × stepfrac (clamped,
///   60 floor while weights load) · fetch → 100 · unknown → 0.
pub fn stage_pct(stage: &str, uptime_min: f64, step_pct: Option<f64>) -> f64 {
    match stage {
        "boot" => 2.0,
        "pull" => (10.0 + 50.0 * (uptime_min / 25.0).min(1.0)).clamp(10.0, 60.0),
        "train" => match step_pct {
            Some(p) => (60.0 + 40.0 * (p / 100.0).clamp(0.0, 1.0)).clamp(60.0, 100.0),
            None => 60.0,
        },
        "fetch" => 100.0,
        _ => 0.0,
    }
}

/// A mono bar of `cells` cells — `full` × n + `empty` × rest, clamped.
pub fn bar_cells(pct: f64, cells: usize, full: char, empty: char) -> String {
    let filled = ((pct.clamp(0.0, 100.0) / 100.0) * cells as f64).round() as usize;
    let filled = filled.min(cells);
    let mut s = String::with_capacity(cells * 3);
    for _ in 0..filled {
        s.push(full);
    }
    for _ in filled..cells {
        s.push(empty);
    }
    s
}

fn fmt_eta_human(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    if h > 0 {
        format!("~{h}h {m:02}m")
    } else if m > 0 {
        format!("~{m}m")
    } else {
        format!("~{s}s")
    }
}

/// The card-facing display (all strings prebuilt Rust-side; JS just renders).
#[derive(Serialize, Debug)]
pub struct ProgressDisplay {
    pub present: bool,
    /// snapshot older than PROGRESS_STALE_SECS → dim "stage unknown" state
    pub stale: bool,
    pub stage: String,
    /// bar pct — stage-weighted for cloud runs
    pub pct: f64,
    pub bar: String,
    pub label: String,
    pub load_line: String,
    pub eta_line: String,
    pub loss: Option<f64>,
}

/// Derive the display from raw snapshot fields. The label's % is the RAW step
/// fraction (`TRAIN 45% · step 90/200`); `pct`/bar stay stage-weighted.
#[allow(clippy::too_many_arguments)]
pub fn progress_display(
    stage: &str,
    pct: f64,
    steps: Option<(u64, u64)>,
    eta_sec: Option<f64>,
    loss: Option<f64>,
    gpu_util: Option<f64>,
    vram_util: Option<f64>,
    cost_per_hr: Option<f64>,
    spend_est: Option<f64>,
    uptime_min: Option<f64>,
    age_sec: u64,
) -> ProgressDisplay {
    let stale = age_sec > PROGRESS_STALE_SECS;
    let bar = bar_cells(pct, PROG_BAR_CELLS, '▓', '░');
    let label = match stage {
        "fetch" => "FETCHING".to_string(),
        "train" => match steps {
            Some((d, t)) if t > 0 => {
                format!("TRAIN {:.0}% · step {d}/{t}", d as f64 * 100.0 / t as f64)
            }
            _ => "TRAIN — loading weights".to_string(),
        },
        "pull" => "STAGE 3 · PULL".to_string(),
        "boot" => "POD BOOT".to_string(),
        other => format!("{other} — stage unknown — tail below"),
    };
    let load_line = match (gpu_util, vram_util) {
        (Some(g), Some(v)) => format!(
            "GPU {} {:.0}% · VRAM {} {:.0}%",
            bar_cells(g, LOAD_BAR_CELLS, '▓', '░'),
            g.clamp(0.0, 100.0),
            bar_cells(v, LOAD_BAR_CELLS, '▓', '░'),
            v.clamp(0.0, 100.0),
        ),
        _ => String::new(),
    };
    // spend = uptime × rate — the engine's own spend_est when present,
    // otherwise computed from the snapshot's fields
    let spend = spend_est.or_else(|| match (cost_per_hr, uptime_min) {
        (Some(r), Some(u)) => Some(r * u / 60.0),
        _ => None,
    });
    let mut eta_line = match eta_sec {
        Some(s) if s > 0.0 => format!("ETA {}", fmt_eta_human(s)),
        _ => "ETA ···".to_string(),
    };
    if let (Some(sp), Some(r)) = (spend, cost_per_hr) {
        eta_line.push_str(&format!(" · ${sp:.2} spent (rate ${r:.2}/hr)"));
    }
    ProgressDisplay {
        present: true,
        stale,
        stage: stage.to_string(),
        pct: pct.clamp(0.0, 100.0),
        bar,
        label,
        load_line,
        eta_line,
        loss,
    }
}

/// Fixture-body → display, shared by the command and the tests.
pub fn cloud_progress_value_to_display(v: &serde_json::Value, age_sec: u64) -> ProgressDisplay {
    let stage = v.get("stage").and_then(|x| x.as_str()).unwrap_or("unknown");
    let steps = v.get("steps").and_then(|x| x.as_array()).and_then(|a| {
        let d = a.first()?.as_u64()?;
        let t = a.get(1)?.as_u64()?;
        Some((d, t))
    });
    let file_pct = v.get("pct").and_then(|x| x.as_f64()).unwrap_or(0.0);
    // the step fraction is ground truth while TRAIN runs — recompute the
    // stage-weighted pct from it; otherwise the engine's own pct stands
    let pct = if stage == "train" {
        stage_pct("train", 0.0, steps.map(|(d, t)| if t > 0 { d as f64 * 100.0 / t as f64 } else { 0.0 }))
    } else {
        file_pct
    };
    progress_display(
        stage,
        pct,
        steps,
        v.get("eta_sec").and_then(|x| x.as_f64()),
        v.get("loss").and_then(|x| x.as_f64()),
        v.get("gpu_util").and_then(|x| x.as_f64()),
        v.get("vram_util").and_then(|x| x.as_f64()),
        v.get("cost_per_hr").and_then(|x| x.as_f64()),
        v.get("spend_est").and_then(|x| x.as_f64()),
        v.get("uptime_min").and_then(|x| x.as_f64()),
        age_sec,
    )
}

fn progress_missing() -> serde_json::Value {
    serde_json::json!({
        "present": false,
        "display": {
            "present": false, "stale": true, "stage": "unknown", "pct": 0.0,
            "bar": "", "label": "stage unknown — tail below",
            "load_line": "", "eta_line": "", "loss": null,
        }
    })
}

/// Reads the workspace snapshot fetch_adapter.py publishes.
pub fn cloud_progress_impl(base: &Path) -> serde_json::Value {
    let p = base.join(CLOUD_PROGRESS_FILE);
    let Ok(raw) = std::fs::read_to_string(&p) else {
        return progress_missing();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return progress_missing();
    };
    let age = std::fs::metadata(&p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX);
    serde_json::json!({ "present": true, "raw": v, "display": cloud_progress_value_to_display(&v, age) })
}

/// The app boundary — the same workspace base every runpod command uses.
#[tauri::command]
pub fn cloud_progress() -> serde_json::Value {
    cloud_progress_impl(&hf_base())
}

/// Local FOUNDRY progress — same display shape (stage TRAIN), no spend.
/// Pure tail parse; `running` (the pgrep gate) decides liveness upstream.
pub fn local_progress_impl(running: bool, log_text: &str) -> serde_json::Value {
    if !running {
        return serde_json::json!({ "present": false, "running": false });
    }
    let step = parse_tqdm(log_text);
    let loss = last_loss_value(log_text);
    let (pct, steps, eta) = match step {
        Some(s) => (
            s.pct.clamp(0.0, 100.0),
            Some((s.done, s.total)),
            s.eta_sec.map(|e| e as f64),
        ),
        None => (0.0, None, None),
    };
    // a local run has no cloud stages — the raw step pct IS the whole bar
    let disp = progress_display("train", pct, steps, eta, loss, None, None, None, None, None, 0);
    serde_json::json!({ "present": true, "running": true, "display": disp })
}

/// The app boundary — gated on train_running() so a quiet foundry costs
/// one pgrep and nothing else (the FOUNDRY poll rides its existing 15s loop).
#[tauri::command]
pub fn local_progress() -> serde_json::Value {
    let running = crate::foundry::train_running();
    let text = if running {
        read_tail(&crate::foundry::train_log_path(), 16 * 1024)
    } else {
        String::new()
    };
    local_progress_impl(running, &text)
}

// ---------------------------------------------------------------------------
// cloud status — one payload for the 3s poll
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn runpod_cloud_status() -> serde_json::Value {
    let jobs = jobs_dir();
    let (busy, detail) = cloud_busy_impl(&jobs, RUNPOD_TRAIN_JOB);
    let (dbusy, ddetail) = cloud_busy_impl(&jobs, RUNPOD_DEPLOY_JOB);
    let train_job = job_status_inner(RUNPOD_TRAIN_JOB);
    // while a job lives, surface the runner's stage lines (job log first,
    // cloud_waiter.log fallback — see runner_log_tail)
    let runner_tail = if busy && matches!(train_job.state.as_str(), "running" | "stale") {
        runner_log_tail(&jobs)
    } else {
        String::new()
    };
    serde_json::json!({
        "busy": busy,
        "detail": detail,
        "deploy_busy": dbusy,
        "deploy_detail": ddetail,
        "train_job": train_job,
        "deploy_job": job_status_inner(RUNPOD_DEPLOY_JOB),
        "runner_tail": runner_tail,
    })
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_never_signals(s: &str, what: &str) {
        assert!(!s.contains("kill"), "{what} must not contain 'kill'");
        assert!(!s.contains("pkill"), "{what} must not contain 'pkill'");
        assert!(!s.contains("kill -"), "{what} must not signal");
        assert!(!s.contains("SIGTERM") && !s.contains("SIGKILL"), "{what} must not signal");
    }

    #[test]
    fn runpod_scripts_never_kill_and_carry_the_plan() {
        let hdr = job_script_header(RUNPOD_TRAIN_JOB);
        let t = build_runpod_train_script(&hdr, "zai-org/GLM-4.7-Flash", "my_character", "configs/my_character.yaml", "my-character", 5.0);
        assert_never_signals(&t, "train script");
        assert!(t.contains("python3.11 \"$BASE/scripts/runpod_train.py\""));
        assert!(t.contains("--dataset my_character"));
        assert!(t.contains("--config configs/my_character.yaml"));
        assert!(t.contains("--version my-character"));
        assert!(t.contains("--max-budget 5"));
        // the engine terminates the pod via API — and only AFTER verified
        // retrieval; the wrapper must not try
        assert!(!t.contains("podTerminate"));
        assert!(t.contains("flock -n 9"));
        assert!(t.contains("ok:glm-4.7-flash:my-character"));
        // v3: the done-line names the artifact the engine actually lands
        assert!(t.contains("saves/my-character/adapter.tar.gz"), "{t}");

        let d = build_runpod_deploy_script(&job_script_header(RUNPOD_DEPLOY_JOB), "my-character");
        assert_never_signals(&d, "deploy script");
        // v3: extract the landed tar IN PLACE, then find the adapter under it
        assert!(d.contains("saves/my-character/adapter.tar.gz"), "{d}");
        assert!(d.contains("tar xzf \"$TAR\" -C \"$SAVE\""), "{d}");
        assert!(d.contains("find \"$SAVE\" -name adapter_model.safetensors"), "{d}");
        assert!(d.contains("convert_lora_to_gguf.py"));
        assert!(d.contains("PYTHONNOUSERSITE=1"));
        assert!(d.contains("ADAPTER %s")); // proven single-ADAPTER modelfile
        assert!(d.contains("FROM glm-4.7-flash:32k"));
        assert!(d.contains("ollama create"));
        assert!(d.contains("ok:$TAG"));
        assert_never_signals(&hdr, "shared header");
    }

    #[test]
    fn key_write_sets_0600_and_validates() {
        let tmp = std::env::temp_dir().join(format!("tulpa_runpod_key_test_{}", std::process::id()));
        let dir = tmp.join("nested/deeper");
        let p = runpod_key_write_impl(&dir, "  rp_abcdefgh12345678  ").expect("write");
        assert_eq!(p, dir.join("runpod_key"));
        // the 0600 mode is a unix permission; Windows keeps the test's other halves
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "key file must be 0600, got {:o}", mode);
        }
        let body = std::fs::read_to_string(&p).unwrap();
        assert_eq!(body, "rp_abcdefgh12345678\n", "trimmed + trailing newline");
        // idempotent rewrite keeps perms
        runpod_key_write_impl(&dir, "rp_zyxwvu98765432").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode2 = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode2 & 0o777, 0o600);
        }
        // degenerate keys refused — nothing written
        assert!(runpod_key_write_impl(&tmp.join("x"), "short").is_err());
        assert!(runpod_key_write_impl(&tmp.join("x"), "").is_err());
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    #[test]
    fn gate_matrix_names_every_missing_prerequisite() {
        // v0.4.2 gating matrix: key file + dataset + config + version ONLY —
        // hf login is GONE (v3 transport is the ephemeral encrypted gist)
        // nothing at all → all four named, in order
        let e = gate_check(false, None, None, "").unwrap_err();
        assert!(e.contains("RunPod key file"), "{e}");
        assert!(e.contains("dataset"), "{e}");
        assert!(e.contains("config yaml"), "{e}");
        assert!(e.contains("version"), "{e}");
        assert!(!e.contains("hf"), "hf login must not gate anymore: {e}");
        assert!(!e.to_lowercase().contains("hugging"), "no HF anywhere: {e}");
        // key only → precisely the rest
        let e = gate_check(true, Some("my_character"), None, "").unwrap_err();
        assert!(!e.contains("RunPod key"), "{e}");
        assert!(e.contains("config yaml"), "{e}");
        // bad version is its own precise error
        assert!(gate_check(true, Some("d"), Some("c"), "My-Character").unwrap_err().contains("bad version"));
        assert!(gate_check(true, Some("d"), Some("c"), "../evil").is_err());
        // everything present → armed (no hf credential asked, ever)
        assert!(gate_check(true, Some("my_character"), Some("configs/my_character.yaml"), "my-character").is_ok());
    }

    #[test]
    fn cloud_busy_reads_status_file_and_ignores_stale() {
        let tmp = std::env::temp_dir().join(format!("tulpa_runpod_busy_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // empty → free
        assert!(!cloud_busy_impl(&tmp, RUNPOD_TRAIN_JOB).0);
        // fresh running → busy
        std::fs::write(tmp.join(format!("{RUNPOD_TRAIN_JOB}.status")), "running\n").unwrap();
        let (busy, detail) = cloud_busy_impl(&tmp, RUNPOD_TRAIN_JOB);
        assert!(busy, "fresh running must block");
        assert!(detail.contains("running"), "{detail}");
        // 7h-old running → stale, free (flock is the real gate)
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 3600);
        let f = std::fs::File::options().write(true).open(tmp.join(format!("{RUNPOD_TRAIN_JOB}.status"))).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(old)).unwrap();
        drop(f);
        assert!(!cloud_busy_impl(&tmp, RUNPOD_TRAIN_JOB).0, "stale running must not block");
        // finished jobs → free
        std::fs::write(tmp.join(format!("{RUNPOD_TRAIN_JOB}.status")), "ok:glm-4.7-flash:x\n").unwrap();
        assert!(!cloud_busy_impl(&tmp, RUNPOD_TRAIN_JOB).0);
        std::fs::write(tmp.join(format!("{RUNPOD_TRAIN_JOB}.status")), "failed:boom\n").unwrap();
        assert!(!cloud_busy_impl(&tmp, RUNPOD_TRAIN_JOB).0);
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn launch_refuses_missing_key_before_any_script_or_spawn() {
        // fake missing key + isolated jobs dir: the REAL DRY-validation —
        // clean error, nothing written, nothing spawned
        let tmp = std::env::temp_dir().join(format!("tulpa_runpod_launch_test_{}", std::process::id()));
        let jobs = tmp.join("jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let fake_key = tmp.join("no_such_runpod_key");
        let before = std::fs::read_dir(&jobs).unwrap().count();
        let r = runpod_launch_impl("stock", "my_character", "my_character.yaml", "my-character", false, &fake_key, &jobs);
        let err = r.unwrap_err();
        assert!(err.contains("no RunPod key file"), "{err}");
        assert!(err.contains("SAVE KEY"), "{err}");
        let after = std::fs::read_dir(&jobs).unwrap().count();
        assert_eq!(before, after, "launch with a missing key must not write or spawn anything");
        // traversal attempts die at validation, before the gate
        assert!(runpod_launch_impl("stock", "../escape", "my_character.yaml", "x1", true, &fake_key, &jobs).is_err());
        assert!(runpod_launch_impl("stock", "my_character", "../../etc/passwd", "x2", true, &fake_key, &jobs).is_err());
        assert!(runpod_launch_impl("stock", "my_character", "my_character.yaml", "BAD TAG", true, &fake_key, &jobs).is_err());
        // normalize is idempotent + prefix-safe
        assert_eq!(normalize_config("my_character.yaml"), "configs/my_character.yaml");
        assert_eq!(normalize_config("configs/a.yaml"), "configs/a.yaml");
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn scans_read_the_real_workspace() {
        let dss = scan_datasets_impl(&weights_path("datasets")).expect("datasets scan");
        // sorted by pairs desc, names only, every entry carrying a pair count
        assert!(dss.first().unwrap().pairs >= dss.last().unwrap().pairs);
        assert!(dss.iter().all(|d| !d.dataset.contains('/')), "{dss:?}");
        let cfgs = scan_configs_impl(&weights_path("configs")).expect("configs scan");
        assert!(cfgs.iter().all(|c| !c.contains('/')), "file names only: {cfgs:?}");
    }

    #[test]
    fn deploy_refuses_when_the_pull_has_not_landed() {
        let tmp = std::env::temp_dir().join(format!("tulpa_runpod_deploy_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let err = runpod_deploy_impl("never-trained-xyz", true, &tmp, &tmp).unwrap_err();
        assert!(err.contains("adapter not landed yet"), "{err}");
        assert!(err.contains("saves/never-trained-xyz/adapter.tar.gz"), "{err}");
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    #[test]
    fn deploy_gate_passes_on_the_v3_tar_layout() {
        // fixture: the v3 engine lands saves/<v>/adapter.tar.gz whose members
        // unpack into a NESTED peft adapter (pod layout: saves/<v>/saves/…)
        let tmp = std::env::temp_dir().join(format!("tulpa_runpod_deploy_fixture_{}", std::process::id()));
        let base = tmp.join("weights");
        let save = base.join("saves/fixture-v");
        std::fs::create_dir_all(&save).unwrap();
        let stage = tmp.join("stage/saves/fixture-v/saves/hdfs/peft/checkpoint-30");
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("adapter_model.safetensors"), b"fake-safetensors").unwrap();
        std::fs::write(stage.join("adapter_config.json"), b"{}").unwrap();
        let tar = save.join("adapter.tar.gz");
        let st = Command::new("tar")
            .args(["czf"])
            .arg(&tar)
            .arg("-C")
            .arg(tmp.join("stage"))
            .arg("saves")
            .status()
            .expect("tar must be available for the fixture");
        assert!(st.success(), "fixture tar must build");

        let jobs = tmp.join("jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        // the gate arms on the v3 layout; the plan is the extract→find→convert chain
        let plan = runpod_deploy_impl("fixture-v", true, &jobs, &base).expect("v3 tar layout must arm deploy");
        assert_eq!(plan["dry_run"], serde_json::json!(true));
        let script = plan["script"].as_str().unwrap();
        assert!(script.contains("tar xzf \"$TAR\" -C \"$SAVE\""), "{script}");
        assert!(script.contains("adapter_model.safetensors"), "{script}");
        assert!(script.contains("adapters/fixture-v.gguf"), "{script}");
        assert!(script.contains("ollama create"), "{script}");

        // extracted-adapter fallback: once unpacked (as a previous deploy
        // attempt leaves it), the gate also arms with the tar gone —
        // RETRY DEPLOY keeps working
        let ex = Command::new("tar")
            .args(["xzf"])
            .arg(&tar)
            .arg("-C")
            .arg(&save)
            .status()
            .expect("tar extract");
        assert!(ex.success());
        assert!(find_adapter_model(&save, 0).is_some(), "fixture must contain the adapter after extract");
        std::fs::remove_file(&tar).unwrap();
        assert!(
            runpod_deploy_impl("fixture-v", true, &jobs, &base).is_ok(),
            "an extracted adapter must also arm deploy (tar no longer required)"
        );
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    #[test]
    fn runner_tail_prefers_the_job_log_then_falls_back_cleanly() {
        let tmp = std::env::temp_dir().join(format!("tulpa_runpod_tail_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // primary: the job log tees the runner's stage lines
        std::fs::write(
            tmp.join(format!("{RUNPOD_TRAIN_JOB}.log")),
            "[1/6] kit packed\n[2/6] kit on ephemeral gist\n[3/6] pod up\n",
        )
        .unwrap();
        let tail = runner_log_tail(&tmp);
        assert!(tail.contains("[2/6] kit on ephemeral gist"), "{tail}");
        // empty job log → the waiter-log fallback path runs without panic
        std::fs::write(tmp.join(format!("{RUNPOD_TRAIN_JOB}.log")), "").unwrap();
        let _ = runner_log_tail(&tmp);
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    // -----------------------------------------------------------------------
    // v0.4.3 PROGRESS — tqdm parser, stage→pct mapping, display derivation
    // -----------------------------------------------------------------------

    #[test]
    fn tqdm_parser_survives_carriage_returns_and_fixtures() {
        // tqdm redraws ONE line with \r — the LAST (rightmost) frame wins
        let cr = "\r";
        let t = format!(
            "hub done{cr} 45%|████▌     | 90/200 [01:23<01:30, 1.22it/s]{cr} \
             46%|████▋    | 92/200 [01:25<01:28, 1.20it/s]{cr}"
        );
        let s = parse_tqdm(&t).expect("frame in cr stream");
        assert_eq!((s.pct, s.done, s.total), (46.0, 92, 200));
        assert_eq!(s.eta_sec, Some(88));
        // plain single frame, s/it rate style, MM:SS remaining
        let s = parse_tqdm("  7%|▋            | 10/150 [00:42<09:12, 1.02s/it]").unwrap();
        assert_eq!((s.pct, s.done, s.total), (7.0, 10, 150));
        assert_eq!(s.eta_sec, Some(9 * 60 + 12));
        // H:MM:SS remaining
        let s = parse_tqdm(" 20%|██        | 30/150 [00:10<1:02:03, 2.00s/it]").unwrap();
        assert_eq!(s.eta_sec, Some(3723));
        // the 4KB window: only the tail is scanned — a frame beyond it is
        // ignored, the newest inside it wins
        let far = format!("{}{}", "x".repeat(5000), " 99%|█████████▉| 297/300 [09:41<0:06, 2.05it/s]");
        assert_eq!(parse_tqdm(&far).unwrap().pct, 99.0);
        // unicode bar glyphs straddling the window boundary must not panic
        let blocky = format!("{}{}", "▉".repeat(3000), " 42%|▊| 4/10 [00:01<00:09, 1.00s/it]");
        assert_eq!(parse_tqdm(&blocky).unwrap().done, 4);
        // no tqdm anywhere → None (pre-train stages, garbage)
        assert!(parse_tqdm("").is_none());
        assert!(parse_tqdm("hello world\nno progress here").is_none());
        // a bare %| with no digits before it is skipped, not a crash
        assert!(parse_tqdm("%%||/ [x<y]").is_none());
    }

    #[test]
    fn stage_pct_mapping_is_stage_weighted() {
        assert_eq!(stage_pct("boot", 0.0, None), 2.0);
        // pull window: uptime 0 min → 10%, 12.5 min → 35%, ≥25 min clamps 60
        assert_eq!(stage_pct("pull", 0.0, None), 10.0);
        assert_eq!(stage_pct("pull", 12.5, None), 35.0);
        assert_eq!(stage_pct("pull", 25.0, None), 60.0);
        assert_eq!(stage_pct("pull", 90.0, None), 60.0);
        // train: step fraction maps 60→100, clamped both ways
        assert_eq!(stage_pct("train", 0.0, Some(0.0)), 60.0);
        assert_eq!(stage_pct("train", 0.0, Some(45.0)), 78.0);
        assert_eq!(stage_pct("train", 0.0, Some(100.0)), 100.0);
        assert_eq!(stage_pct("train", 0.0, Some(140.0)), 100.0);
        assert_eq!(stage_pct("train", 0.0, None), 60.0); // weights loading
        assert_eq!(stage_pct("fetch", 0.0, None), 100.0);
        assert_eq!(stage_pct("mystery", 10.0, Some(50.0)), 0.0);
    }

    #[test]
    fn loss_parser_takes_the_last_value() {
        let t = "{'loss': 2.1000, 'grad_norm': 1.0}{'loss': 1.9877, 'grad_norm': 0.9}";
        assert_eq!(last_loss_value(t), Some(1.9877));
        assert_eq!(last_loss_value("no losses logged"), None);
        assert_eq!(last_loss_value(""), None);
    }

    #[test]
    fn bar_cells_fill_and_clamp() {
        assert_eq!(bar_cells(0.0, 24, '▓', '░'), "░".repeat(24));
        assert_eq!(bar_cells(100.0, 24, '▓', '░'), "▓".repeat(24));
        assert_eq!(bar_cells(50.0, 4, '▓', '░'), "▓▓░░");
        assert_eq!(bar_cells(62.0, 5, '▓', '░'), "▓▓▓░░"); // load-bar shape
        assert_eq!(bar_cells(150.0, 4, '▓', '░'), "▓▓▓▓");
        assert_eq!(bar_cells(-5.0, 4, '▓', '░'), "░░░░");
    }

    #[test]
    fn cloud_progress_display_from_the_live_fixture_body() {
        // the EXACT body dropped at <workspace>/logs/cloud_progress.json for
        // the live-read check (and the shape every future run publishes)
        let body = r#"{"pod_id":"uj4y1fgu4g49jo","version":"my-character","stage":"train","gpu_util":96,"vram_util":71,"uptime_min":38.5,"cost_per_hr":1.19,"spend_est":0.763,"steps":[90,200],"pct":78.0,"eta_sec":540,"loss":1.9877,"ts":1789000000}"#;
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        let fresh = cloud_progress_value_to_display(&v, 30);
        assert!(fresh.present && !fresh.stale);
        // bar is stage-weighted (steps 90/200 → 45% → 60+40×0.45 = 78%) —
        // 24 cells, 19 filled
        assert_eq!(fresh.pct, 78.0);
        assert_eq!(fresh.bar.chars().count(), 24);
        assert_eq!(fresh.bar.chars().filter(|c| *c == '▓').count(), 19);
        // the LABEL shows the raw step fraction, not the weighted pct
        assert_eq!(fresh.label, "TRAIN 45% · step 90/200");
        // load bars: 96% of 5 cells → 5 (round 4.8→5), 71% → 4 (3.55→4)
        assert_eq!(fresh.load_line, "GPU ▓▓▓▓▓ 96% · VRAM ▓▓▓▓░ 71%");
        assert_eq!(fresh.eta_line, "ETA ~9m · $0.76 spent (rate $1.19/hr)");
        assert_eq!(fresh.loss, Some(1.9877));
        // stale age flips the flag without touching the strings
        let old = cloud_progress_value_to_display(&v, 300);
        assert!(old.stale);
        assert_eq!(old.bar, fresh.bar);
        // a pull-stage fixture: no steps, uptime drives pct, ETA heuristic
        let pull = r#"{"stage":"pull","gpu_util":0,"vram_util":3,"uptime_min":12.5,"cost_per_hr":1.19,"spend_est":0.248,"steps":null,"pct":35.0,"eta_sec":750,"loss":null,"ts":1789000000}"#;
        let d = cloud_progress_value_to_display(&serde_json::from_str::<serde_json::Value>(pull).unwrap(), 10);
        assert_eq!(d.label, "STAGE 3 · PULL");
        assert_eq!(d.pct, 35.0);
        assert_eq!(d.eta_line, "ETA ~12m · $0.25 spent (rate $1.19/hr)");
        assert!(d.load_line.contains("VRAM ░░░░░ 3%"), "{}", d.load_line);
    }

    #[test]
    fn cloud_progress_missing_file_is_honest() {
        let tmp = std::env::temp_dir().join(format!("tulpa_progress_missing_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let v = cloud_progress_impl(&tmp);
        assert_eq!(v["present"], serde_json::json!(false));
        assert_eq!(v["display"]["label"], "stage unknown — tail below");
        // torn JSON (mid-write read) is treated the same — never a panic
        std::fs::create_dir_all(tmp.join("logs")).unwrap();
        std::fs::write(tmp.join("logs").join("cloud_progress.json"), "{\"stage\":\"tr").unwrap();
        let v = cloud_progress_impl(&tmp);
        assert_eq!(v["present"], serde_json::json!(false));
        let _ = std::fs::remove_dir_all(&tmp); // test artifacts only
    }

    #[test]
    fn cloud_progress_real_workspace_path_reads_when_published() {
        // live-read hook: with the real fixture (or a real run) publishing
        // the file this exercises the FULL real path — file → JSON → display;
        // without it the command must still answer honestly (present:false)
        let v = cloud_progress_impl(&hf_base());
        if v["present"] != serde_json::json!(true) {
            return; // nothing published right now — honest absence
        }
        let d = &v["display"];
        assert_eq!(d["present"], serde_json::json!(true));
        assert_eq!(d["bar"].as_str().unwrap().chars().count(), 24);
    }

    #[test]
    fn local_progress_shape_matches_the_cloud_card() {
        // quiet foundry → honest absence, no reads
        let v = local_progress_impl(false, "");
        assert_eq!(v["present"], serde_json::json!(false));
        // running with a tqdm tail — raw step pct IS the whole bar, stage TRAIN
        let log = "weights loaded\r{'loss': 1.5123}\r 45%|████▌     | 90/200 [01:23<01:30, 1.22it/s]\r";
        let v = local_progress_impl(true, log);
        assert_eq!(v["present"], serde_json::json!(true));
        let d = &v["display"];
        assert_eq!(d["stage"], "train"); // internal key; the LABEL carries "TRAIN"
        assert_eq!(d["label"], "TRAIN 45% · step 90/200");
        assert_eq!(d["eta_line"], "ETA ~1m"); // no spend rows for local runs
        assert_eq!(d["loss"], serde_json::json!(1.5123));
        assert_eq!(d["load_line"], ""); // local GPU bars come from SYS RAM panel
        // running but no tqdm yet (weights loading) → 0% + loading label
        let v = local_progress_impl(true, "loading checkpoint shards…");
        assert_eq!(v["display"]["pct"], serde_json::json!(0.0));
        assert_eq!(v["display"]["label"], "TRAIN — loading weights");
    }
}
