//! ▚ MODELS — the model spec catalog (v0.4.4 lane)
//!
//! One command, `model_specs()`: everything the MODELS tab needs, gathered
//! with ZERO model loads — /api/tags (+sizes), /api/show per tag (manifest
//! read only), /api/ps (residency), /api/version, plus the host profile
//! (CPU / RAM from procfs) so tok/s numbers can be stamped with the machine
//! they were measured on.
//!
//! Note on /api/show: it reads the model's manifest + metadata — it does NOT
//! load the runner. Safe to call on a RAM-tight machine.

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::Emitter;

const PULL_EVT: &str = "pull://evt";

/// one download at a time — a pull is a HEAVY job (house rule 2)
static PULL_RUNNING: AtomicBool = AtomicBool::new(false);

// ---------------- /api/pull stream parsing (pure, unit-tested) ----------------

/// One NDJSON line from POST /api/pull (streaming): a status line, a layer
/// progress line (digest+completed+total), success, or an error body.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PullPiece {
    pub status: String,
    pub completed: Option<u64>,
    pub total: Option<u64>,
    pub is_success: bool,
    pub is_error: bool,
}

pub fn parse_pull_line(line: &str) -> Option<PullPiece> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if let Some(err) = v["error"].as_str() {
        return Some(PullPiece {
            status: err.to_string(),
            is_error: true,
            ..Default::default()
        });
    }
    let status = v["status"].as_str()?.to_string();
    Some(PullPiece {
        is_success: status == "success",
        status,
        completed: v["completed"].as_u64(),
        total: v["total"].as_u64(),
        is_error: false,
    })
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct ModelSpec {
    pub name: String,
    pub size_bytes: u64,
    /// e.g. ["completion", "tools", "thinking", "vision"] (ollama 0.33+;
    /// empty array on older servers — the tab degrades to family hints)
    pub capabilities: Vec<String>,
    pub family: Option<String>,
    pub families: Vec<String>,
    pub parameter_size: Option<String>,
    pub quantization: Option<String>,
    /// from model_info "<arch>.context_length" — the TRAINING window (the
    /// effective runtime window is whatever num_ctx the Modelfile sets)
    pub context_length: Option<u64>,
    /// num_ctx actually set by this tag's Modelfile (None = server default)
    pub effective_ctx: Option<u64>,
    /// parsed FROM line of the Modelfile — the base an adapter tag rides on
    pub from_parent: Option<String>,
    /// details.parent_model (ollama's own lineage field; often empty)
    pub parent_model: Option<String>,
    /// any projector (mmproj) keys present → vision-capable build
    pub has_projector: bool,
    // ---- v0.4.4 research pass: architecture depth from model_info ----
    pub license: Option<String>,
    pub arch: Option<String>,
    pub layers: Option<u64>,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    /// MLA-compressed attention (GLM4MoE-style) changes the KV formula
    pub key_length_mla: Option<u64>,
    pub expert_count: Option<u64>,
    pub expert_used_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub rope_freq_base: Option<u64>,
    /// computed KV bytes/token at f16 (GQA or MLA estimate) for the planner
    pub kv_bytes_per_token: Option<u64>,
    pub kv_is_mla: bool,
}

/// Standard GQA KV: layers × kv_heads × (K+V) × 2 bytes (f16).
pub fn kv_bytes_per_token_gqa(layers: u64, kv_heads: u64, key_len: u64, val_len: u64) -> u64 {
    layers.saturating_mul(kv_heads).saturating_mul(key_len.saturating_add(val_len)) * 2
}

/// MLA estimate: llama.cpp stores the compressed latent (≈ key_length_mla per
/// layer per token) rather than full K/V heads — order-of-magnitude only.
pub fn kv_bytes_per_token_mla(layers: u64, key_len_mla: u64) -> u64 {
    layers.saturating_mul(key_len_mla) * 2
}

/// KV bytes at `ctx_tokens` context, in GiB (1 decimal).
pub fn kv_gib(ctx_tokens: u64, bytes_per_token: u64) -> f64 {
    ((ctx_tokens as f64 * bytes_per_token as f64) / 1024.0 / 1024.0 / 1024.0 * 10.0).round() / 10.0
}

