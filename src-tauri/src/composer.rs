//! THE FOUNDRY — DATASET COMPOSER (v0.2.2).
//!
//! "Drop in the different components of text" — assemble a training set from
//! loose files on disk without touching the glm_47 project by hand.
//!
//! Layout produced under the REAL project root (`<BASE>/datasets/<name>/`):
//!
//!   components/<file>     verbatim copies of everything ingested
//!   manifest.json         {name, created, components:[{name,ctype,size,lines,
//!                          est_tokens,file}], needs_synthesis?, finalized?}
//!   pairs_alpaca.jsonl    (on FINALIZE, when pairs-type components exist)
//!                          normalized {"instruction","input","output"} lines
//!   pairs_synthesized.jsonl (on SYNTHESIZE, from raw .txt/.md components)
//!                          deterministic continuation-style pairs — no LLM
//!   dataset_info.json     llamafactory registration — the SAME per-dataset
//!                          shape the engine's datasets expect:
//!                          {"<name>": {"file_name": "pairs_alpaca.jsonl"}}
//!                          (APPEND/merge — existing entries are NEVER dropped)
//!
//! Component type detection:
//!   .jsonl first line JSON object with instruction/output keys  -> "pairs"
//!   .jsonl first line JSON object with a messages array         -> "messages-pairs"
//!   .txt / .md                                                   -> "raw text"
//!   .csv                                                         -> "raw text"
//!   (.jsonl that parses to something else                        -> "raw text")
//!
//! Commands (internals are plain path-taking fns so tests exercise the exact
//! code the commands call):
//!   composer_browse()                -> native multi-select dialog (tauri
//!                                       dialog plugin, txt/md/jsonl/csv)
//!   composer_ingest(paths, dest)     -> copy into components/ + analyze +
//!                                       manifest update -> component records
//!   composer_remove(name, component) -> drop one component (record + copy)
//!   composer_finalize(name)          -> merge pairs -> pairs_alpaca.jsonl,
//!                                       register in dataset_info.json; if only
//!                                       raw text: needs_synthesis=true + note.
//!   composer_synthesize(name)        -> raw .txt/.md components ->
//!                                       continuation-style pairs written to
//!                                       pairs_synthesized.jsonl + registered
//!                                       (deterministic, offline, no LLM).
//!
//! foundry_datasets() (dropdown scan, datasets/*/pairs*.jsonl) picks the
//! finalized file up automatically — the UI rescans right after FINALIZE.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const PAIRS_FILE: &str = "pairs_alpaca.jsonl";
const SYNTH_FILE: &str = "pairs_synthesized.jsonl";

// ---------------- manifest shapes ----------------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ComponentRecord {
    /// basename inside components/
    pub name: String,
    /// "pairs" | "messages-pairs" | "raw text"
    pub ctype: String,
    /// bytes
    pub size: u64,
    /// non-empty lines
    pub lines: u64,
    /// chars / 4 estimate
    pub est_tokens: u64,
    /// original absolute path the copy came from (provenance)
    pub file: String,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Manifest {
    pub name: String,
    pub created: String,
    #[serde(default)]
    pub components: Vec<ComponentRecord>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_synthesis: bool,
    /// set on successful finalize: {"pairs": N, "file": "pairs_alpaca.jsonl"}
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized: Option<serde_json::Value>,
}

// ---------------- helpers ----------------

/// Dataset names: [A-Za-z0-9._-]{1,64}, no path separators, no leading dot.
/// (rejects "..", "/"-anything, empty — anything that could escape the
/// datasets/ root or confuse llamafactory's dataset_dir lookup)
fn validate_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid dataset name {name:?} — use 1-64 chars of a-z 0-9 . _ - (no path parts)"
        ))
    }
}

fn dataset_root(name: &str) -> Result<PathBuf, String> {
    validate_name(name)?;
    Ok(crate::paths::weights_home().join("datasets").join(name))
}

/// Component names: a SINGLE path segment — 1-128 chars, no `/`, no `\`, not
/// "." or "..", no control chars. Dots, hyphens, underscores and spaces are
/// fine inside (ordinary file names). Every name that reaches a
/// `components/<name>` join must pass this first: `remove_component` deletes
/// what it joins, so an unchecked "../evil" here is an arbitrary-file-delete
/// straight from the IPC boundary.
fn validate_component_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.chars().any(|c| c.is_control());
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid component name {name:?} — a single file name only (no path parts, no control chars, ≤128 chars)"
        ))
    }
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join("manifest.json")
}

fn load_manifest(root: &Path) -> Result<Manifest, String> {
    let p = manifest_path(root);
    let raw = std::fs::read_to_string(&p).map_err(|e| format!("no manifest at {}: {e}", p.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("corrupt manifest {}: {e}", p.display()))
}

fn save_manifest(root: &Path, m: &Manifest) -> Result<(), String> {
    let p = manifest_path(root);
    let body = serde_json::to_string_pretty(m).map_err(|e| e.to_string())? + "\n";
    std::fs::write(&p, body).map_err(|e| format!("cannot write {}: {e}", p.display()))
}

/// Allowed ingest extensions (lowercase, no dot).
fn allowed_ext(name: &str) -> bool {
    matches!(
        name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str(),
        "txt" | "md" | "jsonl" | "csv"
    )
}

// ---------------- type detection ----------------

/// Decide a component's type from its extension + first non-empty line.
pub fn detect_type(path: &Path, sample: &str) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "jsonl" {
        let first = sample.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(first) {
            let obj = v.as_object();
            let has = |k: &str| obj.map(|o| o.contains_key(k)).unwrap_or(false);
            if has("messages") {
                return "messages-pairs";
            }
            if has("instruction") && (has("output") || has("response")) {
                return "pairs";
            }
        }
        "raw text" // jsonl that isn't pair/chat shaped
    } else {
        "raw text" // txt / md / csv
    }
}

