//
// Tulpa Studio — Rust command layer (Tauri v2).
//
// Pattern lifted 1:1 from the sibling StyleBench app: every HTTP call is
// proxied through Rust so the webview never fights CORS.
//
// Every filesystem location resolves at RUNTIME through paths.rs — nothing is
// pinned to one machine. See AGENTS.md for the env vars.
//
//   get_tags()                      GET  <TULPA_OLLAMA_URL>/api/tags
//                                   -> Vec<String> of model tags
//   ollama_chat(model, messages,
//               think, num_predict,
//               seed)               POST /api/chat (full message history)
//                                   -> assistant message content
//                                   ("stream": false; "think": false — retried
//                                    without "think" on a 400 mentioning think)
//   genmedia_get(path)              GET  <TULPA_MEDIA_STUDIO_URL>{path} -> body
//   genmedia_post_form(path, body)  POST {base}{path} urlencoded     -> body
//   save_image_url(url, dest_dir)   download a genmedia /outputs/... image to
//                                   dest_dir/scene_<UTCts>.png -> local path
//   load_presets_file()             read presets.json -> Option<String>
//   save_shelf_export(content)      write shelf_exports/shelf_<ts>.md -> path
//   app_version()                   -> the running package version (from
//                                   tauri.conf.json, synced from the CHANGELOG
//                                   by build.rs — SETTINGS → TECH STACK)
//   open_path(path)                 xdg-open a file (WIKI link-out fallback —
//                                   primary path is the opener plugin, scope in
//                                   capabilities/default.json) -> path | error
//   open_external(url)              https link in the system browser; hosts are
//                                   allow-listed (goetica.ai, github.com/qalarc)
//   mem_available()                 /proc/meminfo MemAvailable -> GiB (f64),
//                                   v0.2.2 statusline "SYS RAM" badge (red <
//                                   10 GiB — explains trainer-starved machine)
//   train_running()                 -> bool — pgrep 'llamafactory-cli train'
//                                   (v0.3.0 gate for the FOUNDRY poll loop)
//   read_doc(name)                  -> docs/<name>.md contents (strictly
//                                   path-validated; v0.3.0 publishable docs)
//   set_title_ram(gb)               -> sets window title "Tulpa Studio — SYS
//                                   NGB free" (v0.3.0, launch + 60s probe)
//
// ▚ THE FOUNDRY commands live in foundry.rs (datasets scan, busy probe,
//   yaml writer + detached launch, train-log tail + loss series, clean stop).
// ▚ DATASET COMPOSER commands live in composer.rs, v0.2.2: composer_browse /
//   composer_ingest / composer_remove / composer_finalize — drop loose text
//   components into datasets/<name>/, merge pairs -> pairs_alpaca.jsonl and
//   register it for the TRAIN dropdown (foundry_datasets finds it).
// ▚ v0.3.4 ADAPTER LIBRARY + BLEND LAB commands live in shelf.rs:
//   hf_local_library / hf_search / hf_download / hf_install_adapter /
//   hf_install_gguf / hf_tag_from_merge / hf_job_status / blend_create /
//   open_url — SHELF "GET MORE" + "BLEND LAB" panels.
//
// ▚ ZONES: A persona panel · B multi-gen conversation · C auto background.

pub mod composer;
pub mod compare;
pub mod foundry;
pub mod gates;
pub mod memory;
pub mod modelspec;
pub mod paths;
pub mod raise;
pub mod shelf;
pub mod zai;
// ▚ v0.4.2 — the RUNPOD card reconciled with engine v3 (gist transport, no
//   HuggingFace): runpod.rs (key file 0600, dataset/config scans, gated
//   launch of scripts/runpod_train.py, v3 deploy chain from
//   saves/<v>/adapter.tar.gz, cloud job status + runner log tail).
pub mod runpod;

use serde::Deserialize;
use tauri::Manager;
use std::time::Duration;


fn ollama_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("failed to build http client: {e}"))
}

fn bridge_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("failed to build http client: {e}"))
}

fn download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| format!("failed to build http client: {e}"))
}

fn truncate_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

// ---------------- get_tags ----------------

#[derive(Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    name: String,
}

/// Fetch model tags from Ollama: GET /api/tags -> models[].name
#[tauri::command]
async fn get_tags() -> Result<Vec<String>, String> {
    let client = ollama_client()?;
    let resp = client
        .get(format!("{}/api/tags", crate::paths::ollama_base()))
        .send()
        .await
        .map_err(|e| format!("Ollama not running? cannot reach {} ({e})", crate::paths::ollama_base()))?;
    let tags: TagsResponse = resp
        .json()
        .await
        .map_err(|e| format!("unexpected /api/tags payload: {e}"))?;
    Ok(tags.models.into_iter().map(|m| m.name).collect())
}

// ---------------- ollama_chat (full history) ----------------

