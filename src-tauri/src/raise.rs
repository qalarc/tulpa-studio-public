//! ▚ RAISE — the character funnel's local file layer (v0.4.0).
//!
//! The funnel lives in the UI (ui/main.js `RAISE` section); this module is
//! everything that must touch disk or native dialogs:
//!
//!   raise_pick_dir(app)            folder dialog opening at
//!                                  the character vault (`TULPA_CHARACTERS_HOME`)/
//!   raise_scan_package(path)       IMPORT EXISTING PACKAGE — inventory of a
//!                                  goetica training_export (persona card,
//!                                  corpora w/ line counts, eval set count,
//!                                  style contract, directions, canon docs;
//!                                  found/missing per role)
//!   raise_save_spec(char, md)      persist the CREATE step's spec.md
//!   raise_material_status(char)    SUMMARY step: read the MATERIAL job's
//!                                  manifest + counts back
//!   raise_finalize_dataset(char,
//!                          dataset) SUMMARY: pairs_draft.jsonl ->
//!                                  datasets/<dataset>/pairs_alpaca.jsonl in
//!                                  the glm_47 weights workspace (+ eval draft
//!                                  kept in the raise dir for GATES) +
//!                                  dataset_info.json registration
//!   raise_verify_dataset(dataset)  registration + line-by-line JSONL
//!                                  validity + pair count (the staged-set
//!                                  check rides this)
//!   raise_generate_yaml(...)       configs/<dataset>.yaml in the engine's
//!                                  LoRA config shape (template glm4_7)
//!
//! Guards: every dataset/slug name is validated `[A-Za-z0-9_-]`; finalize
//! NEVER overwrites an existing pairs_alpaca.jsonl (a staged set shows as
//! already-staged instead); yaml writing
//! only ever creates configs/<name>.yaml inside the weights workspace.

use serde::Serialize;
use std::path::{Path, PathBuf};

/// Under the Tulpa engine workspace (`TULPA_WEIGHTS_HOME` — see paths.rs).
fn weights_path(rel: &str) -> PathBuf {
    crate::paths::weights_home().join(rel)
}

pub fn valid_dataset_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

// ---------------- folder picker ----------------

/// Folder dialog opening in the character vault (`TULPA_CHARACTERS_HOME`).
/// Async command — the blocking GTK dialog must run off the main
/// thread (same requirement as composer_browse).
#[tauri::command]
pub async fn raise_pick_dir(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    let start = crate::paths::characters_home();
    let picked = app
        .dialog()
        .file()
        .set_title("Tulpa Studio — choose the character's training_export folder")
        .set_directory(&start)
        .blocking_pick_folder();
    picked
        .as_ref()
        .and_then(|f| f.as_path())
        .map(|p| p.display().to_string())
        .ok_or_else(|| "no folder chosen".into())
}

// ---------------- package inventory (IMPORT EXISTING PACKAGE) ----------------

#[derive(Serialize, Debug)]
pub struct PackageItem {
    pub role: String,      // "persona card" | "corpus" | "eval set" | ...
    pub file: String,      // file name ("" when missing)
    pub found: bool,
    pub detail: String,    // line counts / sizes / notes
}

#[derive(Serialize, Debug)]
pub struct PackageInventory {
    pub path: String,
    pub name_suggestion: String, // parent dir name, e.g. "my-character"
    pub items: Vec<PackageItem>,
    pub eval_path: String,       // usable GATES input when found
    pub ok: bool,                // all REQUIRED roles found
}

fn count_lines(p: &Path) -> u64 {
    std::fs::read_to_string(p)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count() as u64)
        .unwrap_or(0)
}

