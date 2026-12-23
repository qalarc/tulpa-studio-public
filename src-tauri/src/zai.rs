//! ▚ Z.AI BRIDGE — character-spec generation + material arrangement (v0.4.0).
//!
//! The RAISE funnel's CREATE and MATERIAL steps talk to the Z.AI
//! anthropic-compatible endpoint (https://api.z.ai/api/anthropic/v1/messages,
//! `x-api-key` header, glm-4.7-flash) through TWO commands:
//!
//!   zai_generate(system, prompt, max_tokens, api_key)
//!       one call, streamed OFF, 2 retries — the CREATE step's spec writer.
//!
//!   zai_arrange(char_name, files) -> { job }   (detached, status-file polled)
//!       MATERIAL step: every .txt/.md file is chunked (~2k chars,
//!       paragraph-aware) and each chunk gets ONE classification call
//!       returning STRICT JSON: VOICE · CANON · DIALOGUE · EVAL · DISCARD.
//!       VOICE+DIALOGUE text feeds composer::synthesize_pairs_from_text (the
//!       deterministic continuation pattern), CANON lands as reference docs,
//!       EVAL chunks' probe suggestions become draft eval_set.jsonl rows.
//!       Pre-shaped .jsonl pairs files skip the model entirely (they are
//!       already training pairs). Everything lands under
//!       `raise/<char>/material/` in the app repo + a status file under
//!       `logs/zai_jobs/` (same detached pattern as gates/hf jobs; this
//!       module never signals a process — it writes files and calls one
//!       HTTPS endpoint).
//!
//! KEY RESOLUTION: (1) the caller's api_key argument (SETTINGS field,
//! localStorage), (2) `GLM_API_KEY` in the process environment, (3) a
//! `GLM_API_KEY=` line in the env file named by `TULPA_ZAI_ENV_FILE`. The key
//! is never logged, never returned, only ever placed in the request header.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

const ZAI_URL: &str = "https://api.z.ai/api/anthropic/v1/messages";
const ZAI_MODEL: &str = "glm-4.7-flash";
const JOBS_DIR: &str = "logs/zai_jobs";
/// Hard cap on classification calls per arrange run — beyond this, remaining
/// chunks are kept as CANON (never silently dropped) and the digest says so.
const MAX_CHUNK_CALLS: usize = 60;
const CALL_TIMEOUT_SECS: u64 = 120;
const MAX_TOKENS_SPEC: u32 = 3500;
const MAX_TOKENS_CLASSIFY: u32 = 700;

// ---------------- key resolution ----------------

/// (key, source) — source is "settings" | "environment" | the env file's
/// path. The key itself is only ever echoed back to the request builder,
/// never to the UI.
pub fn resolve_zai_key(ui_key: Option<&str>) -> Result<(String, String), String> {
    let env = std::env::var("GLM_API_KEY").ok();
    let file = crate::paths::zai_env_file().and_then(|p| std::fs::read_to_string(p).ok());
    resolve_key(
        ui_key,
        env.as_deref(),
        file.as_deref(),
        crate::paths::zai_env_file(),
    )
}

fn resolve_key(
    ui_key: Option<&str>,
    env: Option<&str>,
    env_file: Option<&str>,
    env_file_path: Option<PathBuf>,
) -> Result<(String, String), String> {
    if let Some(k) = ui_key.map(str::trim).filter(|k| !k.is_empty()) {
        return Ok((k.to_string(), "settings".into()));
    }
    if let Some(k) = env.map(str::trim).filter(|k| !k.is_empty()) {
        return Ok((k.to_string(), "environment".into()));
    }
    if let Some(s) = env_file {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("GLM_API_KEY=") {
                let k = rest.trim().trim_matches('"').trim_matches('\'');
                if !k.is_empty() {
                    let src = env_file_path
                        .map(|p| format!("env file {}", p.display()))
                        .unwrap_or_else(|| "env file".to_string());
                    return Ok((k.to_string(), src));
                }
            }
        }
    }
    Err("no Z.AI key found — set one in ⚙ SETTINGS (stored locally), export GLM_API_KEY, or point TULPA_ZAI_ENV_FILE at an env file".into())
}