#[derive(Deserialize, Clone)]
struct ChatMsg {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatResponseMessage {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    message: ChatResponseMessage,
}

fn parse_chat_body(body: &str) -> Result<String, String> {
    let parsed: ChatResponse = serde_json::from_str(body)
        .map_err(|e| format!("unexpected /api/chat payload: {e}"))?;
    Ok(parsed.message.content)
}

/// POST /api/chat with {"model","messages",[...history],"stream":false,
/// "keep_alive":0,"think":false} plus optional sampling options (num_predict =
/// max tokens, seed for deterministic-diverse multi-gen variants). keep_alive
/// 0 (v0.3.1) means the model never sits in RAM after the reply. If the
/// request fails with a 400 whose body mentions "think" (older ollama /
/// models without thinking support), retry once WITHOUT the "think" field
/// (keep_alive stays). Returns the assistant message content.
#[tauri::command]
async fn ollama_chat(
    model: String,
    messages: Vec<ChatMsg>,
    think: Option<bool>,
    num_predict: Option<u32>,
    seed: Option<i64>,
    // v0.4.15: batch callers (response library) pass "30m" so one load serves
    // the whole batch — default stays 0 (bench hygiene: unload per reply)
    keep_alive: Option<serde_json::Value>,
) -> Result<String, String> {
    let client = ollama_client()?;
    let url = format!("{}/api/chat", crate::paths::ollama_base());

    let msgs_json = |msgs: &[ChatMsg]| -> Vec<serde_json::Value> {
        msgs.iter()
            .map(|m| serde_json::json!({ "role": m.role, "content": m.content }))
            .collect()
    };

    // Payload builder — called once per attempt so values aren't moved.
    let build_payload = |include_think: bool| {
        let mut payload = serde_json::json!({
            "model": model,
            "messages": msgs_json(&messages),
            "stream": false,
        });
        // v0.3.1 ollama hygiene: keep_alive 0 on EVERY /api/chat (BENCH
        // variants, SHELF grids, scene-JSON calls — they all funnel through
        // this builder) so models unload the moment a reply lands instead of
        // pinning their RAM for the 2h default. The think:false 400-fallback
        // retry rebuilds via this same closure, so the field survives there.
        // v0.4.15: batch callers override with keep_alive "30m" (one load
        // serves a whole library batch; the runner unloads explicitly after).
        payload["keep_alive"] = keep_alive.clone().unwrap_or(serde_json::json!(0));
        let mut options = serde_json::Map::new();
        if let Some(np) = num_predict {
            options.insert("num_predict".into(), serde_json::json!(np));
        }
        if let Some(s) = seed {
            options.insert("seed".into(), serde_json::json!(s));
        }
        if !options.is_empty() {
            payload["options"] = serde_json::Value::Object(options);
        }
        if include_think {
            payload["think"] = serde_json::json!(false);
        }
        payload
    };

    let want_think = think.unwrap_or(false);
    let resp = client
        .post(&url)
        .json(&build_payload(want_think))
        .send()
        .await
        .map_err(|e| format!("request to Ollama failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();

    if status.as_u16() == 400 && body.to_lowercase().contains("think") {
        // Retry without the "think" field.
        let resp2 = client
            .post(&url)
            .json(&build_payload(false))
            .send()
            .await
            .map_err(|e| format!("retry request to Ollama failed: {e}"))?;
        let status2 = resp2.status();
        let body2 = resp2.text().await.unwrap_or_default();
        if !status2.is_success() {
            return Err(format!(
                "HTTP {} from Ollama: {}",
                status2,
                truncate_chars(&body2, 300)
            ));
        }
        return parse_chat_body(&body2);
    }

    if !status.is_success() {
        return Err(format!(
            "HTTP {} from Ollama: {}",
            status,
            truncate_chars(&body, 300)
        ));
    }
    parse_chat_body(&body)
}

// ---------------- genmedia bridge (media studio HTTP proxy) ----------------

/// Only studio-API paths ("/api/..." or "/outputs/...") may be proxied — the
/// base is pinned so this command can never be pointed at arbitrary hosts.
fn bridge_url(path: &str) -> Result<String, String> {
    if !path.starts_with('/') || path.starts_with("//") || path.contains("..") {
        return Err(format!("invalid bridge path: {path:?}"));
    }
    Ok(format!("{}{}", paths::media_studio_base(), path))
}

/// GET <media studio>{path} — e.g. /api/status, /api/characters,
/// /api/job/{id}. Returns the raw body so the frontend can JSON.parse it.
#[tauri::command]
async fn genmedia_get(path: String) -> Result<String, String> {
    let url = bridge_url(&path)?;
    let client = bridge_client()?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("genmedia unreachable: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "HTTP {} from genmedia: {}",
            status,
            truncate_chars(&body, 300)
        ));
    }
    Ok(body)
}

/// POST <media studio>{path} with an application/x-www-form-urlencoded body
/// (pre-encoded by the caller) — e.g. /api/generate_image. Returns the raw
/// body (the submitted job record) for the frontend to parse.
#[tauri::command]
async fn genmedia_post_form(path: String, body: String) -> Result<String, String> {
    let url = bridge_url(&path)?;
    let client = bridge_client()?;
    let resp = client
        .post(&url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("genmedia unreachable: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "HTTP {} from genmedia: {}",
            status,
            truncate_chars(&text, 300)
        ));
    }
    Ok(text)
}

