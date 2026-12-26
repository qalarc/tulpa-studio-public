// Tulpa Studio — v0.3.4 ▚ SHELF GET MORE + BLEND LAB command layer.
//
// Surfaces BOTH live HuggingFace browsing AND the curated local library that
// scripts/download_hf_library.sh (glm_47 workspace) is already landing in
// models/hf_library/<short>/.
//
//   hf_local_library()          scan models/hf_library/*/ — per dir: kind
//                               (peft adapter / gguf / meta), desc (README
//                               first line), size, file list, status
//                               (downloaded / partial / downloading — the
//                               cheap heuristic: files exist AND newest file
//                               mtime < 2 min = still landing), and the
//                               ACTION the UI should offer:
//                                 peft  + downloaded → "convert"  [ CONVERT & INSTALL ]
//                                 gguf  + downloaded, >5 GB → "tag-merge" [ CREATE TAG ] (full model)
//                                 gguf  + downloaded, small  → "install-gguf" [ INSTALL ]
//   hf_search(query)            GET https://huggingface.co/api/models?search=
//                               <q + glm unless q already says glm>&limit=30,
//                               sorted by downloads desc, each row carrying
//                               the COMPAT heuristic (✓ this base /
//                               glm-family untested / ✗ wrong arch) + the
//                               canonical short name when the repo is part of
//                               the curated manifest.
//   hf_download(repo, short)    spawn `hf download <repo> --local-dir <dest>`
//                               detached (the exact downloader pattern; logs
//                               ride logs/hf_library.log) — progress then
//                               shows up in the LOCAL LIBRARY view.
//   hf_install_adapter(short)   peft → usable tag, as a detached job:
//                               1. validate adapter_config.json (target_modules + r)
//                               2. convert via the PROVEN pipeline path:
//                                  PYTHONNOUSERSITE=1 venv/bin/python
//                                  tools/llama.cpp/convert_lora_to_gguf.py
//                                  <dir> --outtype f16 --outfile adapters/<short>.gguf
//                               3. Modelfile FROM glm-4.7-flash:32k + ADAPTER →
//                                  ollama create glm-4.7-flash:<tag>
//                                  (tag = short minus lora-/merge-/-gguf noise)
//                               any step fails → status file says why; no partial tag.
//   hf_install_gguf(short)      LoRA-in-GGUF: NO
//                               conversion — find the .gguf, Modelfile, create.
//   hf_tag_from_merge(short)    full-merge GGUF (>5 GB): ollama create FROM
//                               the file directly — a SEPARATE full model,
//                               not an adapter on our base.
//   hf_job_status(job)          poll a detached job: running / ok:<tag> /
//                               failed:<reason> + log tail (UI polls ~2.5 s).
//   blend_create(tags, weights, name)  ▚ BLEND LAB:
//                               Path A — Modelfile with MULTIPLE ADAPTER
//                               lines → ollama create glm-4.7-flash:blend-<name>
//                               (synchronous; if accepted, weights are NOT
//                               applied — recorded honestly as "stacked at
//                               equal strength").
//                               Path B — if this ollama rejects multiple
//                               ADAPTER lines: detached peft weighted merge
//                               via tools/tulpa_blend_merge.py (workspace
//                               venv; loads the base — needs RAM) → convert →
//                               single-ADAPTER create. Weights ARE applied.
//   open_url(url)               xdg-open a https://huggingface.co/… page
//                               (OPEN HF PAGE buttons).
//
// SAFETY (AGENTS.md): nothing here ever signals a process. Detached jobs are
// plain `setsid nohup bash <script> &` and write their own status files; the
// only kills in this codebase remain the human-owned trainer-stop paths.

use serde::{Deserialize, Serialize};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const LIB_DIR: &str = "models/hf_library";
const ADAPTERS_DIR: &str = "adapters";
pub(crate) const JOBS_DIR: &str = "logs/tulpa_jobs";
const VENV_PYTHON: &str = "venv/bin/python";
const CONVERT_LORA: &str = "tools/llama.cpp/convert_lora_to_gguf.py";
const BLEND_MERGE: &str = "tools/tulpa_blend_merge.py";
const BASE_MODEL_DIR: &str = "models/glm-4.7-flash"; // local HF-format base (foundry yaml path)
const BASE_MODEL_DIR_ABL: &str = "models/glm-4.7-flash-abl"; // the same, abliterated
const OLLAMA_BASE_TAG: &str = "glm-4.7-flash:32k";
const OLLAMA_BASE_TAG_ABL: &str = "glm-4.7-flash-abl:32k";
const OLLAMA_PREFIX: &str = "glm-4.7-flash:";
const OLLAMA_PREFIX_ABL: &str = "glm-4.7-flash-abl:";

/// The Tulpa engine workspace every path below is relative to — resolved at
/// runtime (`TULPA_WEIGHTS_HOME`), never a baked-in machine path.
pub(crate) fn hf_base() -> PathBuf {
    crate::paths::weights_home()
}

/// The `hf` executable the library shells out to (`HF_CLI` → PATH → ~/.local/bin).
pub(crate) fn hf_bin() -> PathBuf {
    crate::paths::hf_bin()
}

/// a full-merge GGUF bigger than this is a whole model, not a LoRA
const MERGE_GGUF_BYTES: u64 = 5_000_000_000;
/// newest file younger than this = the downloader is still writing
const DOWNLOADING_WINDOW: Duration = Duration::from_secs(120);
/// detached job considered abandoned if "running" but untouched this long
const JOB_STALE_AFTER: Duration = Duration::from_secs(60 * 60);

pub(crate) fn hf_path(rel: &str) -> PathBuf {
    hf_base().join(rel)
}

// ---------------------------------------------------------------------------
// curated manifest — repo -> canonical short (mirrors
// scripts/hf_library_manifest.py, which the background downloader consumes)
// ---------------------------------------------------------------------------

const MANIFEST: &[(&str, &str)] = &[
    ("Qalarc/tulpa-stolas-GLM-4.7-Flash-abl", "lora-stolas"),
    ("Qalarc/tulpa-diogenes-GLM-4.7-Flash-abl", "lora-diogenes"),
    ("taozi555/rp-glm-4.7-flash-lora", "lora-rp"),
    ("claudieshannon/GLM-4.7-Flash-Claudie-LoRA", "lora-claudie"),
    ("claudieshannon/GLM-4.7-Flash-Claudie-LoRA-v2-epoch3", "lora-claudie-v2"),
    ("claudieshannon/GLM-4.7-Flash-Claudie-LoRA-GGUF", "lora-claudie-gguf"),
    ("win10/GSPO-akane-GLM4.7-FLASH-LORA", "lora-akane"),
    ("AnnaGolubeva/glm-4.7-flash-lora-sft", "lora-sft-generic"),
    ("mradermacher/Huihui-GLM-4.7-Flash-abliterated-i1-GGUF", "merge-abliterated"),
    ("DavidAU/GLM-4.7-Flash-Uncensored-Heretic-NEO-CODE-Imatrix-MAX-GGUF", "merge-heretic-neo-code"),
    ("HauhauCS/GLM-4.7-Flash-Uncensored-HauhauCS-Aggressive", "merge-hauhau-aggressive"),
    ("HauhauCS/GLM-4.7-Flash-Uncensored-HauhauCS-Balanced", "merge-hauhau-balanced"),
    ("TeichAI/GLM-4.7-Flash-Claude-Opus-4.5-High-Reasoning-Distill-GGUF", "merge-opus-distill"),
    ("CreitinGameplays/GLM-4.7-Flash-Fable-5-Distill", "merge-fable-distill"),
    ("wwlwwl/GLM-4.7-Flash-Absolute-Heresy-zh-RP-gguf", "merge-heresy-zh-rp"),
    ("Olafangensan/GLM-4.7-Flash-heretic", "merge-heretic-ref"),
    ("TanyaaDL/GLM-4.7-heretic-GGUF", "merge-heretic-gguf"),
    ("Akicou/GLM-4.7-Flash-REAP-19", "merge-reap19"),
    ("noctrex/GLM-4.7-Flash-MXFP4_MOE-GGUF", "merge-mxfp4"),
    ("unsloth/GLM-4.7-Flash-GGUF", "base-unsloth-gguf"),
    ("cyankiwi/GLM-4.7-Flash-AWQ-4bit", "base-awq4"),
    ("Andycurrent/Gemma-3-1B-it-GLM-4.7-Flash-Heretic-Uncensored-Thinking_GGUF", "ref-gemma1b-heretic"),
    ("Mungert/GLM-4.7-Flash-GGUF", "ref-mungert"),
];

fn manifest_short(repo: &str) -> Option<&'static str> {
    MANIFEST.iter().find(|(r, _)| *r == repo).map(|(_, s)| *s)
}

// ---------------------------------------------------------------------------
// small string helpers (all unit-tested)
// ---------------------------------------------------------------------------

/// Validate a HF repo id: org/name, [A-Za-z0-9._-] segments + single slash.
/// Anything that could smuggle a shell metacharacter is rejected BEFORE it
/// ever reaches a command line.
fn valid_repo(repo: &str) -> bool {
    !repo.is_empty()
        && repo.len() <= 200
        && repo.matches('/').count() == 1
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
}

/// Validate a local short name / blend name: lowercase slug, no surprises.
fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.chars().next().map_or(false, |c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Derive a library short name from an unknown repo id (canonical shorts for
/// manifest repos come from the manifest instead).
fn short_from_repo(repo: &str) -> String {
    let last = repo.rsplit('/').next().unwrap_or(repo).to_lowercase();
    let mut s = String::new();
    let mut dash = false;
    for c in last.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            s.push(c);
            dash = false;
        } else if !dash && !s.is_empty() {
            s.push('-');
            dash = true;
        }
    }
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "hf-adapter".into() } else { s.chars().take(40).collect() }
}

/// Friendly ollama tag for a library short: strips the lora-/merge- prefix
/// noise and a -gguf suffix ("lora-claudie-gguf" → "claudie",
/// "merge-abliterated" → "abliterated", "lora-sft-generic" → "sft-generic"),
/// and the base's own words, which the tag's prefix already names.
/// Never returns "" and never collides with the base tags 32k/latest.
pub fn tag_name_for_short(short: &str) -> String {
    let mut s = short.to_lowercase();
    for p in ["lora-", "merge-", "base-", "ref-"] {
        if let Some(rest) = s.strip_prefix(p) {
            s = rest.to_string();
            break;
        }
    }
    if let Some(rest) = s.strip_suffix("-gguf") {
        s = rest.to_string();
    }
    let mut clean = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            clean.push(c);
            dash = false;
        } else if !dash && !clean.is_empty() {
            clean.push('-');
            dash = true;
        }
    }
    // the base is the tag's PREFIX — a short derived from an unknown repo
    // ("tulpa-stolas-glm-4-7-flash-abl") need not repeat it
    let named = strip_base_words(&clean);
    let clean = named.trim_matches('-').to_string();
    if clean.is_empty() || clean == "32k" || clean == "latest" {
        short.to_string()
    } else {
        clean
    }
}