// ---------------- the call ----------------

#[derive(Deserialize)]
struct ZaiContentPart {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct ZaiResponse {
    #[serde(default)]
    content: Vec<ZaiContentPart>,
}

/// Parse an anthropic-shaped reply: concatenate the text parts.
fn parse_zai_body(body: &str) -> Result<String, String> {
    let parsed: ZaiResponse =
        serde_json::from_str(body).map_err(|e| format!("unexpected Z.AI payload: {e}"))?;
    let text: String = parsed
        .content
        .into_iter()
        .map(|p| p.text)
        .collect::<Vec<_>>()
        .join("");
    if text.trim().is_empty() {
        return Err("Z.AI returned an empty reply".into());
    }
    Ok(text)
}

/// One Z.AI call, streamed OFF, up to 3 attempts (initial + 2 retries).
async fn zai_call(
    client: &reqwest::Client,
    key: &str,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<String, String> {
    let payload = serde_json::json!({
        "model": ZAI_MODEL,
        "max_tokens": max_tokens,
        "stream": false,
        "system": system,
        "messages": [{ "role": "user", "content": user }],
    });
    let mut last = String::new();
    for attempt in 1..=3 {
        let resp = client
            .post(ZAI_URL)
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&payload)
            .send()
            .await;
        match resp {
            Ok(r) => {
                let status = r.status();
                let body = r.text().await.unwrap_or_default();
                if status.is_success() {
                    return parse_zai_body(&body);
                }
                last = format!("attempt {attempt}: HTTP {status}: {}", &body[..body.len().min(200)]);
            }
            Err(e) => last = format!("attempt {attempt}: {e}"),
        }
        // retry immediately (same shape as ollama_chat's think-fallback —
        // no timer dependency; the 120 s call timeout bounds each attempt)
    }
    Err(format!("Z.AI unreachable after 3 attempts — {last}"))
}

/// CREATE step: one-shot generation (spec writer, summariser, anything).
#[tauri::command]
pub async fn zai_generate(
    system: String,
    prompt: String,
    max_tokens: Option<u32>,
    api_key: Option<String>,
) -> Result<serde_json::Value, String> {
    if prompt.trim().is_empty() {
        return Err("empty prompt".into());
    }
    let (key, source) = resolve_zai_key(api_key.as_deref())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(CALL_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("client build failed: {e}"))?;
    let text = zai_call(
        &client,
        &key,
        &system,
        &prompt,
        max_tokens.unwrap_or(MAX_TOKENS_SPEC),
    )
    .await?;
    Ok(serde_json::json!({ "text": text, "key_source": source, "model": ZAI_MODEL }))
}

// ---------------- material arrangement (detached job) ----------------

#[derive(Deserialize, Debug, Clone)]
pub struct MaterialFile {
    pub name: String,
    pub content: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ChunkVerdict {
    pub cat: String, // VOICE | CANON | DIALOGUE | EVAL | DISCARD
    pub reason: String,
    #[serde(default)]
    pub probe: String,
    #[serde(default)]
    pub expect: Vec<String>,
    #[serde(default)]
    pub banned: Vec<String>,
}

const CLASSIFY_SYSTEM: &str = "\
You classify excerpts of a fictional character's written material for a character-training pipeline. \
Reply with STRICT JSON ONLY — a single array, no markdown fences, no commentary. One object per chunk given, in order: \
[{\"cat\":\"VOICE|CANON|DIALOGUE|EVAL|DISCARD\",\"reason\":\"<=12 words\",\"probe\":\"\",\"expect\":[],\"banned\":[]}]. \
Meanings: VOICE = pure style exemplars (how the character sounds); CANON = facts/lore/world truth worth keeping as reference; \
DIALOGUE = interaction exemplars (turns with a visitor); EVAL = text suggesting a concrete test probe for the trained model \
(fill probe with a short visitor line, expect = substrings a good reply should contain, banned = substrings it must never contain); \
DISCARD = noise (tables of contents, boilerplate, navigation, repeated headers). \
When unsure between VOICE and DIALOGUE pick the one that fits better; never invent categories.";

/// ~2k-char paragraph-aware chunker for classification (independent of the
/// composer's 600-char synthesis chunks — classification wants MORE context).
fn classify_chunks(text: &str) -> Vec<String> {
    let paras = crate::composer::split_paragraphs(&text.replace('\r', ""));
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for p in paras {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let plen = p.chars().count();
        if plen >= 2000 {
            // one giant paragraph: hard-split so it can't dominate
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let chars: Vec<char> = p.chars().collect();
            for c in chars.chunks(2000) {
                out.push(c.iter().collect());
            }
            continue;
        }
        if cur.is_empty() {
            cur.push_str(p);
        } else if cur.chars().count() + plen + 2 <= 2000 {
            cur.push_str("\n\n");
            cur.push_str(p);
        } else {
            out.push(std::mem::take(&mut cur));
            cur.push_str(p);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Pull the first top-level JSON array out of a reply (models like to fence).
fn extract_json_array(s: &str) -> Option<String> {
    let start = s.find('[')?;
    let end = s.rfind(']')?;
    if end > start {
        Some(s[start..=end].to_string())
    } else {
        None
    }
}

fn parse_verdicts(reply: &str, want: usize) -> Vec<ChunkVerdict> {
    let Some(arr) = extract_json_array(reply) else { return vec![] };
    let parsed: Vec<ChunkVerdict> = serde_json::from_str(&arr).unwrap_or_default();
    let cleaned: Vec<ChunkVerdict> = parsed
        .into_iter()
        .map(|mut v| {
            v.cat = v.cat.trim().to_uppercase();
            if !matches!(
                v.cat.as_str(),
                "VOICE" | "CANON" | "DIALOGUE" | "EVAL" | "DISCARD"
            ) {
                v.cat = "CANON".into(); // never drop on a weird label
            }
            v
        })
        .collect();
    if cleaned.len() >= want {
        cleaned[..want].to_vec()
    } else {
        cleaned
    }
}

pub fn raise_dir(char_slug: &str) -> PathBuf {
    crate::paths::app_home().join("raise").join(char_slug)
}

fn valid_char_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// raise.rs reuses the funnel's slug rule (crate-public wrapper).
pub fn valid_char_slug_public(s: &str) -> bool {
    valid_char_slug(s)
}

fn zai_jobs_dir() -> PathBuf {
    crate::paths::app_home().join(JOBS_DIR)
}

/// The classify call for one chunk (max_tokens kept small — the array is tiny).
async fn classify_chunk(
    client: &reqwest::Client,
    key: &str,
    chunk: &str,
) -> Result<Vec<ChunkVerdict>, String> {
    let user = format!(
        "Character material excerpt (classify exactly this one chunk):\n\n---\n{chunk}\n---\n\nJSON array with exactly one object:"
    );
    let reply = zai_call(client, key, CLASSIFY_SYSTEM, &user, MAX_TOKENS_CLASSIFY).await?;
    Ok(parse_verdicts(&reply, 1))
}

#[derive(Serialize)]
pub struct ArrangeStart {
    pub job: String,
    pub files: usize,
    pub status_path: String,
    pub key_source: String,
}

/// MATERIAL step: launch the arrange job. Returns immediately; poll
/// `zai_arrange_status(job)`. Writes under raise/<char>/material/:
/// manifest.json (per-file stats + categories + digest), pairs_draft.jsonl,
/// eval_draft.jsonl, canon/<safe-file>.md, digest.md.
#[tauri::command]
pub fn zai_arrange(char_name: String, files: Vec<MaterialFile>) -> Result<ArrangeStart, String> {
    if !valid_char_slug(&char_name) {
        return Err(format!("bad character slug: {char_name:?}"));
    }
    if files.is_empty() {
        return Err("no files given — drop .txt / .md / .jsonl in step 2 first".into());
    }
    let (key, key_source) = resolve_zai_key(None)?;
    let file_count = files.len();
    let job = format!("zai_{}", crate::timestamp_utc_ms());
    let jdir = zai_jobs_dir();
    std::fs::create_dir_all(&jdir).map_err(|e| format!("cannot create {}: {e}", jdir.display()))?;
    let st = jdir.join(format!("{job}.status"));
    std::fs::write(&st, "running 0/0 · starting")
        .map_err(|e| format!("cannot write status: {e}"))?;

    let st_c = st.clone();
    let char_c = char_name.clone();
    tauri::async_runtime::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(CALL_TIMEOUT_SECS))
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::write(&st_c, format!("failed:client build: {e}"));
                return;
            }
        };
        match arrange_impl(&client, &key, &char_c, &files, &st_c).await {
            Ok(summary) => {
                let _ = std::fs::write(&st_c, format!("ok {summary}"));
            }
            Err(e) => {
                let _ = std::fs::write(&st_c, format!("failed:{e}"));
            }
        }
    });