/// Scan a training_export folder into the inventory. Pure file reading —
/// missing roles come back as found:false, never as errors.
pub fn scan_package_impl(path: &str) -> Result<PackageInventory, String> {
    let dir = PathBuf::from(path);
    if !dir.is_absolute() {
        return Err(format!("not an absolute path: {path}"));
    }
    if !dir.is_dir() {
        return Err(format!("not a folder: {path}"));
    }
    let mut items: Vec<PackageItem> = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();

    let find = |prefix: &str, exts: &[&str]| -> Option<String> {
        names
            .iter()
            .find(|n| {
                n.to_ascii_lowercase().starts_with(prefix)
                    && exts.iter().any(|e| n.to_ascii_lowercase().ends_with(e))
            })
            .cloned()
    };

    let mut ok = true;
    let mut req = |item: PackageItem| {
        if !item.found {
            ok = false;
        }
        items.push(item);
    };

    // persona card
    match find("persona_card", &[".md", ".txt"]) {
        Some(f) => req(PackageItem {
            role: "persona card".into(),
            detail: format!("{} lines", count_lines(&dir.join(&f))),
            file: f,
            found: true,
        }),
        None => req(PackageItem {
            role: "persona card".into(),
            file: String::new(),
            found: false,
            detail: "persona_card*.md not found".into(),
        }),
    }
    // eval set
    let eval_path = dir.join("eval_set.jsonl");
    let eval_found = eval_path.is_file();
    let eval_probes = if eval_found { count_lines(&eval_path) } else { 0 };
    req(PackageItem {
        role: "eval set".into(),
        file: if eval_found { "eval_set.jsonl".into() } else { String::new() },
        found: eval_found,
        detail: if eval_found { format!("{eval_probes} probes") } else { "eval_set.jsonl not found".into() },
    });
    // style contract + directions (strongly wanted, not fatal)
    for (role, prefix) in [("style contract", "style_fusion"), ("directions", "tulpa_training_directions")] {
        match find(prefix, &[".md", ".txt"]) {
            Some(f) => items.push(PackageItem {
                role: role.into(),
                file: f.clone(),
                found: true,
                detail: format!("{} lines", count_lines(&dir.join(&f))),
            }),
            None => items.push(PackageItem {
                role: role.into(),
                file: String::new(),
                found: false,
                detail: format!("{prefix}*.md not found"),
            }),
        }
    }
    // corpora: every sft_*.jsonl
    let mut corpora = 0usize;
    for n in &names {
        if n.to_ascii_lowercase().starts_with("sft_") && n.ends_with(".jsonl") {
            corpora += 1;
            items.push(PackageItem {
                role: "corpus".into(),
                file: n.clone(),
                found: true,
                detail: format!("{} pairs", count_lines(&dir.join(n))),
            });
        }
    }
    if corpora == 0 {
        ok = false;
        items.push(PackageItem {
            role: "corpus".into(),
            file: String::new(),
            found: false,
            detail: "no sft_*.jsonl corpora found".into(),
        });
    }
    // canon docs: remaining .md files
    let reserved = ["persona_card", "style_fusion", "tulpa_training_directions", "eval_set"];
    let canon: Vec<&String> = names
        .iter()
        .filter(|n| {
            n.to_ascii_lowercase().ends_with(".md")
                && !reserved
                    .iter()
                    .any(|r| n.to_ascii_lowercase().starts_with(r))
        })
        .collect();
    if !canon.is_empty() {
        items.push(PackageItem {
            role: "canon docs".into(),
            file: canon.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
            found: true,
            detail: format!("{} docs", canon.len()),
        });
    }
    // extra structured data
    for extra in ["preference_pairs.jsonl", "reasoning_traces.jsonl"] {
        if dir.join(extra).is_file() {
            items.push(PackageItem {
                role: "extra data".into(),
                file: extra.into(),
                found: true,
                detail: format!("{} lines", count_lines(&dir.join(extra))),
            });
        }
    }

    let name_suggestion = dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "character".into());

    Ok(PackageInventory {
        path: path.to_string(),
        name_suggestion,
        items,
        eval_path: if eval_found { eval_path.display().to_string() } else { String::new() },
        ok,
    })
}

#[tauri::command]
pub fn raise_scan_package(path: String) -> Result<PackageInventory, String> {
    scan_package_impl(&path)
}

// ---------------- spec persistence ----------------