/// Drop `glm-4-7-flash` / `glm-47-flash` / `glm4-7-flash` wherever it runs in
/// a dash-separated name. A name that is ONLY that is returned unchanged.
fn strip_base_words(s: &str) -> String {
    const RUNS: [&[&str]; 3] = [&["glm", "4", "7", "flash"], &["glm", "47", "flash"], &["glm4", "7", "flash"]];
    let words: Vec<&str> = s.split('-').collect();
    let mut keep = vec![true; words.len()];
    for run in RUNS {
        if words.len() > run.len() {
            for i in 0..=(words.len() - run.len()) {
                if words[i..i + run.len()] == *run {
                    for k in &mut keep[i..i + run.len()] {
                        *k = false;
                    }
                }
            }
        }
    }
    let out: Vec<&str> = words.iter().zip(&keep).filter(|(_, k)| **k).map(|(w, _)| *w).collect();
    if out.is_empty() {
        s.to_string()
    } else {
        out.join("-")
    }
}

/// Which GLM-4.7-Flash base an adapter was trained on. Stacked on the other
/// one it runs neither as trained nor as tested — so every install and blend
/// reads the base from the adapter itself instead of assuming one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainedBase {
    Stock,
    Abl,
}

impl TrainedBase {
    /// The house base tag an install writes after `FROM`.
    pub fn base_tag(self) -> &'static str {
        match self {
            Self::Stock => OLLAMA_BASE_TAG,
            Self::Abl => OLLAMA_BASE_TAG_ABL,
        }
    }

    /// The prefix of the adapter tags created on this base.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Stock => OLLAMA_PREFIX,
            Self::Abl => OLLAMA_PREFIX_ABL,
        }
    }

    /// The catalog id of the base, for the "install this first" message.
    fn catalog_id(self) -> &'static str {
        match self {
            Self::Stock => "glm-4.7-flash",
            Self::Abl => "glm-4.7-flash-abliterated",
        }
    }

    /// The local HF-format base a weighted merge (Path B) loads.
    fn training_dir(self) -> &'static str {
        match self {
            Self::Stock => BASE_MODEL_DIR,
            Self::Abl => BASE_MODEL_DIR_ABL,
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Stock => "the stock base",
            Self::Abl => "the abliterated base",
        }
    }
}

/// Read a model name the way the tag scheme writes one: a word beginning
/// `abl` — but not `able…` or `ablation…` — (`-abl`, `abliterated`) is the
/// abliterated base; anything else is the stock base.
pub fn trained_base_of(model: &str) -> TrainedBase {
    let abl = model
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w.starts_with("abl") && !w.starts_with("able") && !w.starts_with("abla"));
    if abl {
        TrainedBase::Abl
    } else {
        TrainedBase::Stock
    }
}

/// The base an adapter in the library was trained on, from the first of
/// these that says: adapter_config.json (`base_model_name_or_path`), the
/// repo's own Modelfile (`FROM …`), the README's `base_model:` line, the
/// curated manifest's repo id, the library short. Silence means the stock
/// base — the one every adapter was assumed to use before.
pub fn trained_base(dir: &Path, short: &str) -> TrainedBase {
    if let Some(v) = std::fs::read_to_string(dir.join("adapter_config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    {
        if let Some(b) = v.get("base_model_name_or_path").and_then(|b| b.as_str()) {
            return trained_base_of(b);
        }
    }
    for name in ["Modelfile", "modelfile"] {
        if let Some(b) = std::fs::read_to_string(dir.join(name))
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.trim().strip_prefix("FROM "))
                    .map(str::to_string)
            })
        {
            return trained_base_of(&b);
        }
    }
    if let Some(b) = std::fs::read_to_string(dir.join("README.md"))
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.trim().strip_prefix("base_model:"))
                .map(|s| s.trim().to_string())
        })
    {
        return trained_base_of(&b);
    }
    let repo = MANIFEST.iter().find(|(_, s)| *s == short).map(|(r, _)| *r).unwrap_or(short);
    trained_base_of(repo)
}

/// A house adapter tag: which base it sits on, and the name after the
/// prefix. (`glm-4.7-flash-abl:` does not start with `glm-4.7-flash:` — the
/// dash is not a colon — so the order cannot confuse the two.)
fn split_adapter_tag(tag: &str) -> Option<(TrainedBase, &str)> {
    if let Some(rest) = tag.strip_prefix(OLLAMA_PREFIX_ABL) {
        return Some((TrainedBase::Abl, rest));
    }
    tag.strip_prefix(OLLAMA_PREFIX).map(|rest| (TrainedBase::Stock, rest))
}

/// What to say when a base is in Ollama neither as its house tag nor under
/// any of the catalog's names. Ollama not running and base not installed
/// read differently, and only one of them is fixed by installing a model.
fn base_check_failure(base: TrainedBase, stderr: &str) -> String {
    if ollama_unreachable(stderr) {
        return format!(
            "Ollama is not running — start it, then install again (ollama show {} said: {})",
            base.base_tag(),
            stderr.trim()
        );
    }
    format!(
        "{} is not in Ollama, and this adapter was trained on {}. Install that base first — MODELS → its card → INSTALL, then install the adapter again and the app makes this tag itself — or from a terminal: python3 scripts/get_models.py install {} --ollama (README → Getting models)",
        base.base_tag(),
        base.noun(),
        base.catalog_id()
    )
}

fn ollama_unreachable(stderr: &str) -> bool {
    let low = stderr.to_lowercase();
    low.contains("connect") || low.contains("running") || low.contains("refused")
}

/// Is a tag in Ollama? Three answers, because "not installed" and "Ollama
/// is not running" call for different things.
#[derive(Debug, Clone, PartialEq)]
enum TagState {
    Present,
    Missing,
    Unreachable(String),
}

fn ollama_tag_state(tag: &str) -> TagState {
    match Command::new("ollama")
        .args(["show", tag])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
    {
        Ok(o) if o.status.success() => TagState::Present,
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).into_owned();
            if ollama_unreachable(&err) {
                TagState::Unreachable(format!(
                    "Ollama is not running — start it, then try again (ollama show {tag} said: {})",
                    err.trim()
                ))
            } else {
                TagState::Missing
            }
        }
        Err(e) => TagState::Unreachable(format!(
            "the ollama command was not found ({e}) — install Ollama, or put it on PATH"
        )),
    }
}

// ---------------------------------------------------------------------------
// the shipped catalog — the house base tags, made by the app
// ---------------------------------------------------------------------------
//
// `models/catalog.json` is what `scripts/get_models.py` reads. It is embedded
// here so the app can build a house base tag itself out of a base that is
// already in Ollama under one of the catalog's names (MODELS → INSTALL lands
// them that way) — no Python, no engine workspace, on every platform.

const CATALOG_JSON: &str = include_str!("../../models/catalog.json");

#[derive(Deserialize)]
struct CatalogVariant {
    #[serde(default)]
    default: Option<bool>,
    ollama_tag: Option<String>,
    modelfile_from: Option<String>,
    #[serde(default)]
    modelfile_lines: Vec<String>,
}

#[derive(Deserialize)]
struct CatalogModel {
    id: String,
    #[serde(default)]
    variants: Vec<CatalogVariant>,
}

#[derive(Deserialize)]
struct Catalog {
    #[serde(default)]
    models: Vec<CatalogModel>,
}

/// The catalog's variants of `base` that can become its house tag — those
/// with a Modelfile — default first.
fn base_sources(base: TrainedBase) -> Vec<CatalogVariant> {
    let Ok(cat) = serde_json::from_str::<Catalog>(CATALOG_JSON) else {
        return vec![];
    };
    let house = base.base_tag();
    let mut sources: Vec<CatalogVariant> = cat
        .models
        .into_iter()
        .find(|m| m.id == base.catalog_id())
        .map(|m| m.variants)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| {
            v.ollama_tag.as_deref() == Some(house)
                && v.modelfile_from.is_some()
                && !v.modelfile_lines.is_empty()
        })
        .collect();
    sources.sort_by_key(|v| !v.default.unwrap_or(false));
    sources
}

/// The Modelfile that turns a pulled variant into the house tag — the lines
/// `get_models.py` writes: `FROM <variant>`, then the catalog's lines.
fn catalog_modelfile(v: &CatalogVariant) -> String {
    let mut m = format!("FROM {}\n", v.modelfile_from.as_deref().unwrap_or_default());
    m.push_str(&v.modelfile_lines.join("\n"));
    m.push('\n');
    m
}

/// How the house base an install needs came to be in Ollama.
#[derive(Debug, Clone, PartialEq)]
enum BaseReady {
    /// Already there.
    Present,
    /// Made by the app from a variant of that base already pulled under its
    /// own name — the form MODELS → INSTALL lands it in.
    CreatedFrom(String),
}

impl BaseReady {
    fn note(&self) -> String {
        match self {
            BaseReady::Present => String::new(),
            BaseReady::CreatedFrom(from) => format!(" (the app made the base tag from {from})"),
        }
    }
}

/// Make sure the house base an install stacks on is in Ollama. Present: done.
/// A variant of that base already pulled: the house tag is created from it,
/// sharing the weights. Neither: refused, with both ways to get it named.
fn ensure_base_tag(base: TrainedBase) -> Result<BaseReady, String> {
    let house = base.base_tag();
    match ollama_tag_state(house) {
        TagState::Present => return Ok(BaseReady::Present),
        TagState::Unreachable(why) => return Err(why),
        TagState::Missing => {}
    }
    for v in base_sources(base) {
        let from = v.modelfile_from.clone().unwrap_or_default();
        match ollama_tag_state(&from) {
            TagState::Present => {
                let mf = hf_path(&format!("Modelfile.tulpa_base_{}", house.replace(':', "-")));
                std::fs::write(&mf, catalog_modelfile(&v))
                    .map_err(|e| format!("cannot write {}: {e}", mf.display()))?;
                let mut cmd = Command::new("ollama");
                cmd.args(["create", house, "-f"]).arg(&mf).current_dir(hf_base());
                let out = run_with_deadline(cmd, 180)?;
                if !out.status.success() {
                    return Err(format!(
                        "could not make {house} from {from}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                return Ok(BaseReady::CreatedFrom(from));
            }
            TagState::Unreachable(why) => return Err(why),
            TagState::Missing => {}
        }
    }
    Err(base_check_failure(base, ""))
}

/// The COMPAT heuristic for HF search rows (spec-exact):
///   name contains glm-4.7 / glm4.7        → ("ok",   "✓ this base")
///   other glm                             → ("maybe","glm-family (untested)")
///   llama / mistral / gemma / qwen        → ("no",   "✗ wrong arch")
///   anything else                         → ("no",   "✗ unverified arch")
pub fn compat_for(name: &str) -> (&'static str, &'static str) {
    let n = name.to_lowercase();
    if n.contains("glm-4.7") || n.contains("glm4.7") || n.contains("glm-4.7-flash") {
        ("ok", "✓ this base")
    } else if n.contains("glm") {
        ("maybe", "glm-family (untested)")
    } else if ["llama", "mistral", "gemma", "qwen"].iter().any(|f| n.contains(f)) {
        ("no", "✗ wrong arch")
    } else {
        ("no", "✗ unverified arch")
    }
}

/// Build the HF search URL: "<q> glm" unless the query already mentions glm.
pub fn search_url(query: &str) -> String {
    let q = query.trim();
    let q = if q.to_lowercase().contains("glm") {
        q.to_string()
    } else {
        format!("{} glm", q)
    };
    format!(
        "https://huggingface.co/api/models?search={}&limit=30",
        urlencode(&q)
    )
}

/// percent-encode for one query param (space → %20 etc.)
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0usize;
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{} B", n) } else { format!("{:.1} {}", v, U[i]) }
}

// ---------------------------------------------------------------------------
// hf_local_library — scan models/hf_library/*
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
pub struct HfLibEntry {
    pub short: String,
    pub kind: String,       // "peft" | "gguf" | "meta"
    pub desc: String,       // README first line
    pub size_bytes: u64,
    pub size: String,
    pub status: String,     // "downloaded" | "partial" | "downloading" | "meta"
    pub files: Vec<String>, // top-level non-dot files (cap 12)
    pub gguf_path: Option<String>,
    pub gguf_size: String,
    pub action: String, // "convert" | "install-gguf" | "tag-merge" | "wait" | "none"
    pub action_note: String,
    pub target_modules: usize, // peft only
    pub lora_r: usize,         // peft only
    pub tag: String,           // the tag INSTALL would create
    pub base_tag: String,      // the house base it would be stacked on ("" for a full merge)
}

struct DirScan {
    size: u64,
    newest: Option<SystemTime>,
    top_files: Vec<(String, u64)>,
    ggufs: Vec<(PathBuf, u64)>, // recursive, largest-first
    has_adapter_config: bool,
    has_adapter_weights: bool,
}

fn scan_dir(root: &Path) -> DirScan {
    let mut s = DirScan {
        size: 0,
        newest: None,
        top_files: Vec::new(),
        ggufs: Vec::new(),
        has_adapter_config: false,
        has_adapter_weights: false,
    };
    fn walk(dir: &Path, depth: usize, s: &mut DirScan) {
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return,
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let path = e.path();
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                // .cache/huggingface holds small resume metadata — count it in
                // size/mtime but never list it.
                walk(&path, depth + 1, s);
                continue;
            }
            s.size += meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            s.newest = Some(match s.newest {
                Some(prev) if prev >= mtime => prev,
                _ => mtime,
            });
            if depth == 0 && !name.starts_with('.') {
                s.top_files.push((name.clone(), meta.len()));
                if name == "adapter_config.json" {
                    s.has_adapter_config = true;
                }
                if name == "adapter_model.safetensors" || name == "adapter_model.bin" {
                    s.has_adapter_weights = true;
                }
            }
            if name.ends_with(".gguf") {
                s.ggufs.push((path, meta.len()));
            }
        }
    }
    walk(root, 0, &mut s);
    s.ggufs.sort_by(|a, b| b.1.cmp(&a.1));
    s.top_files.sort();
    s
}