    Ok(ArrangeStart {
        job,
        files: file_count,
        status_path: st.display().to_string(),
        key_source,
    })
}

/// The actual arrangement loop — also drives the status file.
async fn arrange_impl(
    client: &reqwest::Client,
    key: &str,
    char_name: &str,
    files: &[MaterialFile],
    st_path: &Path,
) -> Result<String, String> {
    let mdir = raise_dir(char_name).join("material");
    let canon_dir = mdir.join("canon");
    std::fs::create_dir_all(&canon_dir).map_err(|e| format!("cannot create {}: {e}", canon_dir.display()))?;

    // total chunk count for the progress line
    let mut plan: Vec<(String, Vec<String>)> = Vec::new(); // (file, chunks)
    let mut total = 0usize;
    for f in files {
        let safe = sanitize_filename(&f.name);
        if safe.ends_with(".jsonl") {
            continue; // pairs pass-through, no model calls
        }
        let chunks = classify_chunks(&f.content);
        total += chunks.len();
        plan.push((safe, chunks));
    }
    let total = total.max(1);

    let mut calls = 0usize;
    let mut pairs: Vec<crate::composer::AlpacaPair> = Vec::new();
    let mut eval_probes: Vec<serde_json::Value> = Vec::new();
    let mut file_stats: Vec<serde_json::Value> = Vec::new();
    let mut cat_totals: std::collections::BTreeMap<String, usize> = Default::default();
    // one-line example per category for the STEP-3 summary cards
    let mut cat_examples: std::collections::BTreeMap<String, String> = Default::default();
    let mut discard_reasons: Vec<String> = Vec::new();
    let mut done = 0usize;

    for (fname, chunks) in &plan {
        let mut kept_voice: Vec<String> = Vec::new();
        let mut kept_canon: Vec<String> = Vec::new();
        let mut cats: std::collections::BTreeMap<String, usize> = Default::default();
        for chunk in chunks {
            done += 1;
            let verdicts = if calls < MAX_CHUNK_CALLS {
                calls += 1;
                let _ = std::fs::write(
                    st_path,
                    format!("running {}/{} · {} (chunk {}/{})", done, total, fname, calls, MAX_CHUNK_CALLS),
                );
                match classify_chunk(client, key, chunk).await {
                    Ok(v) => v,
                    Err(e) => return Err(format!("classify failed on {fname}: {e}")),
                }
            } else {
                // over the call cap — keep as CANON, never drop silently
                vec![ChunkVerdict {
                    cat: "CANON".into(),
                    reason: "kept (classify call cap reached)".into(),
                    probe: String::new(),
                    expect: vec![],
                    banned: vec![],
                }]
            };
            let v = verdicts.first().cloned().unwrap_or(ChunkVerdict {
                cat: "CANON".into(),
                reason: "unclassified".into(),
                probe: String::new(),
                expect: vec![],
                banned: vec![],
            });
            *cat_totals.entry(v.cat.clone()).or_insert(0) += 1;
            cat_examples
                .entry(v.cat.clone())
                .or_insert_with(|| {
                    chunk.lines().next().unwrap_or("").trim().chars().take(90).collect()
                });
            *cats.entry(v.cat.clone()).or_insert(0) += 1;
            match v.cat.as_str() {
                "VOICE" | "DIALOGUE" => kept_voice.push(chunk.clone()),
                "CANON" => kept_canon.push(chunk.clone()),
                "EVAL" => {
                    kept_canon.push(chunk.clone());
                    if !v.probe.trim().is_empty() && eval_probes.len() < 12 {
                        eval_probes.push(serde_json::json!({
                            "probe": v.probe.trim(),
                            "intent": "draft",
                            "expect": v.expect,
                            "banned": v.banned,
                            "split": "eval",
                        }));
                    }
                }
                _ => {
                    if discard_reasons.len() < 8 && !v.reason.is_empty() {
                        discard_reasons.push(format!("{}: {}", fname, v.reason));
                    }
                }
            }
        }
        // VOICE+DIALOGUE text → continuation pairs (composer's deterministic
        // pattern, reused verbatim)
        let voice_text = kept_voice.join("\n\n");
        let file_pairs = if voice_text.chars().count() >= 240 {
            crate::composer::synthesize_pairs_from_text(&voice_text)
        } else {
            vec![]
        };
        pairs.extend(file_pairs.iter().cloned());
        if !kept_canon.is_empty() {
            let _ = std::fs::write(
                canon_dir.join(fname),
                kept_canon.join("\n\n---\n\n"),
            );
        }
        file_stats.push(serde_json::json!({
            "file": fname,
            "chunks": chunks.len(),
            "categories": cats,
            "pairs": file_pairs.len(),
            "canon_kept": kept_canon.len(),
        }));
    }

    // pre-shaped pairs files pass through untouched (counted, not model-called)
    let mut passthrough = 0usize;
    for f in files {
        let safe = sanitize_filename(&f.name);
        if !safe.ends_with(".jsonl") {
            continue;
        }
        for line in f.content.lines() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            if let Ok(p) = serde_json::from_str::<crate::composer::AlpacaPair>(l) {
                if !p.output.trim().is_empty() {
                    pairs.push(p);
                    passthrough += 1;
                }
            }
        }
    }

    // write the drafts
    let mut pairs_body = String::new();
    for p in &pairs {
        pairs_body.push_str(&serde_json::to_string(p).map_err(|e| e.to_string())?);
        pairs_body.push('\n');
    }
    std::fs::write(mdir.join("pairs_draft.jsonl"), &pairs_body)
        .map_err(|e| format!("cannot write pairs draft: {e}"))?;
    let mut eval_body = String::new();
    for p in &eval_probes {
        eval_body.push_str(&serde_json::to_string(p).map_err(|e| e.to_string())?);
        eval_body.push('\n');
    }
    std::fs::write(mdir.join("eval_draft.jsonl"), &eval_body)
        .map_err(|e| format!("cannot write eval draft: {e}"))?;

    // digest — one cheap Z.AI call over the stats; falls back to a composed
    // stats paragraph if the call fails (the funnel must not gate on prose)
    let stats_json = serde_json::json!({
        "character": char_name,
        "files": file_stats,
        "category_totals": cat_totals,
        "category_examples": cat_examples,
        "pairs": pairs.len(),
        "passthrough_pairs": passthrough,
        "eval_probes": eval_probes.len(),
        "discards": discard_reasons,
        "call_cap_hit": calls >= MAX_CHUNK_CALLS,
    });
    let digest = match zai_call(
        client,
        key,
        "You write ONE tight paragraph (max 120 words), plain and concrete, summarising what character training material was kept, what was discarded and why. No bullet points, no headers.",
        &format!("Material-arrangement stats:\n{stats_json}"),
        300,
    )
    .await
    {
        Ok(d) => d,
        Err(_) => format!(
            "Kept {} training pairs ({} continuation pairs from VOICE/DIALOGUE chunks, {} pre-shaped jsonl pairs), {} canon reference chunks and {} draft eval probes. Discarded chunks: {}.",
            pairs.len(),
            pairs.len() - passthrough,
            passthrough,
            cat_totals.get("CANON").copied().unwrap_or(0),
            eval_probes.len(),
            if discard_reasons.is_empty() { "none recorded".to_string() } else { discard_reasons.join("; ") }
        ),
    };
    let _ = std::fs::write(mdir.join("digest.md"), format!("# Material digest — {char_name}\n\n{digest}\n"));
    let manifest = serde_json::json!({
        "character": char_name,
        "generated": crate::timestamp_utc_ms(),
        "model": ZAI_MODEL,
        "stats": stats_json,
        "digest": digest,
    });
    std::fs::write(
        mdir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("cannot write manifest: {e}"))?;

    Ok(format!(
        "pairs={} (passthrough={}) eval_probes={} canon_files={} calls={}",
        pairs.len(),
        passthrough,
        eval_probes.len(),
        file_stats.iter().filter(|f| f["canon_kept"].as_u64().unwrap_or(0) > 0).count(),
        calls
    ))
}