/// Analyze one ingested file: size, non-empty lines, chars/4 est tokens, type.
pub fn analyze_component(path: &Path, original: &str) -> Result<ComponentRecord, String> {
    let raw = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&raw);
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count() as u64;
    let est_tokens = (text.chars().count() as u64) / 4;
    let ctype = detect_type(path, &text).to_string();
    Ok(ComponentRecord {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        ctype,
        size: raw.len() as u64,
        lines,
        est_tokens,
        file: original.to_string(),
    })
}

// ---------------- ingest ----------------

/// Copy each source file into `<root>/components/` (collision-safe suffix),
/// analyze the copy, and upsert its record in the manifest.
/// Returns the full component list (post-ingest manifest state).
pub fn ingest_into(root: &Path, paths: &[String]) -> Result<Vec<ComponentRecord>, String> {
    if paths.is_empty() {
        return Err("no files given".into());
    }
    let comp_dir = root.join("components");
    std::fs::create_dir_all(&comp_dir)
        .map_err(|e| format!("cannot create {}: {e}", comp_dir.display()))?;

    let mut manifest = load_manifest(root).unwrap_or(Manifest {
        name: root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        created: crate::timestamp_utc_ms(),
        components: Vec::new(),
        needs_synthesis: false,
        finalized: None,
    });

    for src in paths {
        let src_path = Path::new(src);
        if !src_path.is_absolute() {
            return Err(format!("not an absolute path: {src}"));
        }
        if !src_path.is_file() {
            return Err(format!("not a file: {src}"));
        }
        if !allowed_ext(src) {
            return Err(format!("unsupported type (want .txt .md .jsonl .csv): {src}"));
        }
        // collision-safe destination name: name.ext, name_2.ext, name_3.ext…
        let base = src_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .ok_or_else(|| format!("no file name in {src}"))?;
        let mut dest = comp_dir.join(&base);
        let mut n = 2u32;
        while dest.exists() && dest != src_path {
            let (stem, ext) = match base.rsplit_once('.') {
                Some((s, e)) => (s.to_string(), e.to_string()),
                None => (base.clone(), String::new()),
            };
            let cand = if ext.is_empty() {
                format!("{stem}_{n}")
            } else {
                format!("{stem}_{n}.{ext}")
            };
            dest = comp_dir.join(cand);
            n += 1;
        }
        std::fs::copy(src_path, &dest)
            .map_err(|e| format!("copy {src} -> {}: {e}", dest.display()))?;
        let rec = analyze_component(&dest, src)?;
        // upsert by component name (re-ingesting the same file refreshes it)
        manifest.components.retain(|c| c.name != rec.name);
        manifest.components.push(rec);
    }
    save_manifest(root, &manifest)?;
    Ok(manifest.components)
}

// ---------------- pair normalization ----------------

/// One alpaca-shaped pair (serialize order fixed: instruction, input, output).
/// v0.4.0: Clone + Deserialize added — the RAISE MATERIAL job re-derives
/// pairs from classified chunks and re-reads pre-shaped .jsonl pass-throughs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AlpacaPair {
    pub instruction: String,
    pub input: String,
    pub output: String,
}

/// "pairs" line -> AlpacaPair. Accepts instruction + output|response, optional
/// input. Returns None (caller counts it skipped) when required keys are
/// missing or empty.
pub fn pair_from_pairs_line(v: &serde_json::Value) -> Option<AlpacaPair> {
    let obj = v.as_object()?;
    let get = |k: &str| obj.get(k).and_then(|x| x.as_str()).map(|s| s.trim().to_string());
    let instruction = get("instruction").filter(|s| !s.is_empty())?;
    let output = get("output")
        .or_else(|| get("response"))
        .filter(|s| !s.is_empty())?;
    Some(AlpacaPair {
        instruction,
        input: get("input").unwrap_or_default(),
        output,
    })
}

/// "messages-pairs" line (chat log) -> AlpacaPair: user turns concatenated as
/// the instruction, assistant turns as the output (system turns dropped —
/// same normalization the overnight pipeline applies).
pub fn pair_from_messages_line(v: &serde_json::Value) -> Option<AlpacaPair> {
    let msgs = v.get("messages")?.as_array()?;
    let mut user: Vec<&str> = Vec::new();
    let mut assistant: Vec<&str> = Vec::new();
    for m in msgs {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let content = m.get("content").and_then(|c| c.as_str()).unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        match role {
            "user" => user.push(content),
            "assistant" => assistant.push(content),
            _ => {}
        }
    }
    if user.is_empty() || assistant.is_empty() {
        return None;
    }
    Some(AlpacaPair {
        instruction: user.join("\n"),
        input: String::new(),
        output: assistant.join("\n"),
    })
}