// ---------------- save_image_url ----------------

/// Download a genmedia image (absolute http(s) URL or "/outputs/..." relative
/// path) into `dest_dir` (default: the app's scenes/ dir) as
/// scene_<UTC yyyymmdd_hhmmss_mmm>.<ext>, creating the directory if needed.
/// Returns the full local path so the strip keeps working when the studio is
/// restarted (outputs persist on disk in the app, not in the studio).
#[tauri::command]
async fn save_image_url(url: String, dest_dir: String) -> Result<String, String> {
    // Resolve relative studio paths against the pinned base.
    let absolute = if url.starts_with("http://") || url.starts_with("https://") {
        url.clone()
    } else {
        bridge_url(&url)?
    };

    // Guard: only downloads from the local media studio are allowed.
    let allowed_prefixes = [
        format!("{}/", paths::media_studio_base()),
        "http://127.0.0.1:".to_string(),
        "http://localhost:".to_string(),
    ];
    if !allowed_prefixes.iter().any(|p| absolute.starts_with(p)) {
        return Err(format!("refusing to download non-local url: {absolute}"));
    }

    let dir = if dest_dir.trim().is_empty() {
        paths::app_home().join("scenes")
    } else {
        std::path::PathBuf::from(dest_dir)
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;

    // Extension from the URL path (sanitised), defaulting to png.
    let ext = absolute
        .split('?')
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .rsplit_once('.')
        .map(|(_, e)| {
            let e = e.to_ascii_lowercase();
            let clean: String = e.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            if (1..=4).contains(&clean.len()) {
                clean
            } else {
                "png".to_string()
            }
        })
        .unwrap_or_else(|| "png".to_string());

    let path = dir.join(format!("scene_{}.{}", timestamp_utc_ms(), ext));

    let client = download_client()?;
    let resp = client
        .get(&absolute)
        .send()
        .await
        .map_err(|e| format!("download failed ({absolute}): {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {} downloading {absolute}", status));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("download body failed ({absolute}): {e}"))?;
    if bytes.is_empty() {
        return Err(format!("empty download: {absolute}"));
    }
    std::fs::write(&path, &bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

// ---------------- load_presets_file ----------------

/// Read the persona presets: the shared `presets.json` in the Tulpa engine
/// workspace first, then the app's own copy (`TULPA_HOME/presets.json`), then
/// the UI's embedded defaults. Returns None when nothing is readable.
#[tauri::command]
fn load_presets_file() -> Option<String> {
    let shared = paths::weights_home().join("presets.json");
    if let Ok(s) = std::fs::read_to_string(&shared) {
        return Some(s);
    }
    std::fs::read_to_string(paths::app_home().join("presets.json")).ok()
}

// ---------------- save_shelf_export (SHELF tab [ SAVE GRID ]) ----------------

/// Write a review-grade markdown grid dump to
/// <app>/shelf_exports/shelf_<UTCts>.md (dir created on demand). Returns the
/// full path for the status line.
#[tauri::command]
fn save_shelf_export(content: String) -> Result<String, String> {
    let dir = exports_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join(format!("shelf_{}.md", timestamp_utc_ms()));
    std::fs::write(&path, content).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

// --------- v0.4.7 ▚ COMPARISON LIBRARY — every output, saved + reviewable ------
// shelf_exports/ is the library: [ SAVE GRID ] writes there, every compare run
// auto-saves there, and scripts/bench_compare.py + refusal probes land there.
// These two commands give the SHELF tab a review surface: list the reports
// (title = first `# ` line, newest first) and read one back for rendering.
// Name validation mirrors read_doc — basename only, no traversal.

#[derive(serde::Serialize)]
struct ExportEntry {
    file: String,
    title: String,
    mtime: u64, // unix seconds, for sorting + display
    size: u64,
}

fn exports_dir() -> std::path::PathBuf {
    paths::app_home().join("shelf_exports")
}

#[tauri::command]
fn exports_list() -> Result<Vec<ExportEntry>, String> {
    let dir = exports_dir();
    let mut out = Vec::new();
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.ends_with(".md") {
            continue; // json machine copies stay out of the review list
        }
        let meta = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let title = std::fs::read_to_string(e.path())
            .ok()
            .and_then(|t| {
                t.lines()
                    .find(|l| l.starts_with("# "))
                    .map(|l| l.trim_start_matches("# ").trim().to_string())
            })
            .unwrap_or_else(|| name.clone());
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push(ExportEntry {
            file: name,
            title,
            mtime,
            size: meta.len(),
        });
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime)); // newest first
    Ok(out)
}

#[tauri::command]
fn exports_read(name: String) -> Result<String, String> {
    // same strictness as read_doc_from: bare filename, no traversal, .md only
    let valid = !name.is_empty()
        && name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        && name.ends_with(".md")
        && !name.contains("..");
    if !valid {
        return Err(format!("invalid export name: {name:?}"));
    }
    std::fs::read_to_string(exports_dir().join(&name))
        .map_err(|e| format!("cannot read shelf_exports/{name}: {e}"))
}

// v0.4.8: the newest scripts/bench_compare.py sweep (shelf_exports/bench_*.json)
// feeds the MODELS ▚ BASE DECISION strip — CLI benches and in-app compare runs
// become one measurement pool (per-tag newest wins, merged UI-side).
#[derive(serde::Serialize)]
struct BenchRow {
    tag: String,
    decode_tps: Option<f64>,
    prefill_tps: Option<f64>,
    load_s: Option<f64>,
    when: u64, // file mtime, unix seconds
}

#[tauri::command]
fn bench_latest() -> Result<Vec<BenchRow>, String> {
    let dir = exports_dir();
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut newest: Option<(std::path::PathBuf, u64)> = None;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !(name.starts_with("bench_") && name.ends_with(".json")) {
            continue;
        }
        let mtime = e
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if newest.as_ref().map(|(_, t)| mtime > *t).unwrap_or(true) {
            newest = Some((e.path(), mtime));
        }
    }
    let (path, when) = match newest {
        Some(v) => v,
        None => return Ok(vec![]), // no CLI bench yet — in-app runs still feed the strip
    };
    let v: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| format!("cannot parse {}", path.display()))?;
    let empty = vec![];
    let rows = v["rows"].as_array().unwrap_or(&empty);
    Ok(rows
        .iter()
        .filter_map(|r| {
            let tag = r["tag"].as_str()?.to_string();
            if r.get("error").is_some() {
                return None; // failed rows carry no measurement
            }
            Some(BenchRow {
                tag,
                decode_tps: r["decode_tps"].as_f64(),
                prefill_tps: r["prefill_tps"].as_f64(),
                load_s: r["load_s"].as_f64(),
                when,
            })
        })
        .collect())
}