/// Parse "# PARAMETER num_ctx 32768" out of a Modelfile body.
pub fn parse_num_ctx(modelfile: &str) -> Option<u64> {
    for line in modelfile.lines() {
        let t = line.trim().trim_start_matches('#').trim();
        let mut parts = t.split_whitespace();
        if parts.next() == Some("PARAMETER") && parts.next() == Some("num_ctx") {
            if let Some(v) = parts.next().and_then(|s| s.parse().ok()) {
                return Some(v);
            }
        }
    }
    None
}

#[derive(Debug, Serialize)]
pub struct HostProfile {
    pub cpu: String,
    pub mem_total_gib: f64,
    pub mem_available_gib: f64,
    pub ollama_version: String,
}

#[derive(Debug, Serialize)]
pub struct SpecsBundle {
    pub host: HostProfile,
    pub models: Vec<ModelSpec>,
    pub resident: Vec<String>,
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("reqwest client: {e}"))
}

/// Extract "FROM <x>" from a Modelfile body (first directive, comments skipped).
pub fn parse_from_directive(modelfile: &str) -> Option<String> {
    for line in modelfile.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("#") {
            let _ = rest; // comment line
            continue;
        }
        if let Some(rest) = t.strip_prefix("FROM ") {
            let v = rest.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// model_info keys look like "glm4moelite.context_length" / "general.architecture".
fn model_info_u64(info: &Value, key_suffix: &str) -> Option<u64> {
    info.as_object()?.iter().find_map(|(k, v)| {
        k.ends_with(key_suffix)
            .then(|| v.as_u64()).flatten()
    })
}

fn parse_show(name: &str, size_bytes: u64, show: &Value) -> ModelSpec {
    let details = show.get("details").cloned().unwrap_or(Value::Null);
    let model_info = show.get("model_info").cloned().unwrap_or(Value::Null);
    let mut capabilities: Vec<String> = show
        .get("capabilities")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    capabilities.sort();
    let modelfile = show.get("modelfile").and_then(|m| m.as_str()).unwrap_or("");
    // projector detection: any projector key in model_info, or an mmproj
    // mention in the modelfile — either means the vision adapter is attached
    let has_projector = model_info
        .as_object()
        .map(|o| o.keys().any(|k| k.contains("projector")))
        .unwrap_or(false)
        || modelfile.to_lowercase().contains("mmproj");

    // architecture depth (keys look like "<arch>.attention.head_count")
    let g = |suffix: &str| model_info_u64(&model_info, suffix);
    let layers = g(".attention.layer_count").or_else(|| g(".block_count"));
    let head_count = g(".attention.head_count");
    let head_count_kv = g(".attention.head_count_kv");
    let key_length = g(".attention.key_length");
    let value_length = g(".attention.value_length");
    let key_length_mla = g(".attention.key_length_mla");
    let kv_is_mla = key_length_mla.is_some();
    let kv_bytes_per_token = if kv_is_mla {
        layers.zip(key_length_mla).map(|(l, m)| kv_bytes_per_token_mla(l, m))
    } else {
        layers
            .zip(head_count_kv)
            .zip(key_length)
            .zip(value_length)
            .map(|(((l, h), k), v)| kv_bytes_per_token_gqa(l, h, k, v))
    };
    let license = model_info
        .as_object()
        .and_then(|o| {
            o.iter().find_map(|(k, v)| {
                (k == "general.license").then(|| v.as_str().map(|s| s.to_string())).flatten()
            })
        })
        .or_else(|| {
            show.get("license")
                .and_then(|l| l.as_str())
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty());

    ModelSpec {
        name: name.to_string(),
        size_bytes,
        capabilities,
        family: details["family"].as_str().map(|s| s.to_string()),
        families: details["families"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        parameter_size: details["parameter_size"].as_str().map(|s| s.to_string()),
        quantization: details["quantization_level"]
            .as_str()
            .map(|s| s.to_string()),
        context_length: model_info_u64(&model_info, ".context_length"),
        effective_ctx: parse_num_ctx(modelfile),
        from_parent: parse_from_directive(modelfile),
        parent_model: details["parent_model"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        has_projector,
        license,
        arch: model_info
            .as_object()
            .and_then(|o| {
                o.iter().find_map(|(k, v)| {
                    (k == "general.architecture")
                        .then(|| v.as_str().map(|s| s.to_string()))
                        .flatten()
                })
            }),
        layers,
        head_count,
        head_count_kv,
        key_length,
        value_length,
        key_length_mla,
        expert_count: g(".expert_count"),
        expert_used_count: g(".expert_used_count"),
        embedding_length: g(".embedding_length"),
        rope_freq_base: g(".rope.freq_base"),
        kv_bytes_per_token,
        kv_is_mla,
    }
}

/// (total, available) host RAM in GiB, to one decimal, on every system
/// (memory::system_memory). `None` when the system will not say.
fn host_ram_gib() -> Option<(f64, f64)> {
    let m = crate::memory::system_memory()?;
    let tenth = |g: f64| (g * 10.0).round() / 10.0;
    Some((tenth(m.total_gb), tenth(m.avail_gb)))
}

/// The CPU's marketing name: /proc/cpuinfo on Linux, sysctl on macOS, the
/// registry on Windows. "unknown CPU" when none of them answers.
fn read_cpu_model() -> String {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|t| {
                t.lines().find_map(|l| {
                    l.strip_prefix("model name")
                        .map(|r| r.trim_start_matches(|c: char| c == ':' || c == ' ').to_string())
                })
            })
            .unwrap_or_default()
            .trim()
            .to_string()
    }
    #[cfg(target_os = "macos")]
    {
        crate::memory::macos_sysctl_string(b"machdep.cpu.brand_string\0")
            .unwrap_or_default()
            .trim()
            .to_string()
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("reg")
            .args(["query", r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "/v", "ProcessorNameString"])
            .output()
            .ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string()))
            })
            .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        String::new()
    }
}