/// Merge every pairs-type component (both "pairs" and "messages-pairs") under
/// `<root>/components/` into `<root>/pairs_alpaca.jsonl`.
/// Returns (pairs_written, lines_skipped, components_used).
pub fn merge_pairs(root: &Path) -> Result<(u64, u64, u64), String> {
    let manifest = load_manifest(root)?;
    let comp_dir = root.join("components");
    let mut out = String::new();
    let (mut written, mut skipped, mut used) = (0u64, 0u64, 0u64);
    for comp in &manifest.components {
        if comp.ctype != "pairs" && comp.ctype != "messages-pairs" {
            continue;
        }
        let path = comp_dir.join(&comp.name);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        used += 1;
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let v: serde_json::Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let pair = if comp.ctype == "messages-pairs" {
                pair_from_messages_line(&v)
            } else {
                pair_from_pairs_line(&v)
            };
            match pair {
                Some(p) => {
                    let j = serde_json::to_string(&p).map_err(|e| e.to_string())?;
                    out.push_str(&j);
                    out.push('\n');
                    written += 1;
                }
                None => skipped += 1,
            }
        }
    }
    if used == 0 {
        return Err("no pairs-type components in the manifest".into());
    }
    std::fs::write(root.join(PAIRS_FILE), out)
        .map_err(|e| format!("cannot write {}: {e}", root.join(PAIRS_FILE).display()))?;
    Ok((written, skipped, used))
}

/// Register `<name>` -> {"file_name": PAIRS_FILE} in `<root>/dataset_info.json`,
/// MERGING with whatever entries already exist there (append, never overwrite).
pub fn register_dataset_info(root: &Path, name: &str) -> Result<(), String> {
    register_dataset_info_file(root, name, PAIRS_FILE)
}

/// Same merge semantics as `register_dataset_info`, but for any pairs file
/// (finalize registers pairs_alpaca.jsonl, synthesize registers
/// pairs_synthesized.jsonl) — existing entries are NEVER dropped.
pub fn register_dataset_info_file(root: &Path, name: &str, file_name: &str) -> Result<(), String> {
    let path = root.join("dataset_info.json");
    let mut map: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    map.insert(
        name.to_string(),
        serde_json::json!({ "file_name": file_name }),
    );
    let body = serde_json::to_string_pretty(&serde_json::Value::Object(map))
        .map_err(|e| e.to_string())?
        + "\n";
    std::fs::write(&path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

// ---------------- offline synthesis (deterministic — no LLM) ---------------
//
// "Upload a text dataset → trainable pairs" bridge: raw .txt/.md components
// become continuation-style alpaca pairs entirely offline. The text is chunked,
// each chunk split at a sentence boundary in its final third, and the front
// becomes the input while the tail becomes the expected continuation. Same
// input always produces the same pairs (no RNG, no clock, no model calls).

/// Fixed instruction for every synthesized pair (continuation style).
pub const SYNTH_INSTRUCTION: &str =
    "Continue this passage in the same voice and style, matching its rhythm and vocabulary:";

/// Chunking window: greedy joins aim ~600 chars, hard cap 800, and chunks
/// shorter than 240 chars can't host a meaningful final-third split.
const CHUNK_AIM: usize = 600;
const CHUNK_MAX: usize = 800;
const CHUNK_MIN_SPLIT: usize = 240;
/// Both the passage (input) and the continuation (output) must carry real
/// content — anything shorter is skipped rather than emitting a stub pair.
const SYNTH_PART_MIN: usize = 40;

fn clen(s: &str) -> usize {
    s.chars().count()
}

/// Strip \r entirely, then collapse any run of 3+ newlines to exactly 2
/// (CRLF files and triple-spaced markdown both normalize to clean paragraphs).
fn normalize_newlines(text: &str) -> String {
    let no_cr = text.replace('\r', "");
    let mut out = String::with_capacity(no_cr.len());
    let mut run = 0usize;
    for ch in no_cr.chars() {
        if ch == '\n' {
            run += 1;
            if run <= 2 {
                out.push(ch);
            }
        } else {
            run = 0;
            out.push(ch);
        }
    }
    out
}

/// Split into paragraphs on blank lines (internal single newlines are kept).
/// Fallback: if no blank line exists at all, each non-empty line is its own
/// paragraph (single-\n split).
pub fn split_paragraphs(text: &str) -> Vec<String> {
    if !text.lines().any(|l| l.trim().is_empty()) {
        return text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
    }
    let mut paras: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                paras.push(cur.join("\n"));
                cur.clear();
            }
        } else {
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        paras.push(cur.join("\n"));
    }
    paras
}