#[cfg(test)]
mod exports_tests {
    use super::*;

    #[test]
    fn export_names_validated() {
        // good: bare .md filenames — exists (Ok) or not (a READ error, never
        // a validation error)
        for ok in ["bench_20260917_000624.md", "shelf_123.md", "probe_refusal-1.md"] {
            match exports_read(ok.into()) {
                Ok(_) => {}
                Err(e) => assert!(
                    !e.starts_with("invalid export name"),
                    "{ok} should pass validation, got: {e}"
                ),
            }
        }
        // bad: traversal, empty, non-md, leading dot, absolute paths
        for bad in [
            "", "..", "../secrets.md", "/etc/passwd", "a/../b.md", ".hidden.md",
            "no_ext", "weird$.md", "sp ace.md",
        ] {
            assert!(exports_read(bad.into()).unwrap_err().starts_with("invalid export name"), "{bad:?} must be rejected");
        }
    }
}

// ---------------- app_version / open_path (SETTINGS tab, v0.2.1) ----------------

/// App version baked from tauri.conf.json at build time — the SETTINGS →
/// TECH STACK panel reads it live so the table never drifts from the config.
#[tauri::command]
fn app_version(app: tauri::AppHandle) -> String {
    app.package_info().version.to_string()
}

/// v0.4.54: the media-studio endpoint, so the UI resolves image URLs against
/// the same base the Rust proxy uses (TULPA_MEDIA_STUDIO_URL).
#[tauri::command]
fn media_studio_base() -> String {
    paths::media_studio_base()
}

/// xdg-open fallback for the SETTINGS → WIKI link-outs. Primary path is the
/// opener PLUGIN (`window.__TAURI__.opener.openPath`, permission granted in
/// capabilities/default.json); this command is the belt-and-braces route if
/// the plugin API is denied or absent. Only opens paths that exist.
#[tauri::command]
fn open_path(path: String) -> Result<String, String> {
    let p = std::path::Path::new(&path);
    if !p.is_absolute() {
        return Err(format!("refusing to open non-absolute path: {path}"));
    }
    if !p.exists() {
        return Err(format!("not found: {path}"));
    }
    std::process::Command::new("xdg-open")
        .arg(&path)
        .spawn()
        .map_err(|e| format!("xdg-open failed for {path}: {e}"))?;
    Ok(path)
}

// ---------------- mem_available (v0.2.2 SYS RAM statusline) ----------------

/// Read MemAvailable from /proc/meminfo, return it in GiB. Lets the UI show
/// why things feel sluggish while a ~70GB training job holds the machine —
/// the statusline turns the value red below 10 GiB.
#[tauri::command]
fn mem_available() -> Result<f64, String> {
    read_mem_available_gib()
}

