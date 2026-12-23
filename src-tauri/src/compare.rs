//! ▚ COMPARE — sequential model comparison runner (v0.4.4 lane)
//!
//! ONE model at a time: load → stream the reply live → capture metrics →
//! confirm unload → next model. Replaces the old parallel SHELF fan-out
//! (Promise.all on every tag) which, with 17–23 GB models, either churned
//! runner slots for minutes with zero visible output or spilled into CPU
//! offload. Sequential + keep_alive:0 means at most ONE comparison model is
//! ever resident — the RAM story is deterministic and visible.
//!
//! Transparency: every state change is emitted as a `compare://evt` Tauri
//! event (row_start / resident / first / tok / row_done / row_err / row_skip
//! / log / all_done); the UI renders the live process console from them.
//!
//! Dry-run guard: `TULPA_COMPARE_DRY=1` (house TULPA_DRY_STOP pattern) emits
//! synthetic events with ZERO model loads — verify the UI on a RAM-tight
//! machine without touching ollama.
//!
//! Metrics note (ollama 0.33): the chat final line carries
//! `prompt_eval_count/_duration` + `eval_count/_duration` but NO `*_rate`
//! fields — tok/s is computed here from counts/durations.

use serde::Deserialize;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const COMPARE_EVT: &str = "compare://evt";
/// whole-request cap: with a num_predict ceiling this is the pathological
/// backstop (a stuck stream can never wedge the queue forever)
const PER_MODEL_TIMEOUT_S: u64 = 900;
/// how long to wait for ollama to actually evict the model after keep_alive:0
const UNLOAD_CONFIRM_TIMEOUT_S: u64 = 20;

static COMPARE_RUNNING: AtomicBool = AtomicBool::new(false);
static COMPARE_STOP: AtomicBool = AtomicBool::new(false);

#[derive(Deserialize, Clone)]
pub struct CompareSpec {
    pub models: Vec<String>,
    pub prompt: String,
    pub num_predict: Option<u32>,
}

// ---------------- stream-line parsing (pure, unit-tested) ----------------

/// ollama 0.33 /api/chat NDJSON line, classified.
#[derive(Debug, PartialEq, Clone)]
pub enum StreamPiece {
    /// a content chunk (`done:false`)
    Tok(String),
    /// the final line (`done:true`) — may carry a last content chunk + metrics
    End {
        tail: String,
        metrics: RowMetrics,
    },
    /// anything else (keepalive blanks, unexpected keys)
    Other,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct RowMetrics {
    #[serde(default)]
    pub load_ms: f64,
    #[serde(default)]
    pub prompt_eval_count: Option<u64>,
    #[serde(default)]
    pub prompt_eval_duration: Option<f64>,
    #[serde(default)]
    pub eval_count: Option<u64>,
    #[serde(default)]
    pub eval_duration: Option<f64>,
    #[serde(default)]
    pub done_reason: Option<String>,
}

pub fn parse_stream_line(line: &str) -> StreamPiece {
    let line = line.trim();
    if line.is_empty() {
        return StreamPiece::Other;
    }
    let v: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => return StreamPiece::Other,
    };
    let content = v["message"]["content"].as_str().unwrap_or("").to_string();
    if v["done"].as_bool() == Some(true) {
        let metrics = RowMetrics {
            load_ms: v["load_duration"].as_f64().unwrap_or(0.0),
            prompt_eval_count: v["prompt_eval_count"].as_u64(),
            prompt_eval_duration: v["prompt_eval_duration"].as_f64(),
            eval_count: v["eval_count"].as_u64(),
            eval_duration: v["eval_duration"].as_f64(),
            done_reason: v["done_reason"].as_str().map(|s| s.to_string()),
        };
        return StreamPiece::End { tail: content, metrics };
    }
    if content.is_empty() {
        StreamPiece::Other
    } else {
        StreamPiece::Tok(content)
    }
}

/// tok/s from ollama's count + nanosecond-duration pair (None-safe).
pub fn tps(count: Option<u64>, dur_ns: Option<f64>) -> Option<f64> {
    match (count, dur_ns) {
        (Some(c), Some(d)) if c > 0 && d > 0.0 => Some((c as f64 / (d / 1e9) * 10.0).round() / 10.0),
        _ => None,
    }
}

// ---------------- runner ----------------

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(PER_MODEL_TIMEOUT_S))
        .build()
        .map_err(|e| format!("reqwest client: {e}"))
}

fn emit(app: &AppHandle, v: serde_json::Value) {
    let _ = app.emit(COMPARE_EVT, v);
}

fn log(app: &AppHandle, tag: &str, msg: &str) {
    emit(app, json!({ "type": "log", "tag": tag, "msg": msg }));
}

fn dry_run() -> bool {
    matches!(
        std::env::var("TULPA_COMPARE_DRY").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE")
    )
}