#[tauri::command]
pub fn raise_save_spec(char_slug: String, markdown: String) -> Result<String, String> {
    if !crate::zai::valid_char_slug_public(&char_slug) {
        return Err(format!("bad character slug: {char_slug:?}"));
    }
    let dir = crate::zai::raise_dir(&char_slug);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let p = dir.join("spec.md");
    std::fs::write(&p, markdown).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
    Ok(p.display().to_string())
}

// ---------------- material status (SUMMARY step) ----------------

#[derive(Serialize)]
pub struct MaterialStatus {
    pub exists: bool,
    pub pairs: u64,
    pub passthrough_pairs: u64,
    pub eval_probes: u64,
    pub canon_files: u64,
    /// total chars of the pairs draft — the UI's token estimate (≈ chars/4)
    pub pairs_chars: u64,
    pub digest: String,
    pub categories: serde_json::Value,
    pub examples: serde_json::Value,
    pub files: serde_json::Value,
    pub pairs_path: String,
    pub eval_path: String,
    pub spec_path: String,
    pub spec_exists: bool,
}

/// Read the MATERIAL job's artifacts back (also how a restarted app
/// re-attaches to a funnel that ran earlier).
#[tauri::command]
pub fn raise_material_status(char_slug: String) -> Result<MaterialStatus, String> {
    if !crate::zai::valid_char_slug_public(&char_slug) {
        return Err(format!("bad character slug: {char_slug:?}"));
    }
    let mdir = crate::zai::raise_dir(&char_slug).join("material");
    let empty = MaterialStatus {
        exists: false,
        pairs: 0,
        passthrough_pairs: 0,
        eval_probes: 0,
        canon_files: 0,
        pairs_chars: 0,
        digest: String::new(),
        categories: serde_json::json!({}),
        examples: serde_json::json!({}),
        files: serde_json::json!([]),
        pairs_path: mdir.join("pairs_draft.jsonl").display().to_string(),
        eval_path: mdir.join("eval_draft.jsonl").display().to_string(),
        spec_path: crate::zai::raise_dir(&char_slug).join("spec.md").display().to_string(),
        spec_exists: crate::zai::raise_dir(&char_slug).join("spec.md").is_file(),
    };
    if !mdir.is_dir() {
        return Ok(empty);
    }
    let manifest: serde_json::Value = std::fs::read_to_string(mdir.join("manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::json!({}));
    let stats = manifest.get("stats").cloned().unwrap_or(serde_json::json!({}));
    let pairs_draft = mdir.join("pairs_draft.jsonl");
    let pairs = if pairs_draft.is_file() { count_lines(&pairs_draft) } else { 0 };
    let eval_draft = mdir.join("eval_draft.jsonl");
    let eval_probes = if eval_draft.is_file() { count_lines(&eval_draft) } else { 0 };
    let canon_files = std::fs::read_dir(mdir.join("canon"))
        .map(|rd| rd.flatten().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)).count())
        .unwrap_or(0);
    let pairs_chars = std::fs::metadata(&pairs_draft).map(|m| m.len()).unwrap_or(0);
    Ok(MaterialStatus {
        exists: true,
        pairs,
        passthrough_pairs: stats
            .get("passthrough_pairs")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        eval_probes,
        canon_files: canon_files as u64,
        pairs_chars,
        digest: manifest
            .get("digest")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        categories: stats.get("category_totals").cloned().unwrap_or(serde_json::json!({})),
        examples: stats.get("category_examples").cloned().unwrap_or(serde_json::json!({})),
        files: stats.get("files").cloned().unwrap_or(serde_json::json!([])),
        pairs_path: pairs_draft.display().to_string(),
        eval_path: eval_draft.display().to_string(),
        spec_path: empty.spec_path,
        spec_exists: empty.spec_exists,
    })
}

// ---------------- finalize + verify ----------------

#[derive(Serialize, Debug)]
pub struct FinalizeResult {
    pub dataset: String,
    pub dataset_dir: String,
    pub pairs: u64,
    pub file: String,
    pub eval_path: String,
    pub registered: bool,
}