fn readme_first_line(dir: &Path) -> String {
    let Ok(txt) = std::fs::read_to_string(dir.join("README.md")) else {
        return String::new();
    };
    for line in txt.lines() {
        let l = line.trim().trim_start_matches('#').trim();
        if !l.is_empty() {
            return l.chars().take(110).collect();
        }
    }
    String::new()
}

/// peft adapter_config.json → (target_modules.len(), r)
fn adapter_config_facts(dir: &Path) -> Option<(usize, u64)> {
    let txt = std::fs::read_to_string(dir.join("adapter_config.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
    let n = v
        .get("target_modules")
        .and_then(|t| t.as_array())
        .map_or(0, |a| a.len());
    let r = v.get("r").and_then(|r| r.as_u64()).unwrap_or(0);
    Some((n, r))
}

pub fn classify_library_dir(dir: &Path, short: &str) -> HfLibEntry {
    classify_library_dir_impl(dir, short, MERGE_GGUF_BYTES)
}

/// impl with an injectable full-merge threshold (tests use a tiny one
/// instead of materialising a 5 GB blob).
fn classify_library_dir_impl(dir: &Path, short: &str, merge_bytes: u64) -> HfLibEntry {
    let s = scan_dir(dir);
    let kind = if s.has_adapter_config {
        "peft"
    } else if !s.ggufs.is_empty() {
        "gguf"
    } else {
        "meta"
    };
    let now = SystemTime::now();
    let fresh = s
        .newest
        .map(|t| now.duration_since(t).map(|d| d < DOWNLOADING_WINDOW).unwrap_or(false))
        .unwrap_or(false);
    let status = if !s.top_files.is_empty() && fresh {
        "downloading"
    } else {
        match kind {
            "peft" => {
                if s.has_adapter_weights { "downloaded" } else { "partial" }
            }
            "gguf" => "downloaded",
            _ => "meta",
        }
    };
    let (tm, r) = adapter_config_facts(dir).unwrap_or((0, 0));
    let gguf = s.ggufs.first().cloned();
    let gguf_bytes = gguf.as_ref().map(|(_, b)| *b).unwrap_or(0);

    // what the UI should offer
    let (action, note) = match (kind, status) {
        (_, "downloading") => ("wait", "download in progress — actions unlock when it settles"),
        (_, "partial") => ("wait", "partial — waiting on adapter weights"),
        ("peft", "downloaded") => {
            if tm == 0 {
                ("wait", "adapter_config.json unreadable — will not convert blind")
            } else {
                ("convert", "")
            }
        }
        ("gguf", "downloaded") => {
            if gguf_bytes > merge_bytes {
                ("tag-merge", "full model — separate base")
            } else {
                ("install-gguf", "")
            }
        }
        ("meta", _) => ("none", "reference / metadata only — no installable weights"),
        _ => ("none", ""),
    };

    // an adapter sits on the base it was trained on; a full merge is its own
    // model and keeps the plain prefix
    let base = trained_base(dir, short);
    let (prefix, base_tag) = if matches!(action, "tag-merge" | "none") {
        (OLLAMA_PREFIX, "")
    } else {
        (base.prefix(), base.base_tag())
    };

    HfLibEntry {
        short: short.to_string(),
        kind: kind.into(),
        desc: readme_first_line(dir),
        size_bytes: s.size,
        size: human_bytes(s.size),
        status: status.into(),
        files: s.top_files.iter().take(12).map(|(n, b)| format!("{} ({})", n, human_bytes(*b))).collect(),
        gguf_path: gguf.map(|(p, _)| p.display().to_string()),
        gguf_size: if gguf_bytes > 0 { human_bytes(gguf_bytes) } else { String::new() },
        action: action.into(),
        action_note: note.into(),
        target_modules: tm,
        lora_r: r as usize,
        tag: format!("{}{}", prefix, tag_name_for_short(short)),
        base_tag: base_tag.to_string(),
    }
}

/// Scan the local library. Missing dir → empty vec (the panel shows the
/// friendly empty state, not an error).
#[tauri::command]
pub fn hf_local_library() -> Result<Vec<HfLibEntry>, String> {
    let root = hf_path(LIB_DIR);
    let mut out = Vec::new();
    let rd = match std::fs::read_dir(&root) {
        Ok(rd) => rd,
        Err(_) => return Ok(out),
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !e.path().is_dir() {
            continue;
        }
        if !valid_slug(&name) {
            continue; // not one of ours (and never something we'd exec)
        }
        out.push(classify_library_dir(&e.path(), &name));
    }
    out.sort_by(|a, b| a.short.cmp(&b.short));
    Ok(out)
}

// ---------------------------------------------------------------------------
// hf_search — live HuggingFace browsing
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
pub struct HfSearchEntry {
    pub repo: String,
    pub short: String,       // canonical manifest short, else derived
    pub downloads: u64,
    pub updated: String,     // lastModified (ISO, date part kept)
    pub compat: String,      // ok | maybe | no
    pub compat_note: String, // "✓ this base" | ...
    pub url: String,
    pub known: bool,         // part of the curated manifest
}

#[derive(Deserialize)]
struct HfApiModel {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default, alias = "lastModified")]
    last_modified: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    tags: Vec<String>,
}

#[tauri::command]
pub async fn hf_search(query: String) -> Result<Vec<HfSearchEntry>, String> {
    let q = query.trim();
    if q.is_empty() || q.len() > 120 {
        return Err("type a search term first".into());
    }
    let url = search_url(q);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let resp = client
        .get(&url)
        .header("user-agent", "tulpa-studio/0.3.4 (adapter library browser)")
        .send()
        .await
        .map_err(|e| format!("huggingface.co unreachable ({e}) — network down?"))?;
    if !resp.status().is_success() {
        return Err(format!("HF API returned {}", resp.status()));
    }
    let body = resp.text().await.map_err(|e| format!("HF API body read: {e}"))?;
    parse_search_body(&body)
}