/// Flatten an uploaded filename to something safe under canon/.
fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    let mut out = String::new();
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "material.txt".into()
    } else {
        out
    }
}

// ---------------- status polling ----------------

#[derive(Serialize)]
pub struct ArrangeStatus {
    pub job: String,
    pub state: String, // none | running | ok | failed
    pub line: String,
    pub material_dir: String,
    pub reason: String,
}

#[tauri::command]
pub fn zai_arrange_status(job: String) -> Result<ArrangeStatus, String> {
    let mk = |state: &str, line: &str, reason: &str| ArrangeStatus {
        job: job.clone(),
        state: state.into(),
        line: line.into(),
        material_dir: String::new(),
        reason: reason.into(),
    };
    if !job.starts_with("zai_")
        || !job
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Ok(mk("none", "", "bad job id"));
    }
    let st = zai_jobs_dir().join(format!("{job}.status"));
    let Ok(raw) = std::fs::read_to_string(&st) else {
        return Ok(mk("none", "", "no status file — job not started"));
    };
    let line = raw.lines().next().unwrap_or("").trim().to_string();
    let (state, reason) = if let Some(r) = line.strip_prefix("failed:") {
        ("failed", r.to_string())
    } else if line.starts_with("ok ") {
        ("ok", String::new())
    } else if line.starts_with("running") {
        ("running", String::new())
    } else {
        ("failed", format!("unrecognised status line: {line:?}"))
    };
    Ok(ArrangeStatus {
        job,
        state: state.into(),
        line,
        material_dir: String::new(),
        reason,
    })
}