/// GET /api/ps → resident model names (best-effort; empty on any failure).
async fn resident_models(cli: &reqwest::Client) -> Vec<String> {
    let Ok(resp) = cli
        .get(format!("{}/api/ps", crate::paths::ollama_base()))
        .timeout(Duration::from_secs(4))
        .send()
        .await
    else {
        return vec![];
    };
    let Ok(body) = resp.text().await else { return vec![] };
    serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v["models"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m["name"].as_str().map(|s| s.to_string()))
                        .collect()
                })
        })
        .unwrap_or_default()
}

/// Stream ONE model answering `prompt`. Emits first/tok/log events; returns
/// the final metrics. keep_alive:0 → ollama evicts the model when the reply
/// lands (the caller confirms via /api/ps).
async fn run_one(
    app: &AppHandle,
    cli: &reqwest::Client,
    tag: &str,
    spec: &CompareSpec,
) -> Result<RowMetrics, String> {
    let build_payload = |include_think: bool| {
        let mut payload = json!({
            "model": tag,
            "messages": [{ "role": "user", "content": spec.prompt }],
            "stream": true,
            "keep_alive": 0,
        });
        let mut options = serde_json::Map::new();
        if let Some(np) = spec.num_predict {
            if np > 0 {
                options.insert("num_predict".into(), json!(np));
            }
        }
        if !options.is_empty() {
            payload["options"] = serde_json::Value::Object(options);
        }
        if include_think {
            payload["think"] = json!(false);
        }
        payload
    };

    let mut resp = cli
        .post(format!("{}/api/chat", crate::paths::ollama_base()))
        .json(&build_payload(true))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;

    // think-capability fallback (mirrors lib.rs ollama_chat): older ollama or
    // models without thinking support reject the field with a 400.
    if resp.status().as_u16() == 400 {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if body.to_lowercase().contains("think") {
            log(app, tag, "400 mentions 'think' — retrying without the field");
            resp = cli
                .post(format!("{}/api/chat", crate::paths::ollama_base()))
                .json(&build_payload(false))
                .send()
                .await
                .map_err(|e| format!("retry request failed: {e}"))?;
        } else {
            return Err(format!("HTTP {status}: {}", truncate(&body, 200)));
        }
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {}", truncate(&body, 200)));
    }

    // NDJSON stream → events. reqwest Response::chunk() needs no extra
    // cargo features (bytes_stream would need "stream").
    let mut buf = String::new();
    let mut first_seen = false;
    let t0 = Instant::now();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| format!("stream read failed: {e}"))?;
        let Some(bytes) = chunk else { break };
        buf.push_str(&String::from_utf8_lossy(&bytes));
        // process every complete line in the buffer
        while let Some(pos) = buf.find('\n') {
            let line: String = buf.drain(..=pos).collect();
            match parse_stream_line(&line) {
                StreamPiece::Tok(t) => {
                    if !first_seen {
                        first_seen = true;
                        emit(app, json!({
                            "type": "first", "tag": tag,
                            "ms": (t0.elapsed().as_secs_f64() * 1000.0).round()
                        }));
                    }
                    emit(app, json!({ "type": "tok", "tag": tag, "text": t }));
                }
                StreamPiece::End { tail, metrics } => {
                    if !tail.is_empty() {
                        emit(app, json!({ "type": "tok", "tag": tag, "text": tail }));
                    }
                    return Ok(metrics);
                }
                StreamPiece::Other => {}
            }
        }
        if COMPARE_STOP.load(Ordering::SeqCst) {
            return Err("stopped by user".into());
        }
    }
    Err("stream ended without a done line".into())
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let cut: String = s.chars().take(n).collect();
        format!("{cut}…")
    }
}

/// Wait until `tag` is gone from /api/ps (keep_alive:0 makes ollama evict on
/// reply; this makes it VISIBLE and certain before the next model loads).
async fn confirm_unload(app: &AppHandle, cli: &reqwest::Client, tag: &str) -> f64 {
    let t0 = Instant::now();
    if !resident_models(cli).await.iter().any(|m| m == tag) {
        return 0.0;
    }
    log(app, tag, "unloading (keep_alive:0)…");
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if !resident_models(cli).await.iter().any(|m| m == tag) {
            let s = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
            log(app, tag, &format!("unloaded — RAM released ({s}s)"));
            return s;
        }
        if t0.elapsed().as_secs() > UNLOAD_CONFIRM_TIMEOUT_S {
            log(
                app,
                tag,
                "WARN still resident after 20s — check MEMORY & CONTROL before the next run",
            );
            return -1.0;
        }
    }
}