/// Parse + enrich an HF /api/models body (separate fn → unit-testable).
pub fn parse_search_body(body: &str) -> Result<Vec<HfSearchEntry>, String> {
    let models: Vec<HfApiModel> =
        serde_json::from_str(body).map_err(|e| format!("unexpected HF API payload: {e}"))?;
    let mut out: Vec<HfSearchEntry> = models
        .into_iter()
        .take(30)
        .map(|m| {
            let (compat, note) = compat_for(&m.id);
            let known_short = manifest_short(&m.id);
            let short = known_short
                .map(|s| s.to_string())
                .unwrap_or_else(|| short_from_repo(&m.id));
            let updated = m.last_modified.unwrap_or_default();
            HfSearchEntry {
                url: format!("https://huggingface.co/{}", m.id),
                repo: m.id,
                short,
                downloads: m.downloads,
                updated: updated.chars().take(10).collect(),
                compat: compat.into(),
                compat_note: note.into(),
                known: known_short.is_some(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.downloads.cmp(&a.downloads));
    Ok(out)
}

// ---------------------------------------------------------------------------
// detached job plumbing — script file + `setsid nohup bash <script> &`
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct JobStatus {
    pub job: String,
    pub state: String, // "none" | "running" | "ok" | "failed" | "stale"
    pub tag: String,   // ok: the created tag
    pub reason: String,
    pub log_tail: String,
}

pub fn job_status_inner(job: &str) -> JobStatus {
    let base = JobStatus {
        job: job.to_string(),
        state: "none".into(),
        tag: String::new(),
        reason: String::new(),
        log_tail: String::new(),
    };
    if !valid_slug(job) {
        return base;
    }
    let dir = hf_path(JOBS_DIR);
    let st_path = dir.join(format!("{job}.status"));
    let Ok(raw) = std::fs::read_to_string(&st_path) else {
        return base;
    };
    let first = raw.lines().next().unwrap_or("").trim().to_string();
    let log_tail = read_tail(&dir.join(format!("{job}.log")), 600);
    let mut js = base;
    js.log_tail = log_tail;
    if let Some(tag) = first.strip_prefix("ok:") {
        js.state = "ok".into();
        js.tag = tag.to_string();
    } else if let Some(reason) = first.strip_prefix("failed:") {
        js.state = "failed".into();
        js.reason = reason.to_string();
    } else if first == "running" {
        // stale check: a job whose status file went quiet for an hour is
        // reported stale (NEVER signalled — it may be a huge convert that
        // legitimately takes this long; the human can look at the log).
        let quiet = std::fs::metadata(&st_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|d| d > JOB_STALE_AFTER)
            .unwrap_or(false);
        js.state = if quiet { "stale".into() } else { "running".into() };
    } else {
        js.state = "failed".into();
        js.reason = format!("unrecognised status line: {first:?}");
    }
    js
}

pub(crate) fn read_tail(path: &Path, max: u64) -> String {
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max);
    if f.seek(std::io::SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).trim_end().to_string()
}

/// Poll a detached install/blend job.
#[tauri::command]
pub fn hf_job_status(job: String) -> Result<JobStatus, String> {
    Ok(job_status_inner(&job))
}

/// The detached job scripts need a POSIX shell with `setsid` and `nohup`.
/// Checked before a job is written, so a system without them is told at the
/// button — the spawn answered "success" there either way, and the job simply
/// never started.
const JOB_NEEDS_SHELL: &str = "this job runs as a shell script and needs bash, setsid and nohup, which this system does not have — local training, PEFT conversion and cloud runs are Linux-only. GGUF adapters still install with INSTALL, and from a terminal: python3 scripts/get_models.py install <id> --ollama (README → Getting models)";

fn job_shell_ready() -> Result<(), String> {
    #[cfg(windows)]
    {
        Err(JOB_NEEDS_SHELL.into())
    }
    #[cfg(not(windows))]
    {
        let ready = Command::new("bash")
            .args(["-c", "command -v setsid >/dev/null 2>&1 && command -v nohup >/dev/null 2>&1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|st| st.success())
            .unwrap_or(false);
        if ready {
            Ok(())
        } else {
            Err(JOB_NEEDS_SHELL.into())
        }
    }
}

/// Write the job script + spawn it detached. Returns the script path so the
/// UI (and tests) can see exactly what will run.
pub(crate) fn spawn_job_script(job: &str, script: &str) -> Result<String, String> {
    job_shell_ready()?;
    if !valid_slug(job) {
        return Err(format!("bad job name {job:?}"));
    }
    let dir = hf_path(JOBS_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let sh = dir.join(format!("{job}.sh"));
    std::fs::write(&sh, script).map_err(|e| format!("cannot write {}: {e}", sh.display()))?;
    let st = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "setsid nohup bash {} >/dev/null 2>&1 &",
            sh.display()
        ))
        .current_dir(hf_base())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("spawn failed: {e}"))?;
    if !st.success() {
        return Err(format!("spawn returned {:?}", st.code()));
    }
    Ok(sh.display().to_string())
}

/// Shared prologue for every generated job script.
pub(crate) fn job_script_header(job: &str) -> String {
    format!(
        r#"#!/bin/bash
# Tulpa Studio job '{job}' — generated; inspectable; safe to re-run.
set -u
BASE={base}
JOBS="$BASE/logs/tulpa_jobs"
JOB={job}
echo running > "$JOBS/$JOB.status"
: > "$JOBS/$JOB.log"
fail() {{ echo "failed:$1" > "$JOBS/$JOB.status"; exit 1; }}
"#,
        job = job,
        base = hf_base().display(),
    )
}

// ---------------------------------------------------------------------------
// hf_download — queue a repo into the library (downloader pattern)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn hf_download(repo: String, short: Option<String>) -> Result<serde_json::Value, String> {
    if !valid_repo(&repo) {
        return Err(format!("not a huggingface repo id: {repo:?}"));
    }
    let short = short
        .filter(|s| valid_slug(s))
        .or_else(|| manifest_short(&repo).map(|s| s.to_string()))
        .unwrap_or_else(|| short_from_repo(&repo));
    let dest = hf_path(&format!("{LIB_DIR}/{short}"));
    std::fs::create_dir_all(&dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;

    // duplicate guard: an `hf download` already targeting this dir?
    let pattern = format!("--local-dir {}", dest.display());
    let already = Command::new("pgrep")
        .arg("-f")
        .arg(&pattern)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false);
    if already {
        return Ok(serde_json::json!({
            "queued": false, "short": short, "dest": dest.display().to_string(),
            "note": "an hf download for this dir is already running"
        }));
    }
    let hf = hf_bin();
    if !hf.exists() {
        return Err(format!(
            "hf CLI not found at {} — install the huggingface CLI or point HF_CLI at it",
            hf.display()
        ));
    }
    let log = hf_path("logs/hf_library.log");
    // Linux keeps the proven setsid/nohup launch. Elsewhere — macOS has no
    // setsid, Windows no bash — the downloader is started directly: same
    // arguments, same working directory, same log.
    #[cfg(target_os = "linux")]
    let launched = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "setsid nohup {} download {} --local-dir {} >> {} 2>&1 &",
            hf.display(),
            repo,
            dest.display(),
            log.display()
        ))
        .current_dir(hf_base())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("spawn failed: {e}"))
        .and_then(|st| {
            if st.success() {
                Ok(())
            } else {
                Err(format!("download spawn returned {:?}", st.code()))
            }
        });
    #[cfg(not(target_os = "linux"))]
    let launched = spawn_detached(
        &hf,
        &["download", repo.as_str(), "--local-dir", &dest.display().to_string()],
        &log,
    );
    launched?;
    Ok(serde_json::json!({
        "queued": true, "short": short, "repo": repo,
        "dest": dest.display().to_string(),
        "note": "detached — status appears in LOCAL LIBRARY (downloading → downloaded)"
    }))
}

/// Start `program` with `args` detached, its output appended to `log`. No
/// shell in between, so it runs wherever the program does. A thread waits for
/// the child, so nothing lingers as a zombie.
#[cfg(not(target_os = "linux"))]
fn spawn_detached(program: &Path, args: &[&str], log: &Path) -> Result<(), String> {
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("cannot open {}: {e}", log.display()))?;
    let err = out
        .try_clone()
        .map_err(|e| format!("cannot open {} for errors: {e}", log.display()))?;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(hf_base())
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// installs
// ---------------------------------------------------------------------------

/// peft → GGUF → tag, detached. Validation happens HERE (synchronously, so
/// the UI gets an instant inline-red for a bad dir) and again inside the job.
#[tauri::command]
pub fn hf_install_adapter(short: String) -> Result<serde_json::Value, String> {
    if !valid_slug(&short) {
        return Err(format!("bad library name {short:?}"));
    }
    let dir = hf_path(&format!("{LIB_DIR}/{short}"));
    if !dir.join("adapter_config.json").exists() {
        return Err(format!("{short}: no adapter_config.json — not a peft adapter dir"));
    }
    let Some((tm, r)) = adapter_config_facts(&dir) else {
        return Err(format!("{short}: adapter_config.json unreadable"));
    };
    if tm == 0 {
        return Err(format!("{short}: adapter_config.json has no target_modules — refusing to convert blind"));
    }
    if !scan_dir(&dir).has_adapter_weights {
        return Err(format!("{short}: adapter weights not downloaded yet (partial)"));
    }
    let out = hf_path(&format!("{ADAPTERS_DIR}/{short}.gguf"));
    std::fs::create_dir_all(out.parent().unwrap())
        .map_err(|e| format!("cannot create adapters dir: {e}"))?;
    // stacked on the base the adapter names — never on an assumed one
    let base = trained_base(&dir, &short);
    let base_ready = ensure_base_tag(base)?;
    let tag = format!("{}{}", base.prefix(), tag_name_for_short(&short));

    let script = format!(
        r#"{header}
DIR="$BASE/models/hf_library/{short}"
OUT="$BASE/adapters/{short}.gguf"
TAG="{tag}"

# 1. convert peft -> GGUF (the proven pipeline invocation; seconds-minutes)
PYTHONNOUSERSITE=1 "$BASE/{venv}" "$BASE/{conv}" \
  "$DIR" --outtype f16 --outfile "$OUT" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "convert_lora_to_gguf failed (target_modules={tm}, r={r})"

# 2. Modelfile: proven FROM-base + ADAPTER pattern
printf 'FROM {base_tag}\nADAPTER %s\n' "$OUT" > "$BASE/Modelfile.tulpa_$JOB"

# 3. tag
ollama create "$TAG" -f "$BASE/Modelfile.tulpa_$JOB" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "ollama create failed (is the base {base_tag} present?)"

echo "ok:$TAG" > "$JOBS/$JOB.status"
echo "done: $TAG"
"#,
        header = job_script_header(&short),
        short = short,
        tag = tag,
        tm = tm,
        r = r,
        base_tag = base.base_tag(),
        venv = VENV_PYTHON,
        conv = CONVERT_LORA,
    );
    let sh = spawn_job_script(&short, &script)?;
    Ok(serde_json::json!({
        "started": true, "job": short, "tag": tag, "script": sh,
        "base_tag": base.base_tag(),
        "note": format!(
            "converting peft → GGUF → ollama tag on {}{} (detached; poll hf_job_status)",
            base.noun(),
            base_ready.note()
        )
    }))
}

/// LoRA-in-GGUF adapter — NO conversion, just Modelfile + create. Runs in
/// the foreground on a worker thread (it takes seconds) and writes the same
/// status file a detached job would, so the UI's poll reads it as usual. No
/// shell anywhere in it: it works wherever `ollama` does.
#[tauri::command(async)]
pub fn hf_install_gguf(short: String) -> Result<serde_json::Value, String> {
    if !valid_slug(&short) {
        return Err(format!("bad library name {short:?}"));
    }
    let dir = hf_path(&format!("{LIB_DIR}/{short}"));
    let s = scan_dir(&dir);
    let Some((gguf, bytes)) = s.ggufs.first().cloned() else {
        return Err(format!("{short}: no .gguf in the dir"));
    };
    if bytes > MERGE_GGUF_BYTES {
        return Err(format!(
            "{short}: {} is a full merge (> {} B) — use CREATE TAG, not adapter install",
            human_bytes(bytes), MERGE_GGUF_BYTES
        ));
    }
    let base = trained_base(&dir, &short);
    let base_ready = ensure_base_tag(base)?;
    let tag = format!("{}{}", base.prefix(), tag_name_for_short(&short));
    let mf = hf_path(&format!("Modelfile.tulpa_{short}"));
    std::fs::write(&mf, adapter_modelfile(base.base_tag(), &gguf))
        .map_err(|e| format!("cannot write {}: {e}", mf.display()))?;
    write_job_status(&short, "running");
    let mut cmd = Command::new("ollama");
    cmd.args(["create", &tag, "-f"]).arg(&mf).current_dir(hf_base());
    match run_with_deadline(cmd, 180) {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let reason = format!(
                "ollama create failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            write_job_status(&short, &format!("failed:{reason}"));
            return Err(reason);
        }
        Err(e) => {
            write_job_status(&short, &format!("failed:{e}"));
            return Err(e);
        }
    }
    write_job_status(&short, &format!("ok:{tag}"));
    Ok(serde_json::json!({
        "started": true, "job": short, "tag": tag, "modelfile": mf.display().to_string(),
        "gguf": gguf.display().to_string(),
        "base_tag": base.base_tag(),
        "note": format!(
            "gguf adapter → ollama tag on {}, no conversion{}",
            base.noun(),
            base_ready.note()
        )
    }))
}

/// The Modelfile an adapter install writes: the house base, then the adapter.
fn adapter_modelfile(base_tag: &str, adapter: &Path) -> String {
    format!("FROM {base_tag}\nADAPTER {}\n", adapter.display())
}

/// One line in a job's status file — the contract the detached scripts write
/// too, so the UI's poll reads either the same way.
fn write_job_status(job: &str, line: &str) {
    let dir = hf_path(JOBS_DIR);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("{job}.status")), format!("{line}\n"));
}