/// The CPU name for the host line, or "unknown CPU" when the system gave none.
fn read_cpu_model_or_unknown() -> String {
    match read_cpu_model() {
        cpu if cpu.trim().is_empty() => "unknown CPU".into(),
        cpu => cpu,
    }
}

/// Full catalog: tags + sizes + per-tag /api/show + residency + host profile.
/// /api/show only reads manifests — no model ever loads.
#[tauri::command]
pub async fn model_specs() -> Result<SpecsBundle, String> {
    let cli = client()?;

    let version = match cli.get(format!("{}/api/version", crate::paths::ollama_base())).send().await {
        Ok(r) if r.status().is_success() => r
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v["version"].as_str().map(|s| s.to_string())),
        _ => None,
    }
    .unwrap_or_else(|| "unknown".into());

    let resident = match cli.get(format!("{}/api/ps", crate::paths::ollama_base())).send().await {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.ok().and_then(|v| {
            v["models"].as_array().map(|a| {
                a.iter()
                    .filter_map(|m| m["name"].as_str().map(|s| s.to_string()))
                    .collect()
            })
        }),
        _ => None,
    }
    .unwrap_or_default();

    let tags = cli
        .get(format!("{}/api/tags", crate::paths::ollama_base()))
        .send()
        .await
        .map_err(|e| format!("Ollama not running? /api/tags failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("/api/tags payload: {e}"))?;

    let empty: Vec<Value> = vec![];
    let entries = tags["models"].as_array().unwrap_or(&empty);
    let mut models = Vec::with_capacity(entries.len());
    for e in entries {
        let name = e["name"].as_str().unwrap_or_default().to_string();
        if name.is_empty() {
            continue;
        }
        let size_bytes = e["size"].as_u64().unwrap_or(0);
        // manifest read only — never loads the runner; a failure here
        // degrades to a size-only card, never kills the whole tab
        let show: Option<Value> = match cli
            .post(format!("{}/api/show", crate::paths::ollama_base()))
            .json(&serde_json::json!({ "name": name }))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        };
        let spec = match show {
            Some(v) => parse_show(&name, size_bytes, &v),
            None => ModelSpec {
                name,
                size_bytes,
                ..Default::default()
            },
        };
        models.push(spec);
    }
    models.sort_by(|a, b| a.name.cmp(&b.name));

    let (mem_total_gib, mem_available_gib) = host_ram_gib().unwrap_or((0.0, 0.0));
    Ok(SpecsBundle {
        host: HostProfile {
            cpu: read_cpu_model_or_unknown(),
            mem_total_gib,
            mem_available_gib,
            ollama_version: version,
        },
        models,
        resident,
    })
}