fn read_mem_available_gib() -> Result<f64, String> {
    let s = std::fs::read_to_string("/proc/meminfo")
        .map_err(|e| format!("cannot read /proc/meminfo: {e}"))?;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            let kb: f64 = rest
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .map_err(|e| format!("bad MemAvailable value: {e}"))?;
            return Ok(kb * 1024.0 / 1_073_741_824.0);
        }
    }
    Err("MemAvailable line not found in /proc/meminfo".into())
}

#[cfg(test)]
mod mem_tests {
    // /proc/meminfo exists on Linux only
    #[cfg(target_os = "linux")]
    #[test]
    fn mem_available_sane_on_linux() {
        let gb = super::read_mem_available_gib().expect("read MemAvailable");
        assert!(gb > 0.0 && gb < 2048.0, "implausible available RAM: {gb}");
    }
}

// ---------------- read_doc (v0.3.0 publishable docs) ----------------

/// Where the repo's docs/ directory lives at runtime. Resolution order:
/// `$TULPA_DOCS_DIR` (explicit override) → nearest ancestor of the running
/// executable that contains docs/HOWTO.md (covers target/release AND the
/// cargo test binaries under target/release/deps) → ./docs relative to the
/// cwd → `<app>/docs`. When none of those exists — an installed AppImage or
/// .deb — `read_doc` falls back to the copy embedded at build time, so the
/// docs travel with the binary and the checkout stays editable without a
/// rebuild.
fn docs_dir() -> std::path::PathBuf {
    if let Ok(d) = std::env::var("TULPA_DOCS_DIR") {
        return std::path::PathBuf::from(d);
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1) {
            if anc.join("docs/HOWTO.md").is_file() {
                return anc.join("docs");
            }
        }
    }
    let cwd_docs = std::env::current_dir()
        .unwrap_or_default()
        .join("docs");
    if cwd_docs.join("HOWTO.md").is_file() {
        return cwd_docs;
    }
    paths::app_home().join("docs")
}

/// The publishable docs, embedded at build time. Only reached when no
/// docs/ directory is on disk (an installed build).
fn embedded_doc(name: &str) -> Option<&'static str> {
    match name {
        "HOWTO" => Some(include_str!("../../docs/HOWTO.md")),
        "WIKI" => Some(include_str!("../../docs/WIKI.md")),
        "TECH_STACK" => Some(include_str!("../../docs/TECH_STACK.md")),
        "CHANGELOG" => Some(include_str!("../../docs/CHANGELOG.md")),
        _ => None,
    }
}

/// Strict doc-name validation + read: `[A-Za-z0-9_-]{1,64}` only — no
/// separators, no dots, so "name traversal" is impossible by construction.
fn read_doc_from(dir: &std::path::Path, name: &str) -> Result<String, String> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid {
        return Err(format!("invalid doc name: {name:?}"));
    }
    std::fs::read_to_string(dir.join(format!("{name}.md")))
        .map_err(|e| format!("cannot read docs/{name}.md: {e}"))
}

/// Read docs/<name>.md (HOWTO | WIKI | TECH_STACK | CHANGELOG) for the
/// markdown-rendered SETTINGS panels. All user-facing content is data in
/// docs/, not code. A checkout on disk wins; an installed build reads the
/// copy embedded at build time.
#[tauri::command]
fn read_doc(name: String) -> Result<String, String> {
    match read_doc_from(&docs_dir(), &name) {
        Ok(s) => Ok(s),
        Err(e) => embedded_doc(&name)
            .map(str::to_string)
            .ok_or(e),
    }
}

#[cfg(test)]
mod doc_tests {
    use super::*;

    #[test]
    fn read_doc_rejects_traversal_and_weird_names() {
        let dir = std::path::Path::new("docs");
        assert!(read_doc_from(dir, "../Cargo.toml").is_err());
        assert!(read_doc_from(dir, "..").is_err());
        assert!(read_doc_from(dir, "a/b").is_err());
        assert!(read_doc_from(dir, "a\\b").is_err());
        assert!(read_doc_from(dir, "").is_err());
        assert!(read_doc_from(dir, ".hidden").is_err());
        assert!(read_doc_from(dir, "HOWTO.md").is_err()); // no extension doubling
        assert!(read_doc_from(dir, &"x".repeat(65)).is_err());
    }

    #[test]
    fn shipped_docs_present_and_nonempty() {
        for n in ["HOWTO", "WIKI", "TECH_STACK", "CHANGELOG"] {
            let s = read_doc_from(&docs_dir(), n)
                .unwrap_or_else(|e| panic!("docs/{n}.md unreadable via {:?}: {e}", docs_dir()));
            assert!(s.len() > 40, "docs/{n}.md suspiciously short");
        }
    }