/// SUMMARY step: materialize the funnel drafts into the weights workspace —
/// `datasets/<dataset>/pairs_alpaca.jsonl` + dataset_info.json registration.
/// Refuses to overwrite an existing pairs_alpaca.jsonl (a staged set must
/// never be clobbered by a half-funnel; the UI shows it as staged).
pub fn finalize_impl(char_slug: &str, dataset: &str) -> Result<FinalizeResult, String> {
    if !crate::zai::valid_char_slug_public(char_slug) {
        return Err(format!("bad character slug: {char_slug:?}"));
    }
    if !valid_dataset_name(dataset) {
        return Err(format!("bad dataset name: {dataset:?} (use a-z 0-9 _ only)"));
    }
    let mdir = crate::zai::raise_dir(char_slug).join("material");
    let pairs_draft = mdir.join("pairs_draft.jsonl");
    if !pairs_draft.is_file() {
        return Err("no material yet — run step 2 (ARRANGE WITH Z.AI) first".into());
    }
    let dest_dir = weights_path(&format!("datasets/{dataset}"));
    let dest = dest_dir.join("pairs_alpaca.jsonl");
    if dest.exists() {
        return Err(format!(
            "{} already exists — pick another dataset name (or keep using the staged set; the SUMMARY panel verifies it)",
            dest.display()
        ));
    }
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("cannot create {}: {e}", dest_dir.display()))?;
    std::fs::copy(&pairs_draft, &dest).map_err(|e| format!("copy failed: {e}"))?;
    let pairs = count_lines(&dest);
    if pairs == 0 {
        let _ = std::fs::remove_file(&dest);
        return Err("pairs draft is empty — nothing to finalize".into());
    }
    // dataset_info.json registration (merge into any existing map)
    let info_path = dest_dir.join("dataset_info.json");
    let mut info: serde_json::Value = std::fs::read_to_string(&info_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::json!({}));
    info[dataset] = serde_json::json!({ "file_name": "pairs_alpaca.jsonl" });
    std::fs::write(
        &info_path,
        serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("cannot write dataset_info.json: {e}"))?;
    // keep the eval draft beside the spec for the EVALUATE step
    let eval_src = mdir.join("eval_draft.jsonl");
    let eval_dest = crate::zai::raise_dir(char_slug).join("eval_set.jsonl");
    if eval_src.is_file() && !eval_dest.exists() {
        let _ = std::fs::copy(&eval_src, &eval_dest);
    }
    Ok(FinalizeResult {
        dataset: dataset.to_string(),
        dataset_dir: dest_dir.display().to_string(),
        pairs,
        file: format!("{dataset}/pairs_alpaca.jsonl"),
        eval_path: if eval_dest.exists() { eval_dest.display().to_string() } else { eval_src.display().to_string() },
        registered: true,
    })
}

#[tauri::command]
pub fn raise_finalize_dataset(char_slug: String, dataset: String) -> Result<FinalizeResult, String> {
    finalize_impl(&char_slug, &dataset)
}

#[derive(Serialize, Debug)]
pub struct VerifyResult {
    pub dataset: String,
    pub registered: bool,
    pub file: String,
    pub exists: bool,
    pub pairs: u64,
    pub invalid_lines: u64,
    pub all_valid: bool,
    pub manifest: serde_json::Value,
}