/// full-merge GGUF → its own full-model tag (ollama create FROM the file).
#[tauri::command]
pub fn hf_tag_from_merge(short: String) -> Result<serde_json::Value, String> {
    if !valid_slug(&short) {
        return Err(format!("bad library name {short:?}"));
    }
    let dir = hf_path(&format!("{LIB_DIR}/{short}"));
    let s = scan_dir(&dir);
    let Some((gguf, bytes)) = s.ggufs.first().cloned() else {
        return Err(format!("{short}: no .gguf in the dir yet"));
    };
    if bytes <= MERGE_GGUF_BYTES {
        return Err(format!(
            "{short}: {} is small enough to be a LoRA adapter — use INSTALL, not CREATE TAG",
            human_bytes(bytes)
        ));
    }
    let tag = format!("{OLLAMA_PREFIX}{}", tag_name_for_short(&short));
    let script = format!(
        r#"{header}
GGUF="{gguf}"
TAG="{tag}"

# full model: FROM the gguf directly (hashing a big blob takes a minute or two)
printf 'FROM %s\n' "$GGUF" > "$BASE/Modelfile.tulpa_$JOB"
ollama create "$TAG" -f "$BASE/Modelfile.tulpa_$JOB" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "ollama create failed (corrupt/incomplete gguf?)"

echo "ok:$TAG" > "$JOBS/$JOB.status"
echo "done: $TAG (full model — separate base, no ADAPTER line)"
"#,
        header = job_script_header(&short),
        gguf = gguf.display(),
        tag = tag,
    );
    let sh = spawn_job_script(&short, &script)?;
    Ok(serde_json::json!({
        "started": true, "job": short, "tag": tag, "script": sh,
        "gguf": gguf.display().to_string(),
        "note": "ollama create FROM the big gguf — full model tag, not an adapter"
    }))
}

// ---------------------------------------------------------------------------
// ▚ BLEND LAB — blend_create
// ---------------------------------------------------------------------------

/// Resolve a house adapter tag (glm-4.7-flash:* or glm-4.7-flash-abl:*) → its
/// adapter GGUF path via `ollama show <tag> --modelfile` (ADAPTER lines).
/// Errors for base/full model tags (they have no adapter layer to stack).
fn adapter_gguf_for_tag(tag: &str) -> Result<PathBuf, String> {
    let Some((_, rest)) = split_adapter_tag(tag) else {
        return Err(format!("{tag}: not a {OLLAMA_PREFIX}* or {OLLAMA_PREFIX_ABL}* tag"));
    };
    if rest == "32k" || rest == "latest" {
        return Err(format!("{tag} is the BASE — pick adapter tags"));
    }
    let out = Command::new("ollama")
        .args(["show", tag, "--modelfile"])
        .output()
        .map_err(|e| format!("ollama show failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("{tag}: ollama show failed — tag installed?"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("ADAPTER ") {
            let p = PathBuf::from(rest.trim());
            if p.exists() {
                return Ok(p);
            }
        }
    }
    Err(format!("{tag}: no ADAPTER layer (base or full-model tag — blends stack adapters only)"))
}

/// Map an adapter tag back to its HF-format library dir for Path B
/// (peft merge needs the original safetensors, not the gguf).
fn hf_dir_for_tag(tag: &str) -> Option<PathBuf> {
    let name = split_adapter_tag(tag)?.1;
    let lib = hf_path(LIB_DIR);
    for cand in [name.to_string(), format!("lora-{name}"), format!("merge-{name}")] {
        let d = lib.join(&cand);
        if d.join("adapter_config.json").exists() && scan_dir(&d).has_adapter_weights {
            return Some(d);
        }
    }
    None
}

/// Run a command to completion with a deadline. On deadline the child is NOT
/// killed (AGENTS.md: nothing here ever signals a process) — we just report
/// and let it finish on its own.
fn run_with_deadline(mut cmd: Command, secs: u64) -> Result<std::process::Output, String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("spawn {}: {e}", cmd.get_program().to_string_lossy()))?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    return Err(format!(
                        "{}: still running after {secs}s — left alone (never signalled); retry later",
                        cmd.get_program().to_string_lossy()
                    ));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    }
    child
        .wait_with_output()
        .map_err(|e| format!("collect output failed: {e}"))
}

/// Path A modelfile: base + one ADAPTER line per selected tag.
pub fn blend_modelfile_a(ggufs: &[PathBuf], base: TrainedBase) -> String {
    let mut m = format!("FROM {}\n", base.base_tag());
    for g in ggufs {
        m.push_str(&format!("ADAPTER {}\n", g.display()));
    }
    m
}

/// Path B script: peft weighted merge (tools/tulpa_blend_merge.py) → convert
/// → single-ADAPTER create. Applies the WEIGHTS (Path A cannot).
pub fn blend_script_b(job: &str, tag: &str, parts: &[(PathBuf, f64)], base: TrainedBase) -> String {
    let mut adapters = String::new();
    for (dir, w) in parts {
        adapters.push_str(&format!(" --adapter \"{}\",{}", dir.display(), w));
    }
    let merged = hf_path(&format!("{LIB_DIR}/_blend_{job}"));
    let out_gguf = hf_path(&format!("{ADAPTERS_DIR}/blend-{job}.gguf"));
    format!(
        r#"{header}
MERGED="{merged}"
OUTGGUF="{outgguf}"
TAG="{tag}"

# 1. weighted peft merge (RAM-heavy: loads the 30B base — needs a quiet machine)
PYTHONNOUSERSITE=1 "$BASE/{venv}" "$BASE/{blend_tool}" \
  --base "$BASE/{base_dir}"{adapters} \
  --out "$MERGED" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "peft weighted merge failed (out of RAM? is {base_dir} on disk? log has details)"

# 2. merged peft -> GGUF
PYTHONNOUSERSITE=1 "$BASE/{venv}" "$BASE/{conv}" \
  "$MERGED" --outtype f16 --outfile "$OUTGGUF" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "convert_lora_to_gguf failed on the merged adapter"

# 3. single-ADAPTER modelfile -> tag
printf 'FROM {base_tag}\nADAPTER %s\n' "$OUTGGUF" > "$BASE/Modelfile.tulpa_$JOB"
ollama create "$TAG" -f "$BASE/Modelfile.tulpa_$JOB" >> "$JOBS/$JOB.log" 2>&1 \
  || fail "ollama create failed"

echo "ok:$TAG" > "$JOBS/$JOB.status"
echo "done: $TAG (weighted peft merge — Path B)"
"#,
        header = job_script_header(job),
        merged = merged.display(),
        outgguf = out_gguf.display(),
        tag = tag,
        adapters = adapters,
        base_tag = base.base_tag(),
        venv = VENV_PYTHON,
        conv = CONVERT_LORA,
        blend_tool = BLEND_MERGE,
        base_dir = base.training_dir(),
    )
}

/// Validate blend inputs shared by both paths.
pub fn blend_validate(tags: &[String], weights: &[f64], name: &str) -> Result<(), String> {
    if !(2..=3).contains(&tags.len()) {
        return Err(format!("pick 2-3 adapters (got {})", tags.len()));
    }
    if tags.len() != weights.len() {
        return Err("weights must line up with tags".into());
    }
    if !valid_slug(name) {
        return Err(format!("blend name must be a lowercase slug (a-z 0-9 -), got {name:?}"));
    }
    for w in weights {
        if !(0.0..=1.0).contains(w) {
            return Err(format!("weights are 0.0-1.0, got {w}"));
        }
    }
    for t in tags {
        let Some((_, rest)) = split_adapter_tag(t) else {
            return Err(format!("{t}: not a {OLLAMA_PREFIX}* or {OLLAMA_PREFIX_ABL}* tag"));
        };
        if rest.is_empty() || rest == "32k" || rest == "latest" {
            return Err(format!("{t} is the base — blends stack ADAPTER tags only"));
        }
    }
    // a blend adds weights: weights trained on different bases do not add up
    let bases: Vec<TrainedBase> = tags.iter().map(|t| split_adapter_tag(t).unwrap().0).collect();
    if bases.iter().any(|b| *b != bases[0]) {
        return Err(
            "a blend needs adapters trained on the same base — all glm-4.7-flash:* or all glm-4.7-flash-abl:*"
                .into(),
        );
    }
    Ok(())
}

/// How many ADAPTER layers a created tag actually carries, via
/// `ollama show <tag> --modelfile`. VERIFICATION MATTERS: ollama 0.33.1
/// (this machine, live-tested 2026-09-04) ACCEPTS a multi-ADAPTER Modelfile
/// with exit 0 but silently keeps only the LAST adapter layer — without this
/// check a "blend" would be a single-adapter tag in disguise.
fn adapter_layers_in_tag(tag: &str) -> usize {
    Command::new("ollama")
        .args(["show", tag, "--modelfile"])
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| l.trim().starts_with("ADAPTER "))
                .count()
        })
        .unwrap_or(0)
}

#[tauri::command]
pub fn blend_create(
    tags: Vec<String>,
    weights: Vec<f64>,
    name: String,
) -> Result<serde_json::Value, String> {
    blend_validate(&tags, &weights, &name)?;
    // validated: every tag is a house adapter on ONE base
    let base = split_adapter_tag(&tags[0]).map(|(b, _)| b).unwrap_or(TrainedBase::Stock);

    // resolve every tag -> adapter gguf (fails fast + inline for bad picks)
    let mut ggufs = Vec::new();
    for t in &tags {
        ggufs.push(adapter_gguf_for_tag(t)?);
    }
    ensure_base_tag(base)?;
    let job = format!("blend-{name}");
    let tag = format!("{}blend-{name}", base.prefix());

    // ---- PATH A: multi-ADAPTER Modelfile, synchronous (fast — no weights
    // copied). If THIS ollama truly accepts multiple ADAPTER lines, done —
    // but we VERIFY the manifest kept every adapter before claiming it
    // (ollama 0.33.1 keeps only the last one, silently).
    let mf = hf_path(&format!("Modelfile.tulpa_blend_{name}"));
    std::fs::write(&mf, blend_modelfile_a(&ggufs, base))
        .map_err(|e| format!("cannot write {}: {e}", mf.display()))?;
    let mut cmd = Command::new("ollama");
    cmd.args(["create", &tag, "-f"]).arg(&mf).current_dir(hf_base());
    let attempt = run_with_deadline(cmd, 120)?;
    // why Path A is unusable, if it is: either create failed outright, or the
    // manifest came back with fewer adapter layers than we stacked
    let path_a_error = if !attempt.status.success() {
        format!(
            "ollama create rejected the multi-ADAPTER Modelfile: {}",
            String::from_utf8_lossy(&attempt.stderr).trim()
        )
    } else {
        let kept = adapter_layers_in_tag(&tag);
        if kept >= ggufs.len() {
            return Ok(serde_json::json!({
                "path": "A", "tag": tag, "job": job, "created": true,
                "modelfile": mf.display().to_string(),
                "adapters_kept": kept,
                "note": "stacked at equal strength — this ollama keeps every ADAPTER layer; per-adapter WEIGHTS are NOT applied in this mode"
            }));
        }
        // half-blend: remove the misleading tag we just created (it carries
        // only the LAST adapter — verified live on ollama 0.33.1) so no
        // fake blend lingers, then fall through to Path B.
        let _ = Command::new("ollama").args(["rm", &tag]).output();
        format!(
            "this ollama (0.33.1 tested) silently keeps only the LAST ADAPTER layer — {kept}/{} survived; not a real blend",
            ggufs.len()
        )
    };

    // ---- PATH B: weighted peft merge, detached. Needs the original
    // HF-format adapter downloads for every selected tag.
    let mut parts = Vec::new();
    let mut missing = Vec::new();
    for (t, w) in tags.iter().zip(weights.iter()) {
        match hf_dir_for_tag(t) {
            Some(d) => parts.push((d, *w)),
            None => missing.push(t.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "Path A unusable ({path_a_error:.200}) — and Path B (weighted peft merge) needs the original HF-format downloads, missing for: {}",
            missing.join(", ")
        ));
    }
    let script = blend_script_b(&job, &tag, &parts, base);
    let sh = spawn_job_script(&job, &script)?;
    Ok(serde_json::json!({
        "path": "B", "tag": tag, "job": job, "created": false, "script": sh,
        "path_a_error": path_a_error,
        "note": "multi-ADAPTER not honored by this ollama → weighted peft merge started (RAM-heavy, minutes; poll hf_job_status)"
    }))
}