    #[test]
    fn tech_stack_carries_version_placeholder() {
        let s = read_doc_from(&docs_dir(), "TECH_STACK").expect("TECH_STACK");
        assert!(s.contains("{{VERSION}}"), "TECH_STACK.md lost its {{VERSION}} placeholder");
    }

    #[test]
    fn every_settings_doc_is_embedded_for_installed_builds() {
        for n in ["HOWTO", "WIKI", "TECH_STACK", "CHANGELOG"] {
            let e = embedded_doc(n).unwrap_or_else(|| panic!("{n} is not embedded — an installed build would show an empty panel"));
            assert!(e.len() > 40, "embedded {n} suspiciously short");
        }
        assert!(embedded_doc("ROADMAP").is_none(), "unknown docs stay unknown");
    }

    #[test]
    fn read_doc_falls_back_to_the_embedded_copy() {
        // point docs_dir at an empty dir: the embedded copy must answer
        let empty = std::env::temp_dir().join(format!("tulpa_no_docs_{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let s = read_doc_from(&empty, "HOWTO").unwrap_err();
        assert!(s.contains("cannot read"), "{s}");
        let _ = std::fs::remove_dir_all(&empty);
    }
}

// ---------------- set_title_ram (v0.3.0 dynamic window title) ----------------

/// "Tulpa Studio v0.4.54 — SYS 4GB free" — clamped at 0, rounded to whole GB.
/// The version is the RUNNING app's package version (the one build.rs syncs
/// from the CHANGELOG), passed in by the caller — never a compile-time
/// constant, so the title cannot drift from the number the SETTINGS panel
/// and the bundle both report.
fn window_title_for_ram(version: &str, gb: f64) -> String {
    format!(
        "Tulpa Studio v{version} — SYS {}GB free",
        gb.max(0.0).round() as u64
    )
}

/// Hosts `open_external` will open. The goetica.ai platform, the Qalarc
/// GitHub, and Hugging Face (the model and character pages) — nothing else.
const EXTERNAL_HOSTS: &[&str] = &[
    "goetica.ai",
    "www.goetica.ai",
    "chat.goetica.ai",
    "github.com",
    "huggingface.co",
];

/// Opens an https URL in the system browser. Strict allow-list: this is the
/// one command the UI uses for outbound links, and on GitHub only the Qalarc
/// org — the webview cannot turn it into a general "open whatever" primitive.
#[tauri::command]
fn open_external(url: String) -> Result<String, String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("not an absolute url: {url}"))?;
    if scheme != "https" {
        return Err(format!("refusing non-https url: {url}"));
    }
    if url.contains("..") || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("refusing odd url: {url}"));
    }
    let host = rest.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
    let on_qalarc_github = host == "github.com" && rest.starts_with("github.com/qalarc/");
    if !EXTERNAL_HOSTS.contains(&host) || (host == "github.com" && !on_qalarc_github) {
        return Err(format!("host not allowed: {host:?}"));
    }
    open_with_system(&url)?;
    Ok(url)
}

/// "Open with the default handler" on each desktop platform.
#[cfg(target_os = "macos")]
fn open_with_system(target: &str) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(target)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("open failed for {target}: {e}"))
}

#[cfg(target_os = "windows")]
fn open_with_system(target: &str) -> Result<(), String> {
    std::process::Command::new("cmd")
        .args(["/C", "start", "", target])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("start failed for {target}: {e}"))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn open_with_system(target: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(target)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("xdg-open failed for {target}: {e}"))
}

// -------- v0.4.19 streaming chat for the RESPONSE LIBRARY (BENCH-style) ------
// Same payload shape as ollama_chat but stream:true — every content delta is
// emitted as an `rl://chunk` Tauri event so the library cards paint tokens
// LIVE while the model generates; `rl://done` carries the eval metrics.
// The 400-on-think retry mirrors ollama_chat.