/// Fire a model pull (download). Returns immediately; progress streams on
/// `pull://evt` events. One pull at a time — a download is a heavy job.
#[tauri::command]
pub async fn model_pull_start(app: tauri::AppHandle, tag: String) -> Result<Value, String> {
    if tag.trim().is_empty() {
        return Err("empty tag".into());
    }
    if PULL_RUNNING.swap(true, Ordering::SeqCst) {
        return Err("a download is already running — one heavy job at a time".into());
    }
    let cli = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("reqwest client: {e}"))?;
    let tag_for_task = tag.clone();
    tauri::async_runtime::spawn(async move {
        let tag = tag_for_task;
        let _ = app.emit(PULL_EVT, json!({"type":"status","tag":tag,"status":"starting pull"}));
        let mut resp = match cli
            .post(format!("{}/api/pull", crate::paths::ollama_base()))
            .json(&json!({ "name": tag }))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                let code = r.status();
                let body = r.text().await.unwrap_or_default();
                let msg: String = format!("HTTP {code}: {}", body.chars().take(200).collect::<String>());
                let _ = app.emit(PULL_EVT, json!({"type":"error","tag":tag,"error":msg}));
                PULL_RUNNING.store(false, Ordering::SeqCst);
                return;
            }
            Err(e) => {
                let _ = app.emit(PULL_EVT, json!({"type":"error","tag":tag,"error":format!("request failed: {e}")}));
                PULL_RUNNING.store(false, Ordering::SeqCst);
                return;
            }
        };
        // aggregate per-layer (digest) progress into one overall number
        let mut layers: HashMap<String, (u64, u64)> = HashMap::new();
        let mut last_status = String::new();
        let mut last_emit = Instant::now();
        let mut buf = String::new();
        let mut outcome: Option<bool> = None; // Some(true)=success
        loop {
            let chunk = match resp.chunk().await {
                Ok(Some(c)) => c,
                _ => break,
            };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line: String = buf.drain(..=pos).collect();
                match parse_pull_line(&line) {
                    Some(p) if p.is_success => {
                        outcome = Some(true);
                    }
                    Some(p) if p.is_error => {
                        let _ = app.emit(PULL_EVT, json!({"type":"error","tag":tag,"error":p.status}));
                        outcome = Some(false);
                    }
                    Some(p) => {
                        if let (Some(d), Some(c), Some(t)) =
                            (line_digest(&line), p.completed, p.total)
                        {
                            layers.insert(d, (c, t));
                        }
                        if p.status != last_status {
                            last_status = p.status.clone();
                            let _ = app.emit(PULL_EVT, json!({"type":"status","tag":tag,"status":p.status}));
                        }
                    }
                    None => {}
                }
            }
            // throttled overall progress (>=700ms apart)
            if last_emit.elapsed() >= Duration::from_millis(700) {
                last_emit = Instant::now();
                let (completed, total): (u64, u64) =
                    layers.values().fold((0, 0), |(c, t), (lc, lt)| (c + lc, t + lt));
                if total > 0 {
                    let pct = (completed as f64 / total as f64 * 1000.0).round() / 10.0;
                    let _ = app.emit(PULL_EVT, json!({
                        "type":"progress","tag":tag,
                        "completed":completed,"total":total,"pct":pct
                    }));
                }
            }
            if outcome.is_some() {
                break;
            }
        }
        match outcome {
            Some(true) => {
                let _ = app.emit(PULL_EVT, json!({"type":"done","tag":tag}));
            }
            Some(false) => {} // error already emitted
            None => {
                let _ = app.emit(PULL_EVT, json!({"type":"error","tag":tag,"error":"stream ended without success"}));
            }
        }
        PULL_RUNNING.store(false, Ordering::SeqCst);
    });
    Ok(json!({ "started": true, "tag": tag }))
}

/// ollama pull progress lines carry {"digest":"sha256:..."} alongside status.
fn line_digest(line: &str) -> Option<String> {
    serde_json::from_str::<Value>(line.trim())
        .ok()?
        .get("digest")
        .and_then(|d| d.as_str())
        .map(|s| s.to_string())
}

/// Uninstall a model (DELETE /api/delete). The UI double-confirms and calls
/// out dependent adapters BEFORE calling this.
#[tauri::command]
pub async fn model_delete(tag: String) -> Result<String, String> {
    if tag.trim().is_empty() {
        return Err("empty tag".into());
    }
    let cli = client()?;
    let resp = cli
        .delete(format!("{}/api/delete", crate::paths::ollama_base()))
        .json(&json!({ "name": tag }))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let msg: String = format!("HTTP {code}: {}", body.chars().take(200).collect::<String>());
        return Err(msg);
    }
    Ok(format!("deleted {tag}"))
}