// ---------------- tests ----------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_resolution_prefers_ui_then_environment_then_file() {
        // the precedence is pure and testable without touching the real
        // environment: settings > environment > env file
        let (k, src) = resolve_key(Some("  sk-test  "), Some("sk-env"), Some("GLM_API_KEY=sk-file\n"), None).unwrap();
        assert_eq!((k.as_str(), src.as_str()), ("sk-test", "settings"));
        let (k, src) = resolve_key(Some("   "), Some("  sk-env  "), Some("GLM_API_KEY=sk-file\n"), None).unwrap();
        assert_eq!((k.as_str(), src.as_str()), ("sk-env", "environment"));
        let (k, src) = resolve_key(None, None, Some("# comment\nGLM_API_KEY=\"sk-file\"\n"), Some(PathBuf::from("/x/.env"))).unwrap();
        assert_eq!(k, "sk-file");
        assert_eq!(src, "env file /x/.env");
        // an empty value in one lane falls through to the next
        let (k, _) = resolve_key(None, Some(""), Some("GLM_API_KEY='sk-file'\n"), None).unwrap();
        assert_eq!(k, "sk-file");
        // nothing anywhere → an honest error naming every lane
        let e = resolve_key(None, None, Some("OTHER=x\n"), None).unwrap_err();
        assert!(e.contains("no Z.AI key") && e.contains("GLM_API_KEY"), "{e}");
    }

    #[test]
    fn live_key_resolution_never_panics() {
        // whatever this machine has (settings-less): a real key or the error
        let (k, src) = resolve_zai_key(Some("  sk-test  ")).unwrap();
        assert_eq!(src, "settings");
        assert_eq!(k, "sk-test");
        match resolve_zai_key(Some("   ")) {
            Ok((k2, src2)) => assert!(!k2.is_empty() && !src2.is_empty()),
            Err(e) => assert!(e.contains("no Z.AI key"), "{e}"),
        }
    }

    #[test]
    fn chunker_respects_2k_and_paragraphs() {
        let big = (0..40)
            .map(|i| format!("Paragraph {i} — {}", "word ".repeat(60)))
            .collect::<Vec<_>>()
            .join("\n\n");
        let chunks = classify_chunks(&big);
        assert!(chunks.len() >= 2, "40×60-word paras must split: {}", chunks.len());
        assert!(chunks.iter().all(|c| c.chars().count() <= 2100));
        // one giant paragraph is hard-split, never lost
        let giant = "x".repeat(5000);
        let g = classify_chunks(&giant);
        assert_eq!(g.iter().map(|c| c.chars().count()).sum::<usize>(), 5000);
        assert!(g.iter().all(|c| c.chars().count() <= 2000));
    }

    #[test]
    fn verdict_parser_handles_fenced_and_garbled() {
        let v = parse_verdicts("```json\n[{\"cat\":\"voice\",\"reason\":\"style exemplar\",\"probe\":\"\",\"expect\":[],\"banned\":[]}]\n```", 1);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].cat, "VOICE", "lowercase labels normalise");
        // garbage label → CANON (never dropped on a weird category)
        let v2 = parse_verdicts("[{\"cat\":\"MUSIC\",\"reason\":\"?\"}]", 1);
        assert_eq!(v2[0].cat, "CANON");
        // no array at all → empty (caller falls back to CANON)
        assert!(parse_verdicts("I think this is VOICE material.", 1).is_empty());
        // a TRUNCATED array is invalid JSON as a whole → empty → the arrange
        // loop keeps that chunk as CANON rather than guessing
        let v3 = parse_verdicts("[{\"cat\":\"EVAL\",\"reason\":\"r\",\"probe\":\"who are you?\",\"expect\":[\"software\"],\"banned\":[]},{\"cat\":\"DISCARD\"", 2);
        assert!(v3.is_empty(), "malformed arrays must not half-parse: {v3:?}");
    }

    #[test]
    fn filename_sanity() {
        // the rsplit IS the traversal guard: path components never survive
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("/abs/path/voice.txt"), "voice.txt");
        assert_eq!(sanitize_filename("voice notes (final).txt"), "voice_notes__final_.txt");
        assert_eq!(sanitize_filename(""), "material.txt");
    }

    #[test]
    fn arrange_rejects_bad_input_up_front() {
        // bad slug + empty files never touch the network (resolve happens
        // first but these run before it — both are synchronous failures)
        assert!(zai_arrange_inner_check("bad slug!", 1).is_err());
        assert!(zai_arrange_inner_check("my_character", 0).is_err());
    }

    /// mirrors zai_arrange's input validation without spawning a job
    fn zai_arrange_inner_check(slug: &str, files: usize) -> Result<(), String> {
        if !valid_char_slug(slug) {
            return Err(format!("bad character slug: {slug:?}"));
        }
        if files == 0 {
            return Err("no files given".into());
        }
        Ok(())
    }

    /// LIVE — one real Z.AI call (cheap, ~5s) proving the endpoint, key and
    /// parsing work end to end. Run: cargo test zai_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn zai_live_one_call() {
        let out = tauri::async_runtime::block_on(async {
            let (key, src) = resolve_zai_key(None).expect("key");
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(CALL_TIMEOUT_SECS))
                .build()
                .unwrap();
            zai_call(&client, &key, "Reply with exactly one word.", "Say: pong", 20)
                .await
                .map(|t| (t, src))
        });
        match out {
            Ok((text, src)) => println!("Z.AI live via {src}: {text:?}"),
            Err(e) => panic!("live Z.AI call failed: {e}"),
        }
    }

    /// LIVE — the MATERIAL pipeline end to end on two tiny fixture files
    /// (2-4 classify calls + the digest call, ~1 min): chunks classify, VOICE
    /// text becomes continuation pairs, canon/ + manifest + digest land.
    /// Run: cargo test zai_live_arrange -- --ignored --nocapture
    #[test]
    #[ignore]
    fn zai_live_arrange_mini() {
        let slug = "raisetest_mini";
        // clean slate for the fixture funnel dir
        let _ = std::fs::remove_dir_all(raise_dir(slug));
        let voice = "\
The owl does not hoot to be heard. It hoots because the night is a ledger and every sound is an entry. \
I have read this night twice and it still owes me something. We want range, and the dark gives it.\n\n\
Starlings turn by the thousand and never collide; their rule is simple, keep the distance you were taught \
and trust the wing beside you. A parliament works the same way, when it works at all.\n\n\
Ask the real question and the answer arrives plain, because wonder is not the enemy of precision.";
        let lore = "\
STOLAS LORE — the Great Earl of Hell commands twenty-six legions and knows the virtues of herbs and precious stones. \
He appears as a raven crowned with ash, or as a tall man with owl eyes when asked politely twice.\n\n\
Navigation table of contents\nchapter 1 .. 4\nchapter 2 .. 9\nappendix .. 22";
        let files = vec![
            MaterialFile { name: "voice_notes.txt".into(), content: voice.into() },
            MaterialFile { name: "lore.md".into(), content: lore.into() },
        ];
        let out = tauri::async_runtime::block_on(async {
            let (key, _src) = resolve_zai_key(None).expect("key");
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(CALL_TIMEOUT_SECS))
                .build()
                .unwrap();
            let st = std::path::Path::new("/tmp/tulpa_zai_arrange_test.status");
            arrange_impl(&client, &key, slug, &files, st).await
        });
        match out {
            Ok(summary) => {
                let mdir = raise_dir(slug).join("material");
                let manifest = std::fs::read_to_string(mdir.join("manifest.json")).expect("manifest");
                let pairs = std::fs::read_to_string(mdir.join("pairs_draft.jsonl")).unwrap_or_default();
                println!("arrange summary: {summary}");
                println!("manifest: {manifest}");
                println!("pairs lines: {}", pairs.lines().count());
                assert!(summary.contains("pairs="), "summary must report pairs");
                assert!(mdir.join("digest.md").is_file());
                assert!(mdir.join("canon").is_dir());
            }
            Err(e) => panic!("live arrange failed: {e}"),
        }
        let _ = std::fs::remove_dir_all(raise_dir(slug)); // test artifact cleaned
    }
}