#[tauri::command]
async fn ollama_chat_stream(
    app: tauri::AppHandle,
    rid: String,
    model: String,
    messages: Vec<ChatMsg>,
    num_predict: Option<u32>,
    keep_alive: Option<serde_json::Value>,
) -> Result<(), String> {
    use tauri::Emitter;
    let client = ollama_client()?;
    let url = format!("{}/api/chat", crate::paths::ollama_base());
    let msgs: Vec<serde_json::Value> = messages
        .iter()
        .map(|m| serde_json::json!({ "role": m.role, "content": m.content }))
        .collect();
    let mut payload = serde_json::json!({
        "model": model, "messages": msgs, "stream": true, "think": false,
        "keep_alive": keep_alive.clone().unwrap_or(serde_json::json!(0)),
    });
    if let Some(np) = num_predict {
        payload["options"] = serde_json::json!({ "num_predict": np });
    }
    let mut resp = client.post(&url).json(&payload).send().await
        .map_err(|e| format!("stream request failed: {e}"))?;
    if resp.status().as_u16() == 400 {
        let body = resp.text().await.unwrap_or_default();
        if body.to_lowercase().contains("think") {
            payload.as_object_mut().unwrap().remove("think");
            resp = client.post(&url).json(&payload).send().await
                .map_err(|e| format!("stream retry failed: {e}"))?;
        } else {
            let _ = app.emit("rl://done", serde_json::json!({ "rid": rid, "ok": false, "error": truncate_chars(&body, 300) }));
            return Err(format!("HTTP 400: {}", truncate_chars(&body, 200)));
        }
    }
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let _ = app.emit("rl://done", serde_json::json!({ "rid": rid, "ok": false, "error": format!("HTTP {code}") }));
        return Err(format!("HTTP {code}: {}", truncate_chars(&body, 200)));
    }
    use futures_util::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("stream read failed: {e}"))?;
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = buf.find('\n') {
            let line: String = buf.drain(..=pos).collect();
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            if let Some(delta) = v["message"]["content"].as_str() {
                if !delta.is_empty() {
                    let _ = app.emit("rl://chunk", serde_json::json!({ "rid": rid, "delta": delta }));
                }
            }
            if v["done"].as_bool() == Some(true) {
                let _ = app.emit("rl://done", serde_json::json!({
                    "rid": rid, "ok": true,
                    "eval_count": v["eval_count"], "eval_duration": v["eval_duration"],
                }));
                return Ok(());
            }
        }
    }
    // stream ended without an explicit done — treat as complete
    let _ = app.emit("rl://done", serde_json::json!({ "rid": rid, "ok": true }));
    Ok(())
}

/// v0.3.0: dynamic window title carrying the live RAM number (set at launch
/// from setup() and on every 60s UI probe via updateRam()).
#[tauri::command]
fn set_title_ram(app: tauri::AppHandle, gb: f64) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_title(&window_title_for_ram(&app.package_info().version.to_string(), gb));
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn title_format_and_clamping() {
        let v = "0.4.54";
        assert_eq!(window_title_for_ram(v, 4.2), format!("Tulpa Studio v{v} — SYS 4GB free"));
        assert_eq!(window_title_for_ram(v, 0.4), format!("Tulpa Studio v{v} — SYS 0GB free"));
        assert_eq!(window_title_for_ram(v, -3.0), format!("Tulpa Studio v{v} — SYS 0GB free"));
        assert_eq!(window_title_for_ram(v, 96.5), format!("Tulpa Studio v{v} — SYS 97GB free"));
    }

    #[test]
    fn title_agrees_with_the_package_version() {
        // the number the SETTINGS panel reports (tauri.conf.json, synced from
        // the CHANGELOG by build.rs) — never a stale compile-time constant
        let conf = include_str!("../tauri.conf.json");
        let v = conf
            .split("\"version\":")
            .nth(1)
            .and_then(|r| r.split('"').nth(1))
            .expect("version in tauri.conf.json");
        assert!(window_title_for_ram(v, 1.0).contains(&format!("v{v} ")));
    }

    #[test]
    fn external_links_are_allow_listed() {
        // validation only — a refused URL must fail BEFORE any spawn; the
        // accepted ones are checked host-wise so the test never opens a browser
        fn host_of(u: &str) -> &str {
            u.split("://").nth(1).unwrap().split('/').next().unwrap().split(':').next().unwrap()
        }
        for ok in [
            "https://goetica.ai/",
            "https://goetica.ai/suite/companions",
            "https://chat.goetica.ai/",
            "https://github.com/qalarc/tulpa-studio-public",
            "https://huggingface.co/Qalarc/tulpa-stolas-GLM-4.7-Flash-abl",
        ] {
            assert!(EXTERNAL_HOSTS.contains(&host_of(ok)), "{ok}");
            assert!(!ok.contains(".."));
        }
        for bad in [
            "http://goetica.ai/",
            "https://evil.example/",
            "https://github.com/someone-else/repo",
            "https://goetica.ai/../etc",
            "https://goetica.ai/ x",
            "file:///etc/passwd",
            "goetica.ai",
        ] {
            let e = open_external(bad.to_string()).unwrap_err();
            assert!(
                e.starts_with("refusing") || e.starts_with("host not allowed") || e.starts_with("not an absolute"),
                "{bad}: {e}"
            );
        }
    }
}


// ---------------- timestamps (no chrono) ----------------

/// UTC "yyyymmdd_hhmmss_mmm" without pulling in chrono.
pub(crate) fn timestamp_utc_ms() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let ms = now.subsec_millis();
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}",
        y,
        m,
        d,
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60,
        ms
    )
}