/// Station-2-style VERIFY: is `<dataset>` registered in its dataset_info.json,
/// does the registered file exist, is EVERY line valid JSONL with an output
/// field, how many pairs. Also reports the staging_manifest.json when present.
pub fn verify_dataset_impl(dataset: &str) -> Result<VerifyResult, String> {
    if !valid_dataset_name(dataset) {
        return Err(format!("bad dataset name: {dataset:?}"));
    }
    let dir = weights_path(&format!("datasets/{dataset}"));
    if !dir.is_dir() {
        return Ok(VerifyResult {
            dataset: dataset.to_string(),
            registered: false,
            file: String::new(),
            exists: false,
            pairs: 0,
            invalid_lines: 0,
            all_valid: false,
            manifest: serde_json::json!(null),
        });
    }
    let info: serde_json::Value = std::fs::read_to_string(dir.join("dataset_info.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::json!({}));
    let file = info
        .get(dataset)
        .and_then(|e| e.get("file_name"))
        .and_then(|f| f.as_str())
        .unwrap_or("")
        .to_string();
    let registered = !file.is_empty();
    let pairs_file = if registered { dir.join(&file) } else { dir.join("pairs_alpaca.jsonl") };
    let exists = pairs_file.is_file();
    let mut pairs = 0u64;
    let mut invalid = 0u64;
    if exists {
        if let Ok(body) = std::fs::read_to_string(&pairs_file) {
            for line in body.lines() {
                let l = line.trim();
                if l.is_empty() {
                    continue;
                }
                match serde_json::from_str::<serde_json::Value>(l) {
                    Ok(v) => {
                        let has_output = v
                            .get("output")
                            .or_else(|| v.get("response"))
                            .map(|o| o.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false))
                            .unwrap_or(false);
                        if has_output {
                            pairs += 1;
                        } else {
                            invalid += 1;
                        }
                    }
                    Err(_) => invalid += 1,
                }
            }
        }
    }
    let manifest: serde_json::Value = std::fs::read_to_string(dir.join("staging_manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::json!(null));
    Ok(VerifyResult {
        dataset: dataset.to_string(),
        registered,
        file,
        exists,
        pairs,
        invalid_lines: invalid,
        all_valid: exists && invalid == 0 && pairs > 0,
        manifest,
    })
}

#[tauri::command]
pub fn raise_verify_dataset(dataset: String) -> Result<VerifyResult, String> {
    verify_dataset_impl(&dataset)
}

// ---------------- config yaml (TRAIN step) ----------------

/// The engine's LoRA config shape (template glm4_7 — the cloud kit runs this
/// file verbatim on the pod, so the real template ships here rather than the
/// placeholder the local pipeline patches in).
pub fn build_raise_yaml(
    dataset: &str,
    rank: u32,
    alpha: u32,
    epochs: u32,
    lr: &str,
    cutoff: u32,
) -> String {
    // the engine workspace — resolved at runtime, never a baked-in path
    let base = crate::paths::weights_home().display().to_string();
    format!(
        r###"### {dataset} LoRA — generated by Tulpa Studio RAISE (v0.4.0)
### dataset: {dataset} · rank {rank} · alpha {alpha} · epochs {epochs} · lr {lr} · cutoff {cutoff}
### template glm4_7 (cloud-kit-runnable verbatim)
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
template: glm4_7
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
"###
    )
}

#[tauri::command]
pub fn raise_generate_yaml(
    dataset: String,
    rank: u32,
    alpha: Option<u32>,
    epochs: u32,
    lr: String,
    cutoff: u32,
) -> Result<serde_json::Value, String> {
    if !valid_dataset_name(&dataset) {
        return Err(format!("bad dataset name: {dataset:?}"));
    }
    if !(1..=3).contains(&epochs) {
        return Err(format!("epochs must be 1-3 (directions: max 3 — overfit kills the ladder), got {epochs}"));
    }
    if !(2..=128).contains(&rank) {
        return Err(format!("rank must be 2-128 (directions suggest 16, range 8-64), got {rank}"));
    }
    let lr_v: f64 = lr
        .trim()
        .parse()
        .map_err(|_| format!("learning rate {lr:?} is not a number (try 1.0e-4)"))?;
    if !(1e-7..=1e-2).contains(&lr_v) {
        return Err(format!("learning rate {lr} looks out of range (1e-7 .. 1e-2)"));
    }
    let mut lr_txt = format!("{lr_v:e}");
    if !lr_txt.contains('.') {
        lr_txt = lr_txt.replace('e', ".0e");
    }
    let alpha_v = alpha.unwrap_or(rank * 2); // directions: alpha = 2×rank
    let cutoff_v = if cutoff == 0 { 2048 } else { cutoff };
    let yaml = build_raise_yaml(&dataset, rank, alpha_v, epochs, &lr_txt, cutoff_v);
    let cfg = weights_path(&format!("configs/{dataset}.yaml"));
    std::fs::create_dir_all(cfg.parent().unwrap())
        .map_err(|e| format!("cannot create configs dir: {e}"))?;
    std::fs::write(&cfg, &yaml).map_err(|e| format!("cannot write {}: {e}", cfg.display()))?;
    Ok(serde_json::json!({
        "path": cfg.display().to_string(),
        "yaml": yaml,
        "rank": rank,
        "alpha": alpha_v,
        "epochs": epochs,
        "lr": lr_txt,
        "cutoff": cutoff_v,
    }))
}

// ---------------- tests ----------------
//
// Tests marked `ignore` need a real Tulpa engine workspace and/or a
// populated character vault (`TULPA_WEIGHTS_HOME`, `TULPA_CHARACTERS_HOME`).
// `cargo test -- --ignored` runs them on a rig that has those.

#[cfg(test)]
mod tests {
    use super::*;

    /// The first `<vault>/<slug>/training_export` on disk, if there is one.
    fn a_real_export() -> Option<PathBuf> {
        std::fs::read_dir(crate::paths::characters_home())
            .ok()?
            .flatten()
            .map(|e| e.path().join("training_export"))
            .find(|p| p.is_dir())
    }

    #[test]
    #[ignore = "needs a populated character vault (set TULPA_CHARACTERS_HOME)"]
    fn package_scan_reads_a_real_export() {
        let export = a_real_export().expect("a <slug>/training_export under TULPA_CHARACTERS_HOME");
        let inv = scan_package_impl(&export.display().to_string())
            .expect("a real training_export must scan");
        assert!(inv.ok, "export should be complete: {:?}", inv.items);
        assert_eq!(inv.name_suggestion, "training_export"); // leaf dir name (UI uses the parent for the name)
        assert!(inv.eval_path.ends_with("eval_set.jsonl"));
        let persona = inv.items.iter().find(|i| i.role == "persona card").unwrap();
        assert!(persona.found && persona.file.starts_with("persona_card"));
        let corpora: Vec<&PackageItem> = inv.items.iter().filter(|i| i.role == "corpus").collect();
        assert!(corpora.len() >= 2, "two corpora expected: {corpora:?}");
        let eval = inv.items.iter().find(|i| i.role == "eval set").unwrap();
        assert!(eval.detail.ends_with(" probes"), "{}", eval.detail);
    }

    #[test]
    fn package_scan_rejects_dirs_without_an_export() {
        // the scan must NOT be order-dependent on a missing role
        let home = crate::paths::home().expect("HOME");
        let missing = scan_package_impl(&home.display().to_string()).expect("dir with no export");
        assert!(!missing.ok, "a random dir must fail the required-role check");
        assert!(scan_package_impl("relative/path").is_err());
        assert!(scan_package_impl("/nonexistent/xyz").is_err());
    }

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn verify_dataset_reports_a_staged_set() {
        // the first registered dataset on disk
        let name = crate::foundry::foundry_datasets()
            .expect("datasets scan")
            .into_iter()
            .map(|d| d.dataset)
            .next()
            .expect("a dataset under the engine");
        let v = verify_dataset_impl(&name).expect("verify");
        assert!(v.exists && v.registered, "a scanned dataset must verify: {v:?}");
        assert!(v.all_valid);
        assert!(v.pairs > 0);
        let gone = verify_dataset_impl("no_such_dataset_xyz").expect("verify");
        assert!(!gone.exists && !gone.registered);
        assert!(verify_dataset_impl("../escape").is_err());
    }

    #[test]
    fn yaml_shape_mirrors_the_engine_config_with_glm4_7_template() {
        // the engine workspace is read from the environment, which the paths
        // test rewrites in parallel — so anchor on what it was before the
        // config was built AND after
        let before = crate::paths::weights_home().display().to_string();
        let y = build_raise_yaml("my_character", 16, 32, 2, "1.0e-4", 2048);
        assert!(y.contains("dataset: my_character"));
        assert!(y.contains("lora_rank: 16"));
        assert!(y.contains("lora_alpha: 32"));
        assert!(y.contains("num_train_epochs: 2.0"));
        assert!(y.contains("learning_rate: 1.0e-4"));
        assert!(y.contains("cutoff_len: 2048"));
        assert!(y.contains("template: glm4_7"));
        assert!(y.contains("saves/my_character/lora"));
        assert!(y.contains("finetuning_type: lora"));
        assert!(y.contains("models/glm-4.7-flash"));
        // every path is anchored on the runtime engine workspace
        let after = crate::paths::weights_home().display().to_string();
        let anchors = [before.as_str(), after.as_str()];
        let has = |prefix: &str, tail: &str| {
            anchors.iter().any(|a| y.contains(&format!("{prefix}{a}{tail}")))
        };
        assert!(has("model_name_or_path: ", "/models/glm-4.7-flash"), "{y}");
        assert!(has("dataset_dir: ", "/datasets/my_character"), "{y}");
        assert!(has("output_dir: ", "/saves/my_character/lora"), "{y}");
        // every absolute path is anchored on the runtime engine workspace —
        // nothing is baked in at compile time
        for line in y.lines() {
            for token in line.split_whitespace() {
                if token.starts_with('/') {
                    assert!(
                        anchors.iter().any(|a| token.starts_with(a)),
                        "path outside the engine workspace: {token}"
                    );
                }
            }
        }
    }

    #[test]
    fn generate_yaml_validates_directions_limits() {
        // epochs cap: the directions say max 3 — overfit kills the ladder
        assert!(raise_generate_yaml_impl_check("my_character", 16, None, 4, "1.0e-4", 2048)
            .unwrap_err()
            .contains("epochs"));
        assert!(raise_generate_yaml_impl_check("my_character", 300, None, 2, "1.0e-4", 2048)
            .unwrap_err()
            .contains("rank"));
        assert!(raise_generate_yaml_impl_check("my_character", 16, None, 2, "banana", 2048)
            .unwrap_err()
            .contains("learning rate"));
        assert!(raise_generate_yaml_impl_check("../evil", 16, None, 2, "1.0e-4", 2048)
            .unwrap_err()
            .contains("dataset name"));
    }

    /// mirrors raise_generate_yaml's validation without touching disk
    fn raise_generate_yaml_impl_check(
        dataset: &str, rank: u32, alpha: Option<u32>, epochs: u32, lr: &str, cutoff: u32,
    ) -> Result<(), String> {
        if !valid_dataset_name(dataset) {
            return Err(format!("bad dataset name: {dataset:?}"));
        }
        if !(1..=3).contains(&epochs) {
            return Err(format!("epochs must be 1-3 (directions: max 3 — overfit kills the ladder), got {epochs}"));
        }
        if !(2..=128).contains(&rank) {
            return Err(format!("rank must be 2-128 (directions suggest 16, range 8-64), got {rank}"));
        }
        lr.parse::<f64>()
            .map_err(|_| format!("learning rate {lr:?} is not a number (try 1.0e-4)"))?;
        let _ = (alpha, cutoff);
        Ok(())
    }

    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn finalize_refuses_missing_material_and_bad_names() {
        assert!(finalize_impl("no_such_char_xyz", "ds_x").unwrap_err().contains("no material"));
        assert!(finalize_impl("bad slug!", "ds_x").unwrap_err().contains("slug"));
        // a real funnel dir with no drafts: create one in the app raise dir
        let slug = "testfunnel_finalize_guard";
        let dir = crate::zai::raise_dir(slug);
        std::fs::create_dir_all(dir.join("material")).unwrap();
        assert!(finalize_impl(slug, "testfunnel_ds").unwrap_err().contains("no material"));
        // with an EMPTY draft: finalize must refuse, not write a dead dataset
        std::fs::write(dir.join("material/pairs_draft.jsonl"), "").unwrap();
        assert!(finalize_impl(slug, "testfunnel_ds").unwrap_err().contains("empty"));
        // with a draft: a fresh name finalizes + registers, then verify agrees
        std::fs::write(dir.join("material/pairs_draft.jsonl"), "{\"instruction\":\"i\",\"input\":\"\",\"output\":\"o\"}\n").unwrap();
        let r = finalize_impl(slug, "testfunnel_ds").expect("finalize ok");
        assert!(r.pairs == 1 && r.registered);
        // with a draft BUT an existing target: refuse (staged-set guard)
        assert!(finalize_impl(slug, "testfunnel_ds").unwrap_err().contains("already exists"));
        let v = verify_dataset_impl("testfunnel_ds").expect("verify");
        assert!(v.all_valid && v.pairs == 1);
        // remove the test dataset + funnel dir (test artifacts only)
        let ds_dir = weights_path("datasets/testfunnel_ds");
        for f in ["pairs_alpaca.jsonl", "dataset_info.json"] {
            let _ = std::fs::remove_file(ds_dir.join(f));
        }
        let _ = std::fs::remove_dir(&ds_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------- v0.4.16 RAISE PROFILES + HANDOFF PROMPT ---------------------
// Save/select whole raise sessions ("select existing or new" on opening the
// tab) and export a complete MCP-style handoff prompt a coding model can
// execute to fill EVERY area of the funnel and report. Profiles live under
// the app root (raise_profiles/); handoffs in raise_exports/.

fn profiles_dir() -> PathBuf {
    crate::paths::app_home().join("raise_profiles")
}
fn handoff_dir() -> PathBuf {
    crate::paths::app_home().join("raise_exports")
}

fn valid_profile_name(s: &str) -> bool {
    valid_dataset_name(s)
}

#[derive(Serialize)]
pub struct RaiseProfileEntry {
    pub name: String,
    pub ts: u64,
    pub step: u64,
    pub dataset: String,
    pub has_spec: bool,
}

/// Save the full funnel state as a named profile (JSON, in-repo).
#[tauri::command]
pub fn raise_profile_save(name: String, json: String) -> Result<String, String> {
    if !valid_profile_name(&name) {
        return Err(format!("profile name must be [A-Za-z0-9_-], ≤48 chars, got {name:?}"));
    }
    // sanity: must parse as JSON so a corrupt save never lands
    serde_json::from_str::<serde_json::Value>(&json)
        .map_err(|e| format!("profile payload is not valid JSON: {e}"))?;
    std::fs::create_dir_all(profiles_dir())
        .map_err(|e| format!("cannot create raise_profiles/: {e}"))?;
    let path = profiles_dir().join(format!("{name}.json"));
    std::fs::write(&path, &json).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

/// List saved profiles, newest first.
#[tauri::command]
pub fn raise_profile_list() -> Result<Vec<RaiseProfileEntry>, String> {
    let mut out = Vec::new();
    let dir = profiles_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return Ok(out), // no profiles yet — not an error
    };
    for e in entries.flatten() {
        let fname = e.file_name().to_string_lossy().to_string();
        if !fname.ends_with(".json") {
            continue;
        }
        let name = fname.trim_end_matches(".json").to_string();
        let body = std::fs::read_to_string(e.path()).unwrap_or_default();
        let v: serde_json::Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let ts = e
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push(RaiseProfileEntry {
            name,
            ts,
            step: v["step"].as_u64().unwrap_or(1),
            dataset: v["dataset"].as_str().unwrap_or("").to_string(),
            has_spec: v["specKept"].as_bool().unwrap_or(false),
        });
    }
    out.sort_by(|a, b| b.ts.cmp(&a.ts));
    Ok(out)
}

/// Read a saved profile's full JSON (name-validated, no traversal).
#[tauri::command]
pub fn raise_profile_read(name: String) -> Result<String, String> {
    if !valid_profile_name(&name) {
        return Err(format!("invalid profile name: {name:?}"));
    }
    std::fs::read_to_string(profiles_dir().join(format!("{name}.json")))
        .map_err(|e| format!("cannot read raise_profiles/{name}.json: {e}"))
}

/// Write a handoff prompt (markdown) to raise_exports/ — returns the path.
#[tauri::command]
pub fn raise_handoff_export(name: String, content: String) -> Result<String, String> {
    if !valid_profile_name(&name) {
        return Err(format!("invalid handoff name: {name:?}"));
    }
    std::fs::create_dir_all(handoff_dir())
        .map_err(|e| format!("cannot create raise_exports/: {e}"))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = handoff_dir().join(format!("handoff_{name}_{ts}.md"));
    std::fs::write(&path, &content).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}