// ---------- v0.4.5 residency: the AI media studio GLM-cell pattern ----------
// /api/ps is a free local read (never loads a model). load/unload use the
// documented ollama generate-with-no-prompt moves: keep_alive "30m" loads
// the runner, keep_alive 0 evicts it — exactly what the media studio's
// /api/glm/load|unload endpoints wrap for its statusline GLM cell.

#[derive(Serialize)]
pub struct PsEntry {
    pub name: String,
    pub size_vram_gb: f64,
}

/// Which model runners are resident right now (GET /api/ps).
#[tauri::command]
pub async fn ollama_ps() -> Result<Vec<PsEntry>, String> {
    let cli = client()?;
    let v = cli
        .get(format!("{}/api/ps", crate::paths::ollama_base()))
        .send()
        .await
        .map_err(|e| format!("/api/ps failed (ollama down?): {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("/api/ps payload: {e}"))?;
    let empty: Vec<Value> = vec![];
    let arr = v["models"].as_array().unwrap_or(&empty);
    Ok(arr
        .iter()
        .filter_map(|m| {
            let name = m["name"].as_str()?.to_string();
            let size_vram_gb = m["size_vram"].as_f64().unwrap_or(0.0) / 1_073_741_824.0;
            Some(PsEntry { name, size_vram_gb })
        })
        .collect())
}

/// Load ONE model's runner without generating (no prompt, keep_alive 30m).
/// Returns after ollama confirms — a 22 GB tag takes ~30-60s from page cache.
#[tauri::command]
pub async fn ollama_load(model: String) -> Result<bool, String> {
    if model.trim().is_empty() {
        return Err("no model tag given".into());
    }
    let cli = client()?;
    let v = cli
        .post(format!("{}/api/generate", crate::paths::ollama_base()))
        .json(&json!({ "model": model, "keep_alive": "30m" }))
        .send()
        .await
        .map_err(|e| format!("load request failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("load response unreadable: {e}"))?;
    Ok(v["done"].as_bool().unwrap_or(true))
}

/// Evict ONE model's runner (no prompt, keep_alive 0) — the same move
/// memory::unload_models makes, scoped to a single tag.
#[tauri::command]
pub async fn ollama_unload(model: String) -> Result<bool, String> {
    if model.trim().is_empty() {
        return Err("no model tag given".into());
    }
    let cli = client()?;
    let v = cli
        .post(format!("{}/api/generate", crate::paths::ollama_base()))
        .json(&json!({ "model": model, "keep_alive": 0 }))
        .send()
        .await
        .map_err(|e| format!("unload request failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("unload response unreadable: {e}"))?;
    Ok(v["done"].as_bool().unwrap_or(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_directive_parsed() {
        let mf = "# comment\nFROM glm-4.7-flash:32k\nADAPTER /tmp/x.gguf\nPARAMETER x 1";
        assert_eq!(
            parse_from_directive(mf),
            Some("glm-4.7-flash:32k".into())
        );
        assert_eq!(parse_from_directive("# only comments"), None);
        assert_eq!(parse_from_directive("FROM \"quoted base\""), Some("quoted base".into()));
    }

    #[test]
    fn context_length_from_model_info() {
        let info = serde_json::json!({
            "general.architecture": "glm4moelite",
            "glm4moelite.context_length": 202752,
            "glm4moelite.block_count": 47
        });
        assert_eq!(model_info_u64(&info, ".context_length"), Some(202752));
        assert_eq!(model_info_u64(&Value::Null, ".context_length"), None);
    }

    #[test]
    fn show_payload_parses() {
        let show = serde_json::json!({
            "modelfile": "# Modelfile\nFROM glm-4.7-flash:32k\nADAPTER /a.gguf\nPARAMETER num_ctx 32768",
            "capabilities": ["tools", "vision", "completion"],
            "details": {
                "family": "glm4",
                "families": ["glm4", "llama"],
                "parameter_size": "30B",
                "quantization_level": "Q4_K_M",
                "parent_model": ""
            },
            "model_info": {
                "general.architecture": "glm4moelite",
                "general.license": "mit",
                "glm4moelite.context_length": 202752,
                "glm4moelite.block_count": 47,
                "glm4moelite.attention.head_count": 20,
                "glm4moelite.attention.head_count_kv": 20,
                "glm4moelite.attention.key_length": 256,
                "glm4moelite.attention.value_length": 256,
                "glm4moelite.attention.key_length_mla": 576,
                "glm4moelite.expert_count": 64,
                "glm4moelite.expert_used_count": 4,
                "glm4moelite.embedding_length": 2048,
                "glm4moelite.rope.freq_base": 1000000
            }
        });
        let s = parse_show("glm-4.7-flash:my_character", 19_000_000_000, &show);
        assert_eq!(s.capabilities, vec!["completion", "tools", "vision"]);
        assert_eq!(s.context_length, Some(202752));
        assert_eq!(s.from_parent.as_deref(), Some("glm-4.7-flash:32k"));
        assert_eq!(s.quantization.as_deref(), Some("Q4_K_M"));
        assert!(!s.has_projector);
        assert_eq!(s.effective_ctx, Some(32768));
        assert_eq!(s.license.as_deref(), Some("mit"));
        assert_eq!(s.arch.as_deref(), Some("glm4moelite"));
        assert_eq!(s.layers, Some(47));
        assert_eq!(s.expert_count, Some(64));
        assert_eq!(s.expert_used_count, Some(4));
        // MLA present -> MLA formula, not GQA (would be 47×20×512×2 ≈ 963KB)
        assert!(s.kv_is_mla);
        assert_eq!(s.kv_bytes_per_token, Some(47 * 576 * 2));
    }

    #[test]
    fn ornith_style_gqa_kv() {
        // real numbers from the live manifest (2026-09-10): qwen35moe,
        // 41 layers, kv_heads 2, key/value 256 -> 82KB/token at f16
        let show = serde_json::json!({
            "modelfile": "FROM base",
            "details": {},
            "model_info": {
                "general.architecture": "qwen35moe",
                "general.license": "mit",
                "qwen35moe.context_length": 262144,
                "qwen35moe.block_count": 41,
                "qwen35moe.attention.head_count": 16,
                "qwen35moe.attention.head_count_kv": 2,
                "qwen35moe.attention.key_length": 256,
                "qwen35moe.attention.value_length": 256,
                "qwen35moe.expert_count": 256,
                "qwen35moe.expert_used_count": 8
            }
        });
        let s = parse_show("hf.co/ornith:Q4_K_M", 22_000_000_000, &show);
        assert!(!s.kv_is_mla);
        assert_eq!(
            s.kv_bytes_per_token,
            Some(kv_bytes_per_token_gqa(41, 2, 256, 256))
        );
        assert_eq!(s.kv_bytes_per_token, Some(83_968));
        // full native 262K context ≈ 20.5 GiB at f16 — fits unified memory,
        // exactly why the Strix Halo crowd runs -ctk/-ctv q8_0 (~half)
        assert!((kv_gib(262_144, 83_968) - 20.5).abs() < 0.1);
        assert!((kv_gib(32_768, 83_968) - 2.6).abs() < 0.1);
        assert_eq!(s.expert_used_count, Some(8));
    }

    #[test]
    fn num_ctx_variants() {
        assert_eq!(parse_num_ctx("# PARAMETER num_ctx 32768"), Some(32768));
        assert_eq!(parse_num_ctx("PARAMETER num_ctx 4096"), Some(4096));
        assert_eq!(parse_num_ctx("PARAMETER temperature 0.7"), None);
        assert_eq!(parse_num_ctx(""), None);
    }

    #[test]
    fn kv_formulas_guarded() {
        assert_eq!(kv_bytes_per_token_gqa(0, 2, 256, 256), 0);
        assert_eq!(kv_bytes_per_token_mla(47, 576), 54_144);
        assert_eq!(kv_gib(0, 83_968), 0.0);
    }

    #[test]
    fn pull_line_shapes() {
        // status-only line
        let p = parse_pull_line(r#"{"status":"pulling manifest"}"#).unwrap();
        assert_eq!(p.status, "pulling manifest");
        assert!(!p.is_success && !p.is_error);
        // layer progress line
        let p = parse_pull_line(
            r#"{"status":"pulling 5c0793d0a164","digest":"sha256:abc","completed":1048576,"total":20971520}"#,
        )
        .unwrap();
        assert_eq!(p.completed, Some(1_048_576));
        assert_eq!(p.total, Some(20_971_520));
        // success + error bodies
        assert!(parse_pull_line(r#"{"status":"success"}"#).unwrap().is_success);
        let e = parse_pull_line(r#"{"error":"pull model manifest: file does not exist"}"#).unwrap();
        assert!(e.is_error);
        assert!(e.status.contains("does not exist"));
        // junk-tolerant
        assert_eq!(parse_pull_line(""), None);
        assert_eq!(parse_pull_line("not json"), None);
    }
}