// ---------------------------------------------------------------------------
// open_url — OPEN HF PAGE buttons (huggingface.co only)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn open_url(url: String) -> Result<String, String> {
    if !url.starts_with("https://huggingface.co/") {
        return Err(format!("refusing to open non-huggingface URL: {url}"));
    }
    if url.contains("..") || url.contains(' ') {
        return Err(format!("refusing odd URL: {url}"));
    }
    // the system's own opener on every platform
    crate::open_with_system(&url)?;
    Ok(url)
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// std-only mtime backdater (tests need "not fresh" files; File::set_times
    /// is stable since 1.75 — no extra crate).
    fn set_mtime_old(p: &Path) {
        let old = SystemTime::now() - Duration::from_secs(600);
        let f = std::fs::File::options().write(true).open(p).unwrap();
        let times = std::fs::FileTimes::new().set_accessed(old).set_modified(old);
        f.set_times(times).unwrap();
    }

    // ---- slug / repo validation ----

    #[test]
    fn repo_validation_blocks_shell_tricks() {
        assert!(valid_repo("claudieshannon/GLM-4.7-Flash-Claudie-LoRA"));
        assert!(valid_repo("a/b"));
        assert!(!valid_repo("no-slash"));
        assert!(!valid_repo("a;b"));
        assert!(!valid_repo("$(x)/y"));
        assert!(!valid_repo("a b/c"));
        assert!(!valid_repo(""));
        assert!(!valid_repo("a/b/c"));
    }

    #[test]
    fn slug_validation() {
        assert!(valid_slug("lora-rp"));
        assert!(valid_slug("blend-claudie-rp"));
        assert!(!valid_slug("Lora-RP"));
        assert!(!valid_slug("lora rp"));
        assert!(!valid_slug("lora;rm"));
        assert!(!valid_slug(""));
        assert!(!valid_slug("-lead"));
    }

    #[test]
    fn tag_names_strip_prefix_noise() {
        assert_eq!(tag_name_for_short("lora-rp"), "rp");
        assert_eq!(tag_name_for_short("lora-claudie"), "claudie");
        assert_eq!(tag_name_for_short("lora-claudie-gguf"), "claudie");
        assert_eq!(tag_name_for_short("lora-claudie-v2-epoch3"), "claudie-v2-epoch3");
        assert_eq!(tag_name_for_short("merge-abliterated"), "abliterated");
        assert_eq!(tag_name_for_short("lora-sft-generic"), "sft-generic");
        assert_eq!(tag_name_for_short("base-unsloth-gguf"), "unsloth");
        assert_eq!(tag_name_for_short("lora-latest"), "lora-latest");
        assert_eq!(tag_name_for_short("weird!!name"), "weird-name");
    }

    #[test]
    fn short_from_repo_derivations() {
        // non-slug chars (dots, caps) collapse to single dashes; only the
        // LAST path segment is used (the org is dropped)
        assert_eq!(short_from_repo("someone/GLM-4.7-Flash-My-Tune"), "glm-4-7-flash-my-tune");
        assert_eq!(short_from_repo("x/y"), "y");
        assert_eq!(short_from_repo("X/__A__"), "a"); // last segment only, junk trimmed
    }

    // ---- compat heuristic (spec-exact) ----

    #[test]
    fn compat_heuristic_classes() {
        assert_eq!(compat_for("taozi555/rp-glm-4.7-flash-lora").0, "ok");
        assert_eq!(compat_for("win10/GSPO-akane-GLM4.7-FLASH-LORA").0, "ok");
        assert_eq!(compat_for("unsloth/GLM-4.5-Flash-LoRA").0, "maybe");
        assert_eq!(compat_for("some/GLM-5.3-Flash-Heretic-LoRA").0, "maybe");
        assert_eq!(compat_for("a/llama-3-lora").0, "no");
        assert_eq!(compat_for("a/Qwen2.5-lora").0, "no");
        assert_eq!(compat_for("a/mistral-tune").0, "no");
        assert_eq!(compat_for("a/gemma-2-it").0, "no");
        assert_eq!(compat_for("a/random-thing").0, "no");
        assert_eq!(compat_for("x/glm-4.7-lora").1, "✓ this base");
        assert_eq!(compat_for("x/glm-4.5-lora").1, "glm-family (untested)");
        assert_eq!(compat_for("x/llama").1, "✗ wrong arch");
    }

    // ---- search URL + parse ----

    #[test]
    fn search_url_appends_glm_only_when_missing() {
        assert_eq!(
            search_url("persona lora"),
            "https://huggingface.co/api/models?search=persona%20lora%20glm&limit=30"
        );
        assert_eq!(
            search_url("glm persona"),
            "https://huggingface.co/api/models?search=glm%20persona&limit=30"
        );
    }

    #[test]
    fn parse_search_body_sorts_and_enriches() {
        let body = r#"[
            {"id":"zai-org/GLM-4.7-Flash","downloads":10},
            {"id":"claudieshannon/GLM-4.7-Flash-Claudie-LoRA","downloads":500,"lastModified":"2026-09-01T00:00:00.000Z"},
            {"id":"a/llama-3-lora","downloads":9000}
        ]"#;
        let rows = parse_search_body(body).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].repo, "a/llama-3-lora"); // downloads desc
        assert_eq!(rows[1].repo, "claudieshannon/GLM-4.7-Flash-Claudie-LoRA");
        assert_eq!(rows[1].compat, "ok");
        assert_eq!(rows[1].short, "lora-claudie"); // canonical manifest short
        assert!(rows[1].known);
        assert_eq!(rows[1].updated, "2026-09-01");
        assert_eq!(rows[2].compat, "ok"); // glm-4.7 base repo — IS this base family
        assert!(!rows[2].known);
    }

    #[test]
    fn parse_search_body_rejects_garbage() {
        assert!(parse_search_body("not json").is_err());
        assert!(parse_search_body("{}").is_err());
    }

    // ---- library dir classification (temp dirs) ----

    #[test]
    fn classify_peft_dirs() {
        let tmp = std::env::temp_dir().join(format!("tulpa_test_peft_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let d = tmp.join("lora-fake");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("adapter_config.json"),
            r#"{"r":16,"target_modules":["q_proj","v_proj"]}"#,
        )
        .unwrap();
        std::fs::write(d.join("adapter_model.safetensors"), "x".repeat(64)).unwrap();
        std::fs::write(d.join("README.md"), "# Fake LoRA\ntraining notes").unwrap();
        // fresh files read as "downloading" — backdate them
        set_mtime_old(&d.join("adapter_config.json"));
        set_mtime_old(&d.join("adapter_model.safetensors"));
        set_mtime_old(&d.join("README.md"));

        let e = classify_library_dir(&d, "lora-fake");
        assert_eq!(e.kind, "peft");
        assert_eq!(e.status, "downloaded");
        assert_eq!(e.action, "convert");
        assert_eq!(e.desc, "Fake LoRA");
        assert_eq!(e.target_modules, 2);
        assert_eq!(e.lora_r, 16);
        assert_eq!(e.tag, "glm-4.7-flash:fake");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn classify_peft_partial_and_downloading() {
        let tmp = std::env::temp_dir().join(format!("tulpa_test_partial_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // partial: config landed, weights not
        let d = tmp.join("lora-half");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("adapter_config.json"), r#"{"r":8,"target_modules":["q_proj"]}"#)
            .unwrap();
        let e = classify_library_dir(&d, "lora-half");
        // files are fresh (< 2 min) → downloading, not partial
        assert_eq!(e.status, "downloading");
        assert_eq!(e.action, "wait");

        // force the mtime old → partial
        set_mtime_old(&d.join("adapter_config.json"));
        let e = classify_library_dir(&d, "lora-half");
        assert_eq!(e.status, "partial");
        assert_eq!(e.action, "wait");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn classify_gguf_small_and_merge() {
        let tmp = std::env::temp_dir().join(format!("tulpa_test_gguf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // small gguf adapter (threshold injected ABOVE the blob — no 5 GB files)
        let d = tmp.join("lora-claudie-gguf");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("claudie-f16.gguf"), "x".repeat(2048)).unwrap();
        set_mtime_old(&d.join("claudie-f16.gguf"));
        let e = classify_library_dir_impl(&d, "lora-claudie-gguf", 4096);
        assert_eq!(e.kind, "gguf");
        assert_eq!(e.status, "downloaded");
        assert_eq!(e.action, "install-gguf");
        assert_eq!(e.tag, "glm-4.7-flash:claudie");
        assert!(e.gguf_path.is_some());

        // same blob with the threshold BELOW it = full merge
        let e2 = classify_library_dir_impl(&d, "merge-huge", 1024);
        assert_eq!(e2.kind, "gguf");
        assert_eq!(e2.status, "downloaded");
        assert_eq!(e2.action, "tag-merge");
        assert_eq!(e2.action_note, "full model — separate base");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn classify_meta_dir() {
        let tmp = std::env::temp_dir().join(format!("tulpa_test_meta_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let d = tmp.join("ref-only-readme");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("README.md"), "# Reference build\n").unwrap();
        set_mtime_old(&d.join("README.md"));
        let e = classify_library_dir(&d, "ref-only-readme");
        assert_eq!(e.kind, "meta");
        assert_eq!(e.action, "none");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // ---- live scan (the real library on this machine) ----

    #[test]
    fn local_library_scan_answers() {
        let lib = hf_local_library().unwrap();
        // live machine: the downloader is landing lora-rp (peft) — if the
        // library exists at all, every entry must be well-formed
        for e in &lib {
            assert!(valid_slug(&e.short), "bad short {:?}", e.short);
            assert!(["peft", "gguf", "meta"].contains(&e.kind.as_str()));
            assert!(["downloaded", "partial", "downloading", "meta"].contains(&e.status.as_str()));
            assert!(split_adapter_tag(&e.tag).is_some(), "{:?} is not a house tag", e.tag);
        }
        if let Some(rp) = lib.iter().find(|e| e.short == "lora-rp") {
            assert_eq!(rp.kind, "peft");
            // rp may be mid-download; if complete it must offer conversion
            if rp.status == "downloaded" {
                assert_eq!(rp.action, "convert");
            }
        }
    }

    // ---- modelfile builders ----

    #[test]
    fn blend_modelfile_a_stacks_adapters() {
        let ggufs = [
            PathBuf::from("/x/adapters/rp.gguf"),
            PathBuf::from("/x/adapters/claudie.gguf"),
        ];
        let m = blend_modelfile_a(&ggufs, TrainedBase::Stock);
        let lines: Vec<&str> = m.lines().collect();
        assert_eq!(lines[0], "FROM glm-4.7-flash:32k");
        assert_eq!(lines[1], "ADAPTER /x/adapters/rp.gguf");
        assert_eq!(lines[2], "ADAPTER /x/adapters/claudie.gguf");
        // adapters trained on the abliterated base stack on that base
        let m = blend_modelfile_a(&ggufs, TrainedBase::Abl);
        assert!(m.starts_with("FROM glm-4.7-flash-abl:32k\n"));
        assert_eq!(m.lines().count(), 3);
    }

    #[test]
    fn blend_script_b_carries_weights_and_steps() {
        let parts = [(PathBuf::from("/x/lora-a"), 1.0), (PathBuf::from("/x/lora-b"), 0.35)];
        let s = blend_script_b("blend-test", "glm-4.7-flash:blend-test", &parts, TrainedBase::Stock);
        assert!(s.contains("tulpa_blend_merge.py"));
        assert!(s.contains("--adapter \"/x/lora-a\",1"));
        assert!(s.contains("--adapter \"/x/lora-b\",0.35"));
        assert!(s.contains("convert_lora_to_gguf.py"));
        assert!(s.contains("ADAPTER %s")); // single-ADAPTER modelfile step
        assert!(s.contains("TAG=\"glm-4.7-flash:blend-test\"")); // tag as a shell var
        assert!(s.contains("ok:$TAG")); // success line uses the var
        assert!(s.contains("--base \"$BASE/models/glm-4.7-flash\""));
        assert!(s.contains("printf 'FROM glm-4.7-flash:32k\\nADAPTER %s\\n'"));
        // the merge script must NOT signal anything (AGENTS.md)
        assert!(!s.contains("kill") && !s.contains("pkill"));

        // on the abliterated base both the merge and the tag follow it
        let s = blend_script_b("blend-test", "glm-4.7-flash-abl:blend-test", &parts, TrainedBase::Abl);
        assert!(s.contains("--base \"$BASE/models/glm-4.7-flash-abl\""));
        assert!(s.contains("printf 'FROM glm-4.7-flash-abl:32k\\nADAPTER %s\\n'"));
        assert!(!s.contains("kill") && !s.contains("pkill"));
    }

    // ---- which base an adapter sits on (v0.4.55) ----

    #[test]
    fn tag_names_drop_the_base_words() {
        // an unknown repo's short carries the base's name; the tag prefix
        // already says it
        assert_eq!(tag_name_for_short("tulpa-stolas-glm-4-7-flash-abl"), "tulpa-stolas-abl");
        assert_eq!(tag_name_for_short("glm-4-7-flash-my-tune"), "my-tune");
        assert_eq!(tag_name_for_short("my-glm-47-flash-tune"), "my-tune");
        assert_eq!(tag_name_for_short("glm-4-7-flash"), "glm-4-7-flash"); // nothing else to call it
        assert_eq!(tag_name_for_short("notglm-4-7-flashy"), "notglm-4-7-flashy"); // whole words only
        // the curated shorts are untouched
        assert_eq!(tag_name_for_short("lora-stolas"), "stolas");
        assert_eq!(tag_name_for_short("lora-diogenes"), "diogenes");
    }

    #[test]
    fn trained_base_words() {
        for m in [
            "Qalarc/tulpa-stolas-GLM-4.7-Flash-abl",
            "huihui-ai/Huihui-GLM-4.7-Flash-abliterated",
            "hf.co/mradermacher/Huihui-GLM-4.7-Flash-abliterated-GGUF:Q4_K_M",
            "/home/x/models/glm-4.7-flash-abl",
            "someone/GLM-4.7-Flash-ABL-v2",
        ] {
            assert_eq!(trained_base_of(m), TrainedBase::Abl, "{m}");
        }
        for m in [
            "zai-org/GLM-4.7-Flash",
            "taozi555/rp-glm-4.7-flash-lora",
            "someone/GLM-4.7-Flash-Reliable-LoRA", // "able…" is not abliterated
            "x/GLM-4.7-Flash-able",
            "x/GLM-4.7-Flash-ablation-study",
            "x/GLM-4.7-Flash-table-lora",
            "llama-3",
        ] {
            assert_eq!(trained_base_of(m), TrainedBase::Stock, "{m}");
        }
    }

    #[test]
    fn trained_base_reads_the_adapter_itself() {
        let tmp = std::env::temp_dir().join(format!("tulpa_test_base_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let d = tmp.join("pack");
        std::fs::create_dir_all(&d).unwrap();

        // nothing in the dir: a curated short is read through its repo id,
        // an unknown one through its own name
        assert_eq!(trained_base(&d, "lora-stolas"), TrainedBase::Abl);
        assert_eq!(trained_base(&d, "lora-rp"), TrainedBase::Stock);
        assert_eq!(trained_base(&d, "tulpa-stolas-glm-4-7-flash-abl"), TrainedBase::Abl);
        assert_eq!(trained_base(&d, "lora-fake"), TrainedBase::Stock);

        // the published pack shape: Modelfile FROM hf.co/…abliterated… + a README
        std::fs::write(
            d.join("Modelfile"),
            "# Stolas — a Tulpa Studio character.\nFROM hf.co/mradermacher/Huihui-GLM-4.7-Flash-abliterated-GGUF:Q4_K_M\nADAPTER ./stolas_t3_abl.gguf\n",
        )
        .unwrap();
        assert_eq!(trained_base(&d, "whatever"), TrainedBase::Abl);

        // a README's base_model line alone is enough for a bare .gguf repo
        std::fs::remove_file(d.join("Modelfile")).unwrap();
        std::fs::write(d.join("README.md"), "---\nlicense: mit\nbase_model: huihui-ai/Huihui-GLM-4.7-Flash-abliterated\n---\n# x\n").unwrap();
        assert_eq!(trained_base(&d, "whatever"), TrainedBase::Abl);

        // a peft dir wins: its adapter_config.json is the training record
        std::fs::write(
            d.join("adapter_config.json"),
            r#"{"base_model_name_or_path":"zai-org/GLM-4.7-Flash","r":16,"target_modules":["q_proj"]}"#,
        )
        .unwrap();
        assert_eq!(trained_base(&d, "lora-stolas"), TrainedBase::Stock);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn adapter_tags_split_on_their_prefix() {
        assert_eq!(split_adapter_tag("glm-4.7-flash-abl:stolas"), Some((TrainedBase::Abl, "stolas")));
        assert_eq!(split_adapter_tag("glm-4.7-flash:stolas"), Some((TrainedBase::Stock, "stolas")));
        assert_eq!(split_adapter_tag("glm-4.7-flash-abl:32k"), Some((TrainedBase::Abl, "32k")));
        // a full merge keeps the plain prefix, whatever it was built from
        assert_eq!(split_adapter_tag("glm-4.7-flash:abliterated"), Some((TrainedBase::Stock, "abliterated")));
        assert_eq!(split_adapter_tag("hf.co/a/b:Q4"), None);
        assert_eq!(split_adapter_tag("llama3:latest"), None);
        // the published packs install under the same name as the catalog installer
        assert_eq!(
            format!("{}{}", TrainedBase::Abl.prefix(), tag_name_for_short("lora-stolas")),
            "glm-4.7-flash-abl:stolas"
        );
        assert_eq!(
            format!("{}{}", TrainedBase::Abl.prefix(), tag_name_for_short("lora-diogenes")),
            "glm-4.7-flash-abl:diogenes"
        );
    }

    #[test]
    fn base_check_failure_names_what_to_do() {
        let missing = base_check_failure(TrainedBase::Abl, "Error: model not found\n");
        assert!(missing.contains("glm-4.7-flash-abl:32k is not in Ollama"), "{missing}");
        assert!(missing.contains("abliterated base"), "{missing}");
        // both ways to get it: in the app, and from a terminal
        assert!(missing.contains("MODELS"), "{missing}");
        assert!(missing.contains("python3 scripts/get_models.py install glm-4.7-flash-abliterated --ollama"), "{missing}");
        let stock = base_check_failure(TrainedBase::Stock, "Error: model not found");
        assert!(stock.contains("get_models.py install glm-4.7-flash --ollama"), "{stock}");
        // a stopped server is not a missing model
        let down = base_check_failure(TrainedBase::Abl, "Error: could not connect to ollama app, is it running?");
        assert!(down.starts_with("Ollama is not running"), "{down}");
        assert!(!down.contains("get_models"), "{down}");
    }

    #[test]
    fn blends_refuse_mixed_bases() {
        let ok = blend_validate(
            &["glm-4.7-flash-abl:stolas".into(), "glm-4.7-flash-abl:diogenes".into()],
            &[1.0, 0.5],
            "house",
        );
        assert!(ok.is_ok(), "{ok:?}");
        let mixed = blend_validate(
            &["glm-4.7-flash-abl:stolas".into(), "glm-4.7-flash:claudie".into()],
            &[1.0, 1.0],
            "mix",
        );
        assert!(mixed.unwrap_err().contains("same base"));
        let foreign = blend_validate(&["llama3:latest".into(), "glm-4.7-flash:rp".into()], &[1.0, 1.0], "x");
        assert!(foreign.unwrap_err().contains("not a glm-4.7-flash"));
        let abl_base = blend_validate(
            &["glm-4.7-flash-abl:32k".into(), "glm-4.7-flash-abl:stolas".into()],
            &[1.0, 1.0],
            "x",
        );
        assert!(abl_base.unwrap_err().contains("is the base"));
    }

    #[test]
    fn the_published_packs_are_in_the_manifest() {
        // so the app installs them under the same names as the catalog installer
        assert_eq!(manifest_short("Qalarc/tulpa-stolas-GLM-4.7-Flash-abl"), Some("lora-stolas"));
        assert_eq!(manifest_short("Qalarc/tulpa-diogenes-GLM-4.7-Flash-abl"), Some("lora-diogenes"));
        assert_eq!(compat_for("Qalarc/tulpa-stolas-GLM-4.7-Flash-abl").0, "ok");
    }

    /// The Modelfile an adapter install writes, for the published Stolas pack
    /// as the app reads it.
    #[test]
    fn an_install_writes_the_base_it_was_trained_on() {
        let base = trained_base(Path::new("/nonexistent"), "lora-stolas");
        assert_eq!(base, TrainedBase::Abl);
        let tag = format!("{}{}", base.prefix(), tag_name_for_short("lora-stolas"));
        let m = adapter_modelfile(base.base_tag(), Path::new("/w/hf_library/lora-stolas/stolas_t3_abl.gguf"));
        assert_eq!(tag, "glm-4.7-flash-abl:stolas");
        assert_eq!(
            m,
            "FROM glm-4.7-flash-abl:32k\nADAPTER /w/hf_library/lora-stolas/stolas_t3_abl.gguf\n"
        );
        // and a stock-trained adapter still lands on the stock base
        let m = adapter_modelfile(TrainedBase::Stock.base_tag(), Path::new("/w/x.gguf"));
        assert!(m.starts_with("FROM glm-4.7-flash:32k\n"));
    }

    /// The catalog the app ships can build both house base tags, and the
    /// default it would use is the one the MODELS page offers to pull.
    #[test]
    fn the_shipped_catalog_makes_both_house_tags() {
        let abl = base_sources(TrainedBase::Abl);
        assert!(!abl.is_empty(), "no catalog source for the abliterated base");
        assert_eq!(abl[0].default, Some(true), "the default comes first");
        let abl_from = abl[0].modelfile_from.clone().unwrap();
        assert_eq!(abl_from, "hf.co/mradermacher/Huihui-GLM-4.7-Flash-abliterated-GGUF:Q4_K_M");
        assert_eq!(abl[0].ollama_tag.as_deref(), Some("glm-4.7-flash-abl:32k"));
        let m = catalog_modelfile(&abl[0]);
        assert!(m.starts_with(&format!("FROM {abl_from}\nTEMPLATE \"")), "{m}");
        assert!(m.contains("PARAMETER num_ctx 32768\n"), "{m}");
        assert!(m.ends_with('\n') && !m.ends_with("\n\n"), "{m:?}");

        let stock = base_sources(TrainedBase::Stock);
        assert_eq!(stock[0].modelfile_from.as_deref(), Some("glm-4.7-flash"));
        assert_eq!(stock[0].ollama_tag.as_deref(), Some("glm-4.7-flash:32k"));
        let m = catalog_modelfile(&stock[0]);
        assert!(m.starts_with("FROM glm-4.7-flash\nPARAMETER "), "{m}");

        // the MODELS catalog card pulls exactly the default the app would use
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains(&format!("pull: \"{abl_from}\"")), "MODELS does not offer {abl_from}");
    }

    /// End to end against a stand-in `ollama`: a downloaded GGUF pack whose
    /// Modelfile names the abliterated base installs on that base, under that
    /// base's prefix, with the right Modelfile handed to `ollama create`; the
    /// house base tag is made by the app from the base MODELS pulls; and the
    /// install refuses, naming the fix, while no form of that base is there.
    #[cfg(unix)]
    #[test]
    fn gguf_install_runs_against_a_stand_in_ollama() {
        use std::ffi::OsString;
        use std::os::unix::fs::PermissionsExt;
        let _env = crate::paths::tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let tmp = std::env::temp_dir().join(format!("tulpa_e2e_install_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let pack = tmp.join("models/hf_library/lora-fake");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join("fake_t3_abl.gguf"), "x".repeat(2048)).unwrap();
        std::fs::write(
            pack.join("Modelfile"),
            "# a Tulpa Studio character pack.\nFROM hf.co/x/Huihui-GLM-4.7-Flash-abliterated-GGUF:Q4_K_M\nADAPTER ./fake_t3_abl.gguf\n",
        )
        .unwrap();

        // the stand-in: `show` succeeds for any tag listed in base_present;
        // `create` adds its tag to that list, records its arguments, and
        // copies the Modelfile it was given
        let bin = tmp.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let stand_in = bin.join("ollama");
        std::fs::write(
            &stand_in,
            format!(
                r#"#!/bin/sh
echo "$*" >> "{calls}"
case "$1" in
  show) if grep -qx -- "$2" "{present}" 2>&1; then exit 0; fi; echo "Error: model not found" >&2; exit 1 ;;
  create) shift; echo "$1" >> "{present}"; shift; while [ $# -gt 0 ]; do if [ "$1" = "-f" ]; then cp "$2" "{copy}"; fi; shift; done; exit 0 ;;
esac
exit 0
"#,
                calls = tmp.join("calls").display(),
                present = tmp.join("base_present").display(),
                copy = tmp.join("modelfile_given").display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();

        // point the app at the stand-in and the throwaway workspace — and put
        // everything back whatever happens
        struct Restore(Option<OsString>, Option<OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(p) => std::env::set_var("PATH", p),
                    None => std::env::remove_var("PATH"),
                }
                match &self.1 {
                    Some(p) => std::env::set_var("TULPA_WEIGHTS_HOME", p),
                    None => std::env::remove_var("TULPA_WEIGHTS_HOME"),
                }
            }
        }
        let _restore = Restore(std::env::var_os("PATH"), std::env::var_os("TULPA_WEIGHTS_HOME"));
        let mut path = vec![bin.clone()];
        path.extend(std::env::split_paths(&_restore.0.as_deref().unwrap_or_default()));
        std::env::set_var("PATH", std::env::join_paths(path).unwrap());
        std::env::set_var("TULPA_WEIGHTS_HOME", &tmp);

        // the base is not in (stand-in) Ollama: refused, with the way out
        std::fs::write(tmp.join("base_present"), "glm-4.7-flash:32k").unwrap();
        let err = hf_install_gguf("lora-fake".into()).unwrap_err();
        assert!(err.contains("glm-4.7-flash-abl:32k is not in Ollama"), "{err}");
        assert!(err.contains("get_models.py install glm-4.7-flash-abliterated --ollama"), "{err}");
        assert!(!tmp.join("Modelfile.tulpa_lora-fake").exists(), "nothing written on refusal");

        // the base MODELS pulls — under its hf.co name, no house tag yet: the
        // app makes the house tag from it, then installs on it
        let models_name = "hf.co/mradermacher/Huihui-GLM-4.7-Flash-abliterated-GGUF:Q4_K_M";
        std::fs::write(tmp.join("base_present"), format!("glm-4.7-flash:32k\n{models_name}\n")).unwrap();
        let v = hf_install_gguf("lora-fake".into()).expect("install");
        assert_eq!(v["tag"], "glm-4.7-flash-abl:fake");
        assert!(
            v["note"].as_str().unwrap().contains(&format!("the app made the base tag from {models_name}")),
            "{v}"
        );
        let base_mf = tmp.join("Modelfile.tulpa_base_glm-4.7-flash-abl-32k");
        let base_mf_text = std::fs::read_to_string(&base_mf).unwrap();
        assert!(base_mf_text.starts_with(&format!("FROM {models_name}\nTEMPLATE \"")), "{base_mf_text:?}");
        assert!(base_mf_text.contains("PARAMETER num_ctx 32768\n"), "{base_mf_text:?}");
        let calls = std::fs::read_to_string(tmp.join("calls")).unwrap();
        assert!(calls.contains(&format!("create glm-4.7-flash-abl:32k -f {}", base_mf.display())), "{calls}");

        // the house tag is there: installed on it, under its prefix
        std::fs::write(tmp.join("base_present"), "glm-4.7-flash-abl:32k").unwrap();
        let v = hf_install_gguf("lora-fake".into()).expect("install");
        assert_eq!(v["tag"], "glm-4.7-flash-abl:fake");
        assert_eq!(v["base_tag"], "glm-4.7-flash-abl:32k");
        let written = std::fs::read_to_string(tmp.join("Modelfile.tulpa_lora-fake")).unwrap();
        assert_eq!(
            written,
            format!("FROM glm-4.7-flash-abl:32k\nADAPTER {}\n", pack.join("fake_t3_abl.gguf").display())
        );
        // ollama create was given exactly that file
        let given = std::fs::read_to_string(tmp.join("modelfile_given")).unwrap();
        assert_eq!(given, written);
        let calls = std::fs::read_to_string(tmp.join("calls")).unwrap();
        assert!(calls.contains(&format!("create glm-4.7-flash-abl:fake -f {}", tmp.join("Modelfile.tulpa_lora-fake").display())), "{calls}");
        assert!(calls.contains("show glm-4.7-flash-abl:32k"), "{calls}");
        // and the UI's poll reads the outcome the usual way
        let st = job_status_inner("lora-fake");
        assert_eq!((st.state.as_str(), st.tag.as_str()), ("ok", "glm-4.7-flash-abl:fake"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The job scripts' shell check answers before anything is written:
    /// ready on Linux, and the way out named on macOS (no setsid) and
    /// Windows (no bash). It touches no workspace.
    #[test]
    fn job_scripts_check_their_shell_first() {
        let r = job_shell_ready();
        if cfg!(target_os = "linux") {
            r.expect("Linux has bash, setsid and nohup");
        } else {
            let err = r.expect_err("this system lacks the job shell");
            assert!(err.contains("needs bash, setsid and nohup"), "{err}");
            assert!(err.contains("get_models.py install"), "{err}");
        }
    }

    #[test]
    fn job_scripts_never_kill() {
        // every generated script family: no signal commands, ever
        let hdr = job_script_header("x-job");
        assert!(!hdr.contains("kill"));
        let a = format!(
            r#"{header}
DIR=x; OUT=x; TAG=x
PYTHONNOUSERSITE=1 "$BASE/venv/bin/python" x >> "$JOBS/$JOB.log" 2>&1 || fail "convert"
"#,
            header = hdr
        );
        assert!(!a.contains("pkill") && !a.contains("kill -"));
    }

    // ---- blend validation ----

    #[test]
    fn blend_validate_rules() {
        let t = vec!["glm-4.7-flash:rp".to_string(), "glm-4.7-flash:claudie".to_string()];
        assert!(blend_validate(&t, &[1.0, 1.0], "rp-claudie").is_ok());
        assert!(blend_validate(&t, &[1.0, 1.0], "Bad Name").is_err());
        assert!(blend_validate(&t, &[1.0], "x").is_err()); // count mismatch
        assert!(blend_validate(&t, &[1.2, 1.0], "x").is_err()); // weight range
        let one = vec!["glm-4.7-flash:rp".to_string()];
        assert!(blend_validate(&one, &[1.0], "x").is_err()); // needs 2-3
        let base = vec!["glm-4.7-flash:32k".to_string(), "glm-4.7-flash:rp".to_string()];
        assert!(blend_validate(&base, &[1.0, 1.0], "x").is_err()); // base rejected
        let other = vec!["qwen3.8:32k".to_string(), "glm-4.7-flash:rp".to_string()];
        assert!(blend_validate(&other, &[1.0, 1.0], "x").is_err()); // wrong family
    }

    // ---- job status file parsing ----

    #[test]
    fn job_status_parses_states() {
        let tmp = std::env::temp_dir().join(format!("tulpa_jobs_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("ok-job.status"), "ok:glm-4.7-flash:rp\n").unwrap();
        std::fs::write(tmp.join("bad-job.status"), "failed:convert boom\n").unwrap();
        std::fs::write(tmp.join("run-job.status"), "running\n").unwrap();
        std::fs::write(tmp.join("run-job.log"), "step 1\nstep 2\n").unwrap();

        let st = read_status_from(&tmp, "ok-job");
        assert_eq!((st.state.as_str(), st.tag.as_str()), ("ok", "glm-4.7-flash:rp"));
        let st = read_status_from(&tmp, "bad-job");
        assert_eq!(st.state, "failed");
        assert_eq!(st.reason, "convert boom");
        let st = read_status_from(&tmp, "run-job");
        assert_eq!(st.state, "running");
        assert_eq!(st.log_tail, "step 1\nstep 2");
        let st = read_status_from(&tmp, "nope-job");
        assert_eq!(st.state, "none");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// test seam: job_status_inner hardcodes the real JOBS_DIR; parse from a
    /// given dir instead (same logic, exercised through a closure).
    fn read_status_from(dir: &Path, job: &str) -> JobStatus {
        let raw = std::fs::read_to_string(dir.join(format!("{job}.status"))).unwrap_or_default();
        let log_tail = read_tail(&dir.join(format!("{job}.log")), 600);
        let first = raw.lines().next().unwrap_or("").trim().to_string();
        let mut js = JobStatus {
            job: job.into(),
            state: "none".into(),
            tag: String::new(),
            reason: String::new(),
            log_tail,
        };
        if let Some(tag) = first.strip_prefix("ok:") {
            js.state = "ok".into();
            js.tag = tag.into();
        } else if let Some(reason) = first.strip_prefix("failed:") {
            js.state = "failed".into();
            js.reason = reason.into();
        } else if first == "running" {
            js.state = "running".into();
        }
        js
    }

    // ---- manifest sanity ----

    #[test]
    fn manifest_shorts_all_valid_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for (repo, short) in MANIFEST {
            assert!(valid_repo(repo), "bad repo {repo}");
            assert!(valid_slug(short), "bad short {short}");
            assert!(seen.insert(*short), "duplicate short {short}");
        }
        assert_eq!(manifest_short("claudieshannon/GLM-4.7-Flash-Claudie-LoRA-GGUF"), Some("lora-claudie-gguf"));
        assert_eq!(manifest_short("nobody/unknown-repo"), None);
    }

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(55_628_232), "53.1 MB"); // 53.05 MiB rounds up
    }
}