/// Greedily join consecutive paragraphs into chunks: keep adding while the
/// chunk is under the ~600 aim and the join stays within the 800 cap; a
/// paragraph that doesn't fit starts the next chunk.
pub fn chunk_paragraphs(paras: &[String]) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for p in paras {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if cur.is_empty() {
            cur.push_str(p);
            continue;
        }
        let cand = clen(&cur) + 2 + clen(p);
        if clen(&cur) < CHUNK_AIM && cand <= CHUNK_MAX {
            cur.push_str("\n\n");
            cur.push_str(p);
        } else {
            chunks.push(std::mem::take(&mut cur));
            cur.push_str(p);
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

/// Split a chunk (>= CHUNK_MIN_SPLIT chars) at a sentence-ish boundary
/// ('.', '!', '?' or newline) inside its final third, returning
/// (passage, continuation) both trimmed. The LAST valid boundary wins — but
/// one that leaves a real continuation (>= SYNTH_PART_MIN chars after it),
/// so a chunk that simply ends "…period." falls back to the previous
/// sentence end rather than emitting an empty output. None when the chunk is
/// too short or no boundary in the final third splits it validly.
pub fn split_final_third(chunk: &str) -> Option<(String, String)> {
    let chars: Vec<char> = chunk.chars().collect();
    let len = chars.len();
    if len < CHUNK_MIN_SPLIT {
        return None;
    }
    for i in ((len * 2 / 3)..len).rev() {
        if !matches!(chars[i], '.' | '!' | '?' | '\n') {
            continue;
        }
        let input: String = chars[..=i].iter().collect();
        let output: String = chars[i + 1..].iter().collect();
        let (input, output) = (input.trim().to_string(), output.trim().to_string());
        if clen(&input) >= SYNTH_PART_MIN && clen(&output) >= SYNTH_PART_MIN {
            return Some((input, output));
        }
    }
    None
}

/// Raw text -> continuation-style alpaca pairs (pure, deterministic).
pub fn synthesize_pairs_from_text(text: &str) -> Vec<AlpacaPair> {
    let norm = normalize_newlines(text);
    let paras = split_paragraphs(&norm);
    chunk_paragraphs(&paras)
        .into_iter()
        .filter_map(|chunk| split_final_third(&chunk))
        .map(|(input, output)| AlpacaPair {
            instruction: SYNTH_INSTRUCTION.to_string(),
            input,
            output,
        })
        .collect()
}

/// Is this component file a synthesizable raw text (.txt/.md) one? .csv and
/// non-pair .jsonl also classify as "raw text" but are NOT synthesizable
/// here (their pair synthesis runs offline in the glm_47 project).
fn is_txt_md(name: &str) -> bool {
    matches!(
        name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str(),
        "txt" | "md"
    )
}

/// Synthesize continuation-style pairs from the dataset's raw .txt/.md
/// components into `<root>/pairs_synthesized.jsonl` and register the file in
/// `<root>/dataset_info.json` (same merge semantics as finalize). Fully
/// deterministic — the same components always produce the same file.
pub fn synthesize_dataset(root: &Path, name: &str) -> Result<serde_json::Value, String> {
    let manifest = load_manifest(root)?;
    let has_raw = manifest.components.iter().any(|c| c.ctype == "raw text");
    if !has_raw {
        return Err("no raw text components to synthesize — drop .txt/.md files first".into());
    }
    let synthable: Vec<&ComponentRecord> = manifest
        .components
        .iter()
        .filter(|c| c.ctype == "raw text" && is_txt_md(&c.name))
        .collect();
    if synthable.is_empty() {
        return Err(
            "only .csv (or non-pair .jsonl) raw components — those need pair synthesis offline \
             (glm_47 project's synthesize_pairs.py); drop .txt/.md files for offline continuation synthesis"
                .into(),
        );
    }

    let mut out = String::new();
    let mut pairs = 0u64;
    for comp in synthable {
        let path = root.join("components").join(&comp.name);
        let raw = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let text = String::from_utf8_lossy(&raw);
        for p in synthesize_pairs_from_text(&text) {
            let j = serde_json::to_string(&p).map_err(|e| e.to_string())?;
            out.push_str(&j);
            out.push('\n');
            pairs += 1;
        }
    }
    let file = root.join(SYNTH_FILE);
    std::fs::write(&file, &out).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    // registering an empty pairs file would put a dead entry in the TRAIN
    // dropdown — only register when something trainable came out (finalize
    // likewise never registers a set it couldn't build)
    if pairs > 0 {
        register_dataset_info_file(root, name, SYNTH_FILE)?;
    }
    Ok(serde_json::json!({
        "status": "ok",
        "pairs": pairs,
        "file": format!("{name}/{SYNTH_FILE}"),
        "note": if pairs > 0 {
            "deterministic continuation-style synthesis — for instruction-style pairs use the glm_47 project's synthesize_pairs.py".to_string()
        } else {
            "0 pairs — raw text too short or fragmented for continuation chunks (need ≥240-char chunks) — for instruction-style pairs use the glm_47 project's synthesize_pairs.py".to_string()
        },
    }))
}

// ---------------- finalize ----------------

/// Build the trainable dataset from the manifest:
///   any pairs-type components -> merge into pairs_alpaca.jsonl + register in
///   dataset_info.json (foundry_datasets() then sees it);
///   only raw text             -> needs_synthesis=true + a note pointing at
///                                the synthesize_pairs.py pattern.
pub fn finalize_dataset(root: &Path, name: &str) -> Result<serde_json::Value, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let mut manifest = load_manifest(root)?;
    let has_pairs = manifest
        .components
        .iter()
        .any(|c| c.ctype == "pairs" || c.ctype == "messages-pairs");

    if !has_pairs {
        if manifest.components.is_empty() {
            return Err(format!(
                "dataset {name:?} has no components — ingest files first"
            ));
        }
        manifest.needs_synthesis = true;
        manifest.finalized = None;
        save_manifest(root, &manifest)?;
        return Ok(serde_json::json!({
            "status": "needs_synthesis",
            "components": manifest.components.len(),
            "needs_synthesis": true,
            "note": "raw components need pair synthesis — run scripts/synthesize_pairs.py pattern (not yet wired)"
        }));
    }

    let (written, skipped, used) = merge_pairs(root)?;
    register_dataset_info(root, name)?;
    manifest.needs_synthesis = false;
    manifest.finalized = Some(serde_json::json!({
        "pairs": written,
        "file": PAIRS_FILE,
        "at": crate::timestamp_utc_ms(),
    }));
    save_manifest(root, &manifest)?;
    Ok(serde_json::json!({
        "status": "ok",
        "pairs": written,
        "skipped": skipped,
        "components_used": used,
        "dataset": name,
        "file": PAIRS_FILE,
        "note": format!(
            "pairs merged {written} (skipped {skipped} malformed) from {used} component(s) — registered as {name}; now selectable in the TRAIN dropdown"
        )
    }))
}

/// Drop one component: remove its record + delete our copy under components/
/// (the ORIGINAL source file recorded in `file` is never touched).
/// SECURITY: `comp_name` is validated as a single path segment BEFORE any
/// join — it arrives straight from the IPC boundary and used to be joined
/// unchecked, so `../../foo` deleted an arbitrary file.
pub fn remove_component(root: &Path, comp_name: &str) -> Result<Vec<ComponentRecord>, String> {
    validate_component_name(comp_name)?;
    let mut manifest = load_manifest(root)?;
    let before = manifest.components.len();
    manifest.components.retain(|c| c.name != comp_name);
    if manifest.components.len() == before {
        return Err(format!("no component named {comp_name:?} in the manifest"));
    }
    let copy = root.join("components").join(comp_name);
    if copy.exists() {
        std::fs::remove_file(&copy)
            .map_err(|e| format!("cannot remove {}: {e}", copy.display()))?;
    }
    save_manifest(root, &manifest)?;
    Ok(manifest.components)
}

// ---------------- tauri commands ----------------

/// Native multi-select file dialog (tauri dialog plugin). Async command so
/// the blocking GTK dialog runs off the main thread (plugin requirement).
#[tauri::command]
pub async fn composer_browse(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = app
        .dialog()
        .file()
        .set_title("Tulpa Studio — add dataset components")
        .add_filter("text dataset components", &["txt", "md", "jsonl", "csv"])
        .blocking_pick_files();
    Ok(picked
        .unwrap_or_default()
        .iter()
        .filter_map(|f| f.as_path().map(|p| p.display().to_string()))
        .collect())
}

/// Copy the chosen files into datasets/<dest>/components/, analyze each and
/// update the manifest. Returns the full component list.
#[tauri::command]
pub fn composer_ingest(paths: Vec<String>, dest: String) -> Result<Vec<ComponentRecord>, String> {
    validate_name(&dest)?;
    ingest_into(&dataset_root(&dest)?, &paths)
}

/// Remove one component (record + copied file under components/).
#[tauri::command]
pub fn composer_remove(name: String, component: String) -> Result<Vec<ComponentRecord>, String> {
    validate_name(&name)?;
    remove_component(&dataset_root(&name)?, &component)
}

/// Merge pairs / mark needs_synthesis + register the dataset (see above).
#[tauri::command]
pub fn composer_finalize(name: String) -> Result<serde_json::Value, String> {
    validate_name(&name)?;
    finalize_dataset(&dataset_root(&name)?, &name)
}

/// Offline text→pairs synthesis: raw .txt/.md components become deterministic
/// continuation-style pairs (pairs_synthesized.jsonl) + dataset registration.
#[tauri::command]
pub fn composer_synthesize(name: String) -> Result<serde_json::Value, String> {
    validate_name(&name)?;
    synthesize_dataset(&dataset_root(&name)?, &name)
}

// ---------------- tests ----------------------------------------------------
//
// composer_selftest_end_to_end is the ONE sanctioned test dataset: it builds
// datasets/composer_selftest through the exact ingest/finalize internals the
// commands call, asserts manifest + pairs_alpaca.jsonl + dataset_info.json,
// verifies an existing dataset registration stayed byte-identical, then
// removes the whole test dir again. Integration-only: it needs an engine.

#[cfg(test)]
mod tests {
    use super::*;

    /// A source file for a test, in a directory of its own (removed on drop).
    /// The tests run in parallel and two of them used to share one file name —
    /// harmless on Linux, where an open file can be rewritten, refused on
    /// Windows. The file keeps the name it is given, so the stem and the
    /// extension stay what the tests assert on.
    struct TmpSource {
        dir: PathBuf,
        file: PathBuf,
    }

    impl TmpSource {
        fn new(name: &str, body: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("tulpa_composer_test_{}_{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join(name);
            std::fs::write(&file, body).unwrap();
            Self { dir, file }
        }
    }

    impl std::ops::Deref for TmpSource {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.file
        }
    }

    impl AsRef<Path> for TmpSource {
        fn as_ref(&self) -> &Path {
            &self.file
        }
    }

    impl Drop for TmpSource {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir); // test artifacts only
        }
    }

    fn tmp_source(name: &str, body: &str) -> TmpSource {
        TmpSource::new(name, body)
    }

    #[test]
    fn type_detection_matrix() {
        let pairs = tmp_source(
            "pairs.jsonl",
            "{\"instruction\":\"hi\",\"output\":\"hello\"}\n{\"instruction\":\"q\",\"output\":\"a\"}\n",
        );
        let msgs = tmp_source(
            "msgs.jsonl",
            "{\"messages\":[{\"role\":\"user\",\"content\":\"hi\"},{\"role\":\"assistant\",\"content\":\"yo\"}]}\n",
        );
        let raw = tmp_source("raw.txt", "just some prose\nover two lines\n");
        let md = tmp_source("doc.md", "# heading\n\nbody text\n");
        let csv = tmp_source("tab.csv", "a,b\n1,2\n");
        let odd = tmp_source("odd.jsonl", "{\"foo\": 1}\n");
        assert_eq!(detect_type(&pairs, &std::fs::read_to_string(&pairs).unwrap()), "pairs");
        assert_eq!(detect_type(&msgs, &std::fs::read_to_string(&msgs).unwrap()), "messages-pairs");
        assert_eq!(detect_type(&raw, &std::fs::read_to_string(&raw).unwrap()), "raw text");
        assert_eq!(detect_type(&md, &std::fs::read_to_string(&md).unwrap()), "raw text");
        assert_eq!(detect_type(&csv, &std::fs::read_to_string(&csv).unwrap()), "raw text");
        assert_eq!(detect_type(&odd, &std::fs::read_to_string(&odd).unwrap()), "raw text");
    }

    #[test]
    fn pair_normalization_accepts_response_key_and_optional_input() {
        let v: serde_json::Value = serde_json::from_str(
            "{\"instruction\":\"translate\",\"input\":\"bonjour\",\"response\":\"hello\"}",
        )
        .unwrap();
        assert_eq!(
            pair_from_pairs_line(&v).unwrap(),
            AlpacaPair { instruction: "translate".into(), input: "bonjour".into(), output: "hello".into() }
        );
        let bad: serde_json::Value =
            serde_json::from_str("{\"instruction\":\"no answer here\"}").unwrap();
        assert!(pair_from_pairs_line(&bad).is_none());
    }

    #[test]
    fn messages_convert_to_alpaca() {
        let v: serde_json::Value = serde_json::from_str(
            "{\"messages\":[{\"role\":\"system\",\"content\":\"sys\"},{\"role\":\"user\",\"content\":\"hi\"},{\"role\":\"user\",\"content\":\"again\"},{\"role\":\"assistant\",\"content\":\"yo\"}]}",
        )
        .unwrap();
        assert_eq!(
            pair_from_messages_line(&v).unwrap(),
            AlpacaPair { instruction: "hi\nagain".into(), input: String::new(), output: "yo".into() }
        );
        // assistant-only chat is not a pair
        let v2: serde_json::Value = serde_json::from_str(
            "{\"messages\":[{\"role\":\"assistant\",\"content\":\"hello?\"}]}",
        )
        .unwrap();
        assert!(pair_from_messages_line(&v2).is_none());
    }

    #[test]
    fn dataset_info_registration_appends_not_overwrites() {
        let dir = std::env::temp_dir().join("tulpa_composer_dinfo_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let info = dir.join("dataset_info.json");
        std::fs::write(&info, "{\"existing_ds\": {\"file_name\": \"other.jsonl\"}}").unwrap();
        register_dataset_info(&dir, "new_ds").unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&info).unwrap())
            .unwrap();
        assert_eq!(v["existing_ds"]["file_name"], "other.jsonl"); // untouched
        assert_eq!(v["new_ds"]["file_name"], "pairs_alpaca.jsonl"); // appended
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn name_validation_rejects_traversal() {
        assert!(validate_name("composer_selftest").is_ok());
        assert!(validate_name("ds-2026.09").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("../escape").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name(".hidden").is_err());
    }

    /// END-TO-END SELFTEST — the one sanctioned junk-free verification run.
    /// Creates datasets/composer_selftest through the real code paths, then
    /// removes it entirely and proves the real registrations were untouched.
    // Integration: writes through the REAL engine workspace, so it needs one
    // on disk (`TULPA_WEIGHTS_HOME`). `cargo test -- --ignored` runs it.
    #[test]
    #[ignore = "needs a local Tulpa engine workspace (set TULPA_WEIGHTS_HOME)"]
    fn composer_selftest_end_to_end() {
        let weights = crate::paths::weights_home();
        let root = weights.join("datasets").join("composer_selftest");

        // --- backup a REAL sibling registration (byte-compare at the end) ---
        let real_info = std::fs::read_dir(weights.join("datasets"))
            .expect("engine datasets/ readable — set TULPA_WEIGHTS_HOME")
            .flatten()
            .map(|e| e.path().join("dataset_info.json"))
            .find(|p| p.is_file())
            .expect("an existing dataset registration to protect");
        let real_before = std::fs::read(&real_info).expect("real dataset_info.json readable");

        // --- clean slate for the test dir (leftover from a failed run only) ---
        if root.exists() {
            let _ = std::fs::remove_dir_all(&root);
        }

        // --- sources: one pairs jsonl, one messages jsonl, one raw txt ---
        let pairs_src = tmp_source(
            "selftest_pairs.jsonl",
            "{\"instruction\":\"who\",\"output\":\"me\"}\n\
             {\"instruction\":\"what\",\"input\":\"ctx\",\"response\":\"this\"}\n\
             {\"broken\": true}\n",
        );
        let msgs_src = tmp_source(
            "selftest_msgs.jsonl",
            "{\"messages\":[{\"role\":\"user\",\"content\":\"hi\"},{\"role\":\"assistant\",\"content\":\"hello\"}]}\n\
             {\"messages\":[{\"role\":\"user\",\"content\":\"q\"}]}\n",
        );
        let raw_src = tmp_source("selftest_raw.txt", "some prose that is raw text\nline two\n");

        // --- INGEST ---
        let comps = ingest_into(
            &root,
            &[
                pairs_src.display().to_string(),
                msgs_src.display().to_string(),
                raw_src.display().to_string(),
            ],
        )
        .expect("ingest");
        assert_eq!(comps.len(), 3, "three components ingested");
        let by = |n: &str| comps.iter().find(|c| c.name.contains(n)).unwrap();
        assert_eq!(by("selftest_pairs").ctype, "pairs");
        assert_eq!(by("selftest_msgs").ctype, "messages-pairs");
        assert_eq!(by("selftest_raw").ctype, "raw text");
        assert_eq!(by("selftest_raw").lines, 2);
        assert!(by("selftest_pairs").est_tokens > 0);
        // manifest on disk with all three + created stamp
        let m = load_manifest(&root).unwrap();
        assert_eq!(m.components.len(), 3);
        assert_eq!(m.name, "composer_selftest");
        assert!(!m.created.is_empty());

        // --- FINALIZE ---
        let r = finalize_dataset(&root, "composer_selftest").expect("finalize");
        assert_eq!(r["status"], "ok", "finalize reports ok: {r}");
        // 2 valid pairs lines + 1 valid messages line = 3 written; 2 skipped
        assert_eq!(r["pairs"], 3, "pairs merged count: {r}");
        assert_eq!(r["skipped"], 2, "malformed/user-only lines skipped: {r}");
        let pairs_path = root.join(PAIRS_FILE);
        let merged = std::fs::read_to_string(&pairs_path).expect("pairs_alpaca.jsonl written");
        let lines: Vec<&str> = merged.lines().collect();
        assert_eq!(lines.len(), 3);
        for l in &lines {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            assert!(v.get("instruction").is_some() && v.get("output").is_some());
        }
        // registration present in the engine's expected shape
        let info: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("dataset_info.json")).unwrap())
                .unwrap();
        assert_eq!(info["composer_selftest"]["file_name"], "pairs_alpaca.jsonl");
        // manifest finalized flag set, needs_synthesis cleared
        let m2 = load_manifest(&root).unwrap();
        assert!(!m2.needs_synthesis);
        assert_eq!(m2.finalized.unwrap()["pairs"], 3);

        // --- foundry scan (the TRAIN dropdown source) sees it ---
        let choice = crate::foundry::foundry_datasets()
            .expect("scan")
            .into_iter()
            .find(|d| d.dataset == "composer_selftest")
            .expect("foundry_datasets finds composer_selftest/pairs_alpaca.jsonl");
        assert_eq!(choice.file, "pairs_alpaca.jsonl");
        assert_eq!(choice.pairs, 3);

        // --- REAL registration untouched (byte-identical proof) ---
        let real_after = std::fs::read(&real_info).expect("real dataset_info.json readable");
        assert_eq!(
            real_before, real_after,
            "an existing dataset registration must be byte-identical after the selftest ({})",
            real_info.display()
        );

        // --- REMOVE the test dataset (explicitly sanctioned) ---
        std::fs::remove_dir_all(&root).expect("remove composer_selftest test dir");
        assert!(!root.exists(), "test dataset dir gone");
        // and the scan no longer lists it
        let still = crate::foundry::foundry_datasets()
            .unwrap()
            .into_iter()
            .any(|d| d.dataset == "composer_selftest");
        assert!(!still, "composer_selftest no longer registered after cleanup");
    }

    #[test]
    fn finalize_raw_only_marks_needs_synthesis() {
        let root = std::env::temp_dir().join("tulpa_composer_rawonly_test");
        let _ = std::fs::remove_dir_all(&root);
        let raw = tmp_source("prose.txt", "only prose here\nnothing structured\n");
        ingest_into(&root, &[raw.display().to_string()]).unwrap();
        let r = finalize_dataset(&root, "rawonly").unwrap();
        assert_eq!(r["status"], "needs_synthesis");
        assert_eq!(r["needs_synthesis"], true);
        assert!(r["note"].as_str().unwrap().contains("synthesize_pairs.py"));
        assert!(!root.join(PAIRS_FILE).exists(), "no pairs file for raw-only set");
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---------------- synthesis (offline, deterministic) ----------------

    /// Deterministic 3-paragraph prose fixture (~440 chars/para, sentence
    /// boundaries throughout) — the chunker's gold input.
    fn synth_prose() -> String {
        let para = |n: usize| {
            format!(
                "Paragraph {n} opens with a long measured sentence that sets the rhythm of the whole \
                 passage and carries the reader forward without pause or hesitation. A second \
                 sentence follows in the same voice, matching the cadence, the vocabulary, and the \
                 quiet authority of the first, so the paragraph reads as one continuous breath. The \
                 third sentence closes the thought, and the gulls wheel once more over the harbour \
                 wall before the fog rolls back in."
            )
        };
        format!("{}\n\n{}\n\n{}", para(1), para(2), para(3))
    }

    #[test]
    fn synth_chunker_produces_valid_deterministic_pairs() {
        let text = synth_prose();
        let pairs = synthesize_pairs_from_text(&text);
        assert!(!pairs.is_empty(), "3-paragraph prose must yield pairs");
        for p in &pairs {
            assert_eq!(p.instruction, SYNTH_INSTRUCTION);
            assert!(!p.input.is_empty() && !p.output.is_empty());
            assert!(p.input.chars().count() >= 40, "input part must be ≥40 chars");
            assert!(p.output.chars().count() >= 40, "output part must be ≥40 chars");
            // parts are contiguous slices of the source text (no fabrication)
            assert!(text.contains(&p.input) && text.contains(&p.output));
        }
        // deterministic: same input → byte-identical pairs
        assert_eq!(pairs, synthesize_pairs_from_text(&text));
        // \r stripping: CRLF files produce the same pairs
        assert_eq!(pairs, synthesize_pairs_from_text(&text.replace('\n', "\r\n")));
        // 3+ newline runs collapse to one blank line → same paragraphs → same pairs
        assert_eq!(pairs, synthesize_pairs_from_text(&text.replace("\n\n", "\n\n\n\n")));
    }

    #[test]
    fn synth_short_and_garbage_inputs_yield_zero_pairs() {
        assert!(synthesize_pairs_from_text("").is_empty());
        assert!(synthesize_pairs_from_text("tiny\nfragment").is_empty());
        assert!(synthesize_pairs_from_text("!!!\n???\n%%%\n").is_empty());
        // 600 chars with no sentence-ish boundary anywhere → nothing to split at
        assert!(synthesize_pairs_from_text(&"x".repeat(600)).is_empty());
        // chunks under 240 chars are dropped even when boundaries exist
        assert!(synthesize_pairs_from_text(&"a. ".repeat(50)).is_empty());
    }

    #[test]
    fn synth_skips_chunks_whose_final_part_would_be_under_40_chars() {
        // 246-char chunk whose only boundary leaves 35 chars after it → skip
        let short_tail = format!("{}{}", "A".repeat(210) + ".", "B".repeat(35));
        assert_eq!(short_tail.chars().count(), 246);
        assert!(synthesize_pairs_from_text(&short_tail).is_empty());
        // 45 chars after the boundary → exactly one valid pair
        let ok_tail = format!("{}{}", "A".repeat(210) + ".", "B".repeat(45));
        let pairs = synthesize_pairs_from_text(&ok_tail);
        assert_eq!(pairs.len(), 1);
        assert!(pairs[0].output.starts_with("BBBB"), "output is the tail after the boundary");
    }

    // ---------------- component-name traversal (security) ----------------

    #[test]
    fn component_name_validation_rejects_traversal() {
        assert!(validate_component_name("notes.txt").is_ok());
        assert!(validate_component_name("my notes - draft_2.md").is_ok());
        assert!(validate_component_name("a..b.jsonl").is_ok()); // ".." INSIDE is harmless once separators are banned
        assert!(validate_component_name(&"n".repeat(128)).is_ok());
        assert!(validate_component_name("").is_err());
        assert!(validate_component_name("../evil").is_err());
        assert!(validate_component_name("..\\evil").is_err());
        assert!(validate_component_name("a/b").is_err());
        assert!(validate_component_name("a\\b").is_err());
        assert!(validate_component_name("..").is_err());
        assert!(validate_component_name(".").is_err());
        assert!(validate_component_name("bad\u{07}name").is_err()); // control char
        assert!(validate_component_name(&"n".repeat(129)).is_err());
    }

    #[test]
    fn remove_component_rejects_bad_name_before_any_join() {
        // no manifest, no dir — the validation must fire before load_manifest
        // or any components/ join ever happens
        let root = std::env::temp_dir().join("tulpa_composer_rm_trav_test");
        let err = remove_component(&root, "../evil").unwrap_err();
        assert!(err.contains("invalid component name"), "got: {err}");
    }

    // ---------------- synthesis end-to-end (temp fixture only) ------------

    #[test]
    fn synthesize_end_to_end_temp_dataset() {
        let root = std::env::temp_dir().join("tulpa_composer_synth_e2e_test");
        let _ = std::fs::remove_dir_all(&root);
        let raw = tmp_source("prose.txt", &synth_prose());
        ingest_into(&root, &[raw.display().to_string()]).unwrap();

        let r = synthesize_dataset(&root, "synth_e2e").expect("synthesize");
        assert_eq!(r["status"], "ok");
        assert!(r["pairs"].as_u64().unwrap() >= 1, "pairs reported: {r}");
        assert_eq!(r["file"], "synth_e2e/pairs_synthesized.jsonl");

        // file on disk: one JSON object per line, alpaca-shaped, parts ≥40
        let body = std::fs::read_to_string(root.join(SYNTH_FILE)).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len() as u64, r["pairs"].as_u64().unwrap());
        for l in &lines {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            assert_eq!(v["instruction"], SYNTH_INSTRUCTION);
            assert!(v["input"].as_str().unwrap().chars().count() >= 40);
            assert!(v["output"].as_str().unwrap().chars().count() >= 40);
        }

        // registered for the TRAIN dropdown, same shape finalize registers
        let info: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("dataset_info.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(info["synth_e2e"]["file_name"], "pairs_synthesized.jsonl");

        // finalize's pairs file is NOT touched by synthesis
        assert!(!root.join(PAIRS_FILE).exists());

        // deterministic on disk: re-synthesizing rewrites identical bytes
        synthesize_dataset(&root, "synth_e2e").unwrap();
        assert_eq!(body, std::fs::read_to_string(root.join(SYNTH_FILE)).unwrap());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn synthesize_csv_only_and_no_raw_components_error() {
        // csv-only: raw text exists, but csv is not synthesizable here
        let root = std::env::temp_dir().join("tulpa_composer_synth_csv_test");
        let _ = std::fs::remove_dir_all(&root);
        let csv = tmp_source("tab.csv", "a,b\n1,2\n");
        ingest_into(&root, &[csv.display().to_string()]).unwrap();
        let err = synthesize_dataset(&root, "csvonly").unwrap_err();
        assert!(err.contains("csv"), "csv explainer expected: {err}");
        assert!(!root.join(SYNTH_FILE).exists(), "nothing written on error");
        let _ = std::fs::remove_dir_all(&root);

        // pairs-type only: no raw components at all
        let root2 = std::env::temp_dir().join("tulpa_composer_synth_noraw_test");
        let _ = std::fs::remove_dir_all(&root2);
        let pairs = tmp_source("p.jsonl", "{\"instruction\":\"hi\",\"output\":\"hello\"}\n");
        ingest_into(&root2, &[pairs.display().to_string()]).unwrap();
        let err2 = synthesize_dataset(&root2, "noraw").unwrap_err();
        assert_eq!(
            err2,
            "no raw text components to synthesize — drop .txt/.md files first"
        );
        assert!(!root2.join(SYNTH_FILE).exists(), "nothing written on error");
        let _ = std::fs::remove_dir_all(&root2);
    }
}