async fn compare_loop(app: &AppHandle, spec: &CompareSpec) {
    let total = spec.models.len();
    let dry = dry_run();
    emit(app, json!({ "type": "start", "total": total, "dry": dry }));
    if dry {
        log(app, "", "TULPA_COMPARE_DRY=1 — synthetic run, ZERO model loads");
    }
    let (mut ok, mut err, mut skip) = (0usize, 0usize, 0usize);
    let cli = client().expect("reqwest client build");

    for (i, tag) in spec.models.iter().enumerate() {
        if COMPARE_STOP.load(Ordering::SeqCst) {
            emit(app, json!({ "type": "row_skip", "tag": tag }));
            skip += 1;
            continue;
        }
        emit(app, json!({ "type": "row_start", "tag": tag, "i": i + 1, "total": total }));
        log(app, tag, &format!("model {}/{} — loading…", i + 1, total));

        let result = if dry {
            tokio::time::sleep(Duration::from_millis(600)).await;
            emit(app, json!({ "type": "first", "tag": tag, "ms": 600.0 }));
            for k in 0..8 {
                if COMPARE_STOP.load(Ordering::SeqCst) {
                    break;
                }
                emit(app, json!({ "type": "tok", "tag": tag,
                    "text": format!("DRY-RUN synthetic token {k} — no model loaded. ") }));
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            Ok(RowMetrics {
                load_ms: 600_000_000.0,
                prompt_eval_count: Some(24),
                prompt_eval_duration: Some(48_000_000.0),
                eval_count: Some(8),
                eval_duration: Some(190_000_000.0),
                done_reason: Some("dry".into()),
            })
        } else {
            run_one(app, &cli, tag, spec).await
        };

        match result {
            Ok(m) => {
                ok += 1;
                let prefill = tps(m.prompt_eval_count, m.prompt_eval_duration);
                let decode = tps(m.eval_count, m.eval_duration);
                emit(app, json!({
                    "type": "row_done", "tag": tag,
                    "load_s": (m.load_ms / 1e9 * 10.0).round() / 10.0,
                    "prompt_tokens": m.prompt_eval_count,
                    "prefill_tps": prefill,
                    "out_tokens": m.eval_count,
                    "decode_tps": decode,
                    "done_reason": m.done_reason,
                }));
                if !dry {
                    let _ = confirm_unload(app, &cli, tag).await;
                }
            }
            Err(e) => {
                err += 1;
                emit(app, json!({ "type": "row_err", "tag": tag, "error": e }));
            }
        }
    }
    emit(app, json!({
        "type": "all_done", "ok": ok, "err": err, "skip": skip,
        "stopped": COMPARE_STOP.load(Ordering::SeqCst),
    }));
}

/// Fire a sequential comparison. Returns immediately (`{started:true}`) —
/// everything else arrives as `compare://evt` events. One runner at a time.
#[tauri::command]
pub async fn compare_run(
    app: AppHandle,
    spec: CompareSpec,
) -> Result<serde_json::Value, String> {
    if spec.models.is_empty() {
        return Err("no models selected".into());
    }
    if spec.prompt.trim().is_empty() {
        return Err("empty prompt".into());
    }
    if COMPARE_RUNNING.swap(true, Ordering::SeqCst) {
        return Err("a comparison is already running — STOP it first".into());
    }
    COMPARE_STOP.store(false, Ordering::SeqCst);
    let n_models = spec.models.len();
    tauri::async_runtime::spawn(async move {
        compare_loop(&app, &spec).await;
        COMPARE_RUNNING.store(false, Ordering::SeqCst);
    });
    Ok(json!({ "started": true, "models": n_models }))
}

/// Stop after the current stream ends (rows not yet started are skipped).
#[tauri::command]
pub async fn compare_stop() -> Result<String, String> {
    COMPARE_STOP.store(true, Ordering::SeqCst);
    Ok("stop requested — finishing the current model's reply, then halting".into())
}

// ---------------- tests ----------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tok_line() {
        let line = r#"{"model":"x","message":{"role":"assistant","content":"Hel"},"done":false}"#;
        assert_eq!(parse_stream_line(line), StreamPiece::Tok("Hel".into()));
    }

    #[test]
    fn parses_done_line_with_metrics_and_tail() {
        let line = r#"{"message":{"content":"!"},"done":true,"done_reason":"stop","load_duration":8300000000.0,"prompt_eval_count":8,"prompt_eval_duration":71000000.0,"eval_count":3,"eval_duration":55000000.0}"#;
        match parse_stream_line(line) {
            StreamPiece::End { tail, metrics } => {
                assert_eq!(tail, "!");
                assert_eq!(metrics.eval_count, Some(3));
                assert_eq!(metrics.done_reason.as_deref(), Some("stop"));
                assert_eq!(tps(Some(8), Some(71_000_000.0)), Some(112.7));
            }
            other => panic!("expected End, got {other:?}"),
        }
    }

    #[test]
    fn ignores_blank_and_garbage() {
        assert_eq!(parse_stream_line(""), StreamPiece::Other);
        assert_eq!(parse_stream_line("not json"), StreamPiece::Other);
        // done:false with no content (ollama keepalive shape)
        assert_eq!(
            parse_stream_line(r#"{"model":"x","done":false}"#),
            StreamPiece::Other
        );
    }

    #[test]
    fn tps_guards() {
        assert_eq!(tps(None, Some(1.0)), None);
        assert_eq!(tps(Some(0), Some(1.0)), None);
        assert_eq!(tps(Some(10), Some(0.0)), None);
        assert_eq!(tps(Some(48), Some(1_000_000_000.0)), Some(48.0));
    }

    #[test]
    fn truncates_by_chars() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("abcdef", 3), "abc…");
    }
}