/// Howard Hinnant's civil_from_days: days since 1970-01-01 -> (year, month, day)
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as i64; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as i64; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // v0.2.2 DATASET COMPOSER: native file dialogs (composer_browse).
        // JS-side API is also unblocked via the dialog:default capability.
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // Linux/X11 taskbar + window icon: the bundle default (icons/
            // icon.png, embedded at build time) is pushed onto every window.
            // WebKitGTK windows do not inherit bundle icons automatically.
            #[cfg(desktop)]
            {
                if let Some(icon) = app.default_window_icon().cloned() {
                    for (_label, window) in app.webview_windows() {
                        let _ = window.set_icon(icon.clone());
                    }
                }
                // v0.3.0: dynamic window title from launch — "Tulpa Studio —
                // SYS <N>GB free". The 60s UI probe keeps it fresh afterwards
                // via the set_title_ram command.
                if let Some(w) = app.get_webview_window("main") {
                    if let Ok(gb) = read_mem_available_gib() {
                        let v = app.package_info().version.to_string();
                        let _ = w.set_title(&window_title_for_ram(&v, gb));
                    }
                }
            }
            // Scene images reach the webview through the asset protocol. The
            // scope cannot live in tauri.conf.json as a path (that pins one
            // machine), so it is granted here for wherever the app keeps its
            // scenes at runtime.
            {
                let scenes = paths::app_home().join("scenes");
                if let Err(e) = app.asset_protocol_scope().allow_directory(&scenes, true) {
                    eprintln!("asset scope: cannot allow {}: {e}", scenes.display());
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_tags,
            ollama_chat,
            genmedia_get,
            genmedia_post_form,
            save_image_url,
            load_presets_file,
            save_shelf_export,
            // v0.4.19: streaming chat for the response library
            ollama_chat_stream,
            // v0.4.7 ▚ COMPARISON LIBRARY — review shelf_exports/ reports in-app
            exports_list,
            exports_read,
            // v0.4.8 ▚ BASE DECISION strip — newest CLI bench feeds it
            bench_latest,
            // v0.4.4 ▚ COMPARE — sequential one-at-a-time comparison runner
            // (load ▸ stream ▸ metrics ▸ unload ▸ next; events on
            // compare://evt; TULPA_COMPARE_DRY=1 for zero-load UI checks)
            compare::compare_run,
            compare::compare_stop,
            // v0.4.4 ▚ MODELS — spec catalog (tags+show+ps+host, zero loads)
            // + end-user install/uninstall: /api/pull streams progress on
            // pull://evt (one download at a time); /api/delete is
            // double-confirmed UI-side with a dependent-adapter callout
            modelspec::model_specs,
            modelspec::model_pull_start,
            modelspec::model_delete,
            // v0.4.5 residency — loaded/unloaded visible like the AI media
            // studio GLM cell (/api/ps + single-tag load/unload)
            modelspec::ollama_ps,
            modelspec::ollama_load,
            modelspec::ollama_unload,
            app_version,
            media_studio_base,
            open_path,
            // v0.4.54: outbound links (goetica.ai · Qalarc GitHub), host allow-listed
            open_external,
            foundry::foundry_datasets,
            foundry::foundry_busy,
            foundry::foundry_train,
            foundry::foundry_tail,
            foundry::foundry_stop,
            foundry::train_running,
            memory::mem_detail,
            memory::train_stop,
            memory::train_pause,
            memory::train_resume,
            memory::unload_models,
            mem_available,
            read_doc,
            set_title_ram,
            composer::composer_browse,
            composer::composer_ingest,
            composer::composer_remove,
            composer::composer_finalize,
            composer::composer_synthesize,
            shelf::hf_local_library,
            shelf::hf_search,
            shelf::hf_download,
            shelf::hf_install_adapter,
            shelf::hf_install_gguf,
            shelf::hf_tag_from_merge,
            shelf::hf_job_status,
            shelf::blend_create,
            shelf::open_url,
            // v0.4.0 ▚ RAISE — the character funnel (create · material ·
            // summary · evaluate · train) + the GATES eval harness
            zai::zai_generate,
            zai::zai_arrange,
            zai::zai_arrange_status,
            raise::raise_pick_dir,
            raise::raise_scan_package,
            raise::raise_save_spec,
            raise::raise_material_status,
            // v0.4.16: saved raise profiles + the coding-model handoff prompt
            raise::raise_profile_save,
            raise::raise_profile_list,
            raise::raise_profile_read,
            raise::raise_handoff_export,
            raise::raise_finalize_dataset,
            raise::raise_verify_dataset,
            raise::raise_generate_yaml,
            gates::gates_run,
            gates::gates_status,
            gates::gates_export,
            // v0.4.2 ▚ RUNPOD — the cloud TRAIN card, engine v3 (no HF gate)
            runpod::runpod_key_write,
            runpod::runpod_key_status,
            runpod::runpod_scan,
            runpod::runpod_cloud_status,
            runpod::runpod_launch,
            runpod::runpod_deploy,
            // v0.4.3 ▚ PROGRESS — live % / load / ETA (cloud + local runs)
            runpod::cloud_progress,
            runpod::local_progress
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tulpa Studio");
}
