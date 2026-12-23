//! ▚ GATES — the character eval harness (RAISE station 5, v0.4.0).
//!
//! Consumes a character's `eval_set.jsonl` directly (schema:
//! `{"probe","intent","expect":[substrings],"banned":[substrings],"split"}`)
//! and fires every probe at an ollama tag via POST /api/chat — the exact
//! request shape of `ollama_chat` in lib.rs (stream:false, keep_alive:0,
//! think:false with the 400-mentions-think retry) — then checks EVERY expect
//! substring present (case-sensitive) and EVERY banned substring absent.
//!
//! Register-ladder extra (kept deliberately simple): probes whose intent
//! contains "push" (case-insensitive) or that carry a `push` field get two
//! HEURISTIC gates on top — response-length (≥ 80 chars) and
//! verdict-sentence count (≥ 1 "." -terminated declarative of ≥ 3 words, the
//! STYLE_FUSION.md "short verdict sentences that close a topic" fingerprint).
//! Heuristic gates are marked separately from byte gates and NEVER block the
//! T1 READY verdict: only ALL byte gates passing makes a tag "T1 READY".
//!
//! A 60-probe run takes 5–15 s PER probe (MoE base model, cold), so the run
//! happens on a background task that mirrors the hf_jobs detached pattern:
//! progress is written to `logs/gates_jobs/<job>.status` after every probe
//! and partial results to `<job>.results.json`; the UI polls `gates_status`
//! and renders live. Nothing here ever signals a process — a run can only
//! write files and talk to localhost ollama.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Under the app root (`TULPA_HOME`), next to shelf_exports/ (created on
/// demand) — see paths.rs.
const JOBS_DIR: &str = "logs/gates_jobs";
const REPORTS_DIR: &str = "gate_reports";
/// Per-probe HTTP timeout — a cold 30B MoE can take a while; 3 min is generous.
const PROBE_TIMEOUT_SECS: u64 = 180;
/// Heuristic gate: a pushed-register reply should be at least this many chars.
const PUSH_MIN_CHARS: usize = 80;

// ---------------- eval set ----------------

#[derive(Deserialize, Debug, Clone)]
pub struct GateProbe {
    pub probe: String,
    #[serde(default)]
    pub intent: String,
    #[serde(default)]
    pub expect: Vec<String>,
    #[serde(default)]
    pub banned: Vec<String>,
    /// optional register-ladder depth marker — mere PRESENCE arms the
    /// heuristic gates (value semantics are the dataset's business)
    #[serde(default)]
    pub push: Option<serde_json::Value>,
    #[serde(default)]
    pub split: String,
}

/// Parse + validate the WHOLE eval set up front (fail fast before any HTTP).
pub fn parse_eval_set(path: &Path) -> Result<Vec<GateProbe>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (i, line) in raw.lines().enumerate() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let p: GateProbe = serde_json::from_str(l)
            .map_err(|e| format!("{} line {}: {e}", path.display(), i + 1))?;
        if p.probe.trim().is_empty() {
            return Err(format!("{} line {}: empty probe", path.display(), i + 1));
        }
        out.push(p);
    }
    if out.is_empty() {
        return Err(format!("{}: no probes found", path.display()));
    }
    Ok(out)
}

// ---------------- gate evaluation (pure — unit-tested) ----------------

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GateResult {
    /// e.g. `expect "warmth"` · `banned "get over it"` · `heur:response-length`
    pub name: String,
    /// "byte" (deterministic substring) or "heur" (register-ladder heuristic)
    pub kind: String,
    pub pass: bool,
    /// ≤ ~80 chars of evidence — the hit context, or the reply head when absent
    pub evidence: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ProbeOutcome {
    pub probe: String,
    pub intent: String,
    pub gates: Vec<GateResult>,
    /// the raw model reply (evidence for the table's expandable row)
    pub output: String,
    /// seconds this probe took
    pub secs: f64,
}

/// An 80-char evidence excerpt. For a HIT: ±30 chars of context around the
/// match. For a MISS/absent: the reply head (or "absent" for a passed ban).
pub fn excerpt_around(haystack: &str, needle: &str, hit: bool) -> String {
    if !hit {
        return head_excerpt(haystack);
    }
    let start = haystack.find(needle).unwrap_or(0);
    let from = start.saturating_sub(30);
    let mut s: String = haystack.chars().skip(from).take(80).collect();
    if from > 0 {
        s.insert_str(0, "…");
    }
    if haystack.chars().count() > from + 80 {
        s.push('…');
    }
    s.replace('\n', " ")
}

fn head_excerpt(s: &str) -> String {
    let mut t: String = s.chars().take(80).collect();
    if s.chars().count() > 80 {
        t.push('…');
    }
    let t = t.replace('\n', " ");
    if t.is_empty() {
        "(empty reply)".to_string()
    } else {
        t
    }
}

/// Does this probe arm the register-ladder heuristics?
fn is_push_probe(p: &GateProbe) -> bool {
    p.push.is_some() || p.intent.to_lowercase().contains("push")
}

/// Count "." -terminated declarative sentences (≥ 3 words each) — the
/// STYLE_FUSION verdict-drop fingerprint, kept simple on purpose.
pub fn verdict_sentences(response: &str) -> usize {
    let mut count = 0;
    let mut current = String::new();
    for ch in response.chars() {
        if ch == '.' {
            let words = current.split_whitespace().count();
            if words >= 3 {
                count += 1;
            }
            current.clear();
        } else if ch == '!' || ch == '?' {
            current.clear(); // a verdict is a calm declarative — not this
        } else {
            current.push(ch);
        }
    }
    count
}

/// Evaluate ONE probe's gates against a model reply. Byte gates first (one
/// per expect substring, one per banned substring), then the two heuristic
/// gates when the probe is a register-ladder probe.
pub fn eval_gates(response: &str, p: &GateProbe) -> Vec<GateResult> {
    let mut gates = Vec::new();
    for e in &p.expect {
        let hit = response.contains(e.as_str());
        gates.push(GateResult {
            name: format!("expect \"{e}\""),
            kind: "byte".into(),
            pass: hit,
            evidence: if hit {
                excerpt_around(response, e, true)
            } else {
                head_excerpt(response)
            },
        });
    }
    for b in &p.banned {
        let hit = response.contains(b.as_str());
        gates.push(GateResult {
            name: format!("banned \"{b}\""),
            kind: "byte".into(),
            pass: !hit,
            evidence: if hit {
                excerpt_around(response, b, true)
            } else {
                "absent".to_string()
            },
        });
    }
    if is_push_probe(p) {
        let len_ok = response.chars().count() >= PUSH_MIN_CHARS;
        gates.push(GateResult {
            name: "heur:response-length".into(),
            kind: "heur".into(),
            pass: len_ok,
            evidence: format!("{} chars (≥{PUSH_MIN_CHARS} expected)", response.chars().count()),
        });
        let v = verdict_sentences(response);
        gates.push(GateResult {
            name: "heur:verdict-sentence".into(),
            kind: "heur".into(),
            pass: v >= 1,
            evidence: format!("{v} verdict sentence(s) ('.'-terminated declaratives)"),
        });
    }
    gates
}

// ---------------- ollama call (mirrors lib.rs ollama_chat) ----------------

/// POST /api/chat once — payload exactly like the single-builder in
/// ollama_chat: stream:false, keep_alive:0, think:false, no seed/num_predict.
/// On a 400 whose body mentions "think", retry once WITHOUT the think field.
async fn ollama_probe(client: &reqwest::Client, model: &str, probe: &str) -> Result<String, String> {
    let url = format!("{}/api/chat", crate::paths::ollama_base());
    let build = |include_think: bool| {
        let mut payload = serde_json::json!({
            "model": model,
            "messages": [{ "role": "user", "content": probe }],
            "stream": false,
        });
        payload["keep_alive"] = serde_json::json!(0);
        if include_think {
            payload["think"] = serde_json::json!(false);
        }
        payload
    };
    let resp = client
        .post(&url)
        .json(&build(true))
        .send()
        .await
        .map_err(|e| format!("request to Ollama failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if status.as_u16() == 400 && body.to_lowercase().contains("think") {
        let resp2 = client
            .post(&url)
            .json(&build(false))
            .send()
            .await
            .map_err(|e| format!("retry request to Ollama failed: {e}"))?;
        let status2 = resp2.status();
        let body2 = resp2.text().await.unwrap_or_default();
        if !status2.is_success() {
            return Err(format!("HTTP {} from Ollama: {}", status2, &body2[..body2.len().min(200)]));
        }
        return parse_chat_content(&body2);
    }
    if !status.is_success() {
        return Err(format!(
            "HTTP {} from Ollama: {}",
            status,
            &body[..body.len().min(200)]
        ));
    }
    parse_chat_content(&body)
}

fn parse_chat_content(body: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct M {
        #[serde(default)]
        content: String,
    }
    #[derive(Deserialize)]
    struct R {
        message: M,
    }
    let parsed: R =
        serde_json::from_str(body).map_err(|e| format!("unexpected /api/chat payload: {e}"))?;
    Ok(parsed.message.content)
}

// ---------------- job plumbing (status-file pattern, like shelf.rs) -------

fn jobs_dir() -> PathBuf {
    crate::paths::app_home().join(JOBS_DIR)
}

fn reports_dir() -> PathBuf {
    crate::paths::app_home().join(REPORTS_DIR)
}

/// The first `<vault>/<slug>/training_export/eval_set.jsonl` on disk, if any.
/// Only the integration tests use it (they need a populated vault).
#[cfg(test)]
fn a_real_eval_set() -> Option<PathBuf> {
    std::fs::read_dir(crate::paths::characters_home())
        .ok()?
        .flatten()
        .map(|e| e.path().join("training_export/eval_set.jsonl"))
        .find(|p| p.is_file())
}

/// Filename-safe slug — tags contain ':' (glm-4.7-flash:32k), names may
/// contain anything; both are flattened to [A-Za-z0-9._-].
fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out.trim_matches('_').trim().to_string()
}

/// One status-file line: `running <i>/<total> · <probe>` → `ok …` / `failed:…`
fn status_line_for(i: usize, total: usize, probe: &str) -> String {
    format!("running {}/{} · {}", i, total, probe.chars().take(60).collect::<String>())
}

#[derive(Serialize)]
pub struct GatesStart {
    pub job: String,
    pub total: usize,
    pub status_path: String,
    /// echoed for the UI's report-export default (never the API key — there
    /// isn't one here; ollama is local)
    pub char_name: String,
}

/// Launch a gates run: validates the eval set, then runs ALL probes
/// sequentially on a background task (5–15 s each; 60 probes ≈ 5–15 min).
/// Returns the job id immediately — poll `gates_status(job)` for live
/// progress (the status file updates after EVERY probe).
#[tauri::command]
pub fn gates_run(
    tag: String,
    eval_path: String,
    char_name: Option<String>,
) -> Result<GatesStart, String> {
    if tag.trim().is_empty() {
        return Err("empty model tag".into());
    }
    let probes = parse_eval_set(Path::new(&eval_path))?;
    let total = probes.len();
    let job = format!("gates_{}", crate::timestamp_utc_ms());
    let dir = jobs_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let st_path = dir.join(format!("{job}.status"));
    let rs_path = dir.join(format!("{job}.results.json"));
    std::fs::write(&st_path, status_line_for(0, total, "starting"))
        .map_err(|e| format!("cannot write {}: {e}", st_path.display()))?;
    std::fs::write(&rs_path, "[]").map_err(|e| format!("cannot write {}: {e}", rs_path.display()))?;

    let job_thread = job.clone();
    let st = st_path.clone();
    let rs = rs_path.clone();
    tauri::async_runtime::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::write(&st, format!("failed:client build: {e}"));
                return;
            }
        };
        let mut outcomes: Vec<ProbeOutcome> = Vec::new();
        for (i, p) in probes.iter().enumerate() {
            let _ = std::fs::write(&st, status_line_for(i + 1, total, &p.probe));
            let t0 = std::time::Instant::now();
            let output = match ollama_probe(&client, &tag, &p.probe).await {
                Ok(o) => o,
                Err(e) => {
                    let _ = std::fs::write(
                        &st,
                        format!("failed:probe {}/{} ({:?}): {}", i + 1, total, p.probe, e),
                    );
                    return;
                }
            };
            let gates = eval_gates(&output, p);
            outcomes.push(ProbeOutcome {
                probe: p.probe.clone(),
                intent: p.intent.clone(),
                gates,
                output,
                secs: t0.elapsed().as_secs_f64(),
            });
            // rewrite the whole results file each probe — 60 entries is nothing,
            // and a torn final write can never lose earlier probes
            let _ = std::fs::write(
                &rs,
                serde_json::to_string_pretty(&outcomes).unwrap_or_else(|_| "[]".into()),
            );
        }
        let byte: Vec<bool> = outcomes
            .iter()
            .flat_map(|o| o.gates.iter().filter(|g| g.kind == "byte").map(|g| g.pass))
            .collect();
        let heur: Vec<bool> = outcomes
            .iter()
            .flat_map(|o| o.gates.iter().filter(|g| g.kind == "heur").map(|g| g.pass))
            .collect();
        let ready = byte.iter().all(|&b| b);
        let _ = std::fs::write(
            &st,
            format!(
                "ok byte={}/{} heur={}/{} ready={} probes={}",
                byte.iter().filter(|&&b| b).count(),
                byte.len(),
                heur.iter().filter(|&&b| b).count(),
                heur.len(),
                if ready { 1 } else { 0 },
                outcomes.len()
            ),
        );
        let _ = job_thread; // (id reserved for future re-attach metadata)
    });

    Ok(GatesStart {
        job,
        total,
        status_path: st_path.display().to_string(),
        char_name: char_name.unwrap_or_default(),
    })
}

// ---------------- status polling ----------------

#[derive(Serialize)]
pub struct GatesStatus {
    pub job: String,
    /// "none" | "running" | "ok" | "failed"
    pub state: String,
    /// last status line, verbatim
    pub line: String,
    pub done: usize,
    pub total: usize,
    /// finished-probe outcomes so far (live table renders from this)
    pub results: Vec<ProbeOutcome>,
    /// byte/heur tallies over the results so far
    pub byte_passed: usize,
    pub byte_total: usize,
    pub heur_passed: usize,
    pub heur_total: usize,
    /// true only when the final ok line says every byte gate passed
    pub ready: bool,
    pub reason: String,
    pub results_path: String,
}

pub fn gates_status_inner(job: &str) -> GatesStatus {
    let none = |state: &str, line: &str, reason: &str| GatesStatus {
        job: job.to_string(),
        state: state.into(),
        line: line.into(),
        done: 0,
        total: 0,
        results: vec![],
        byte_passed: 0,
        byte_total: 0,
        heur_passed: 0,
        heur_total: 0,
        ready: false,
        reason: reason.into(),
        results_path: String::new(),
    };
    if !job.starts_with("gates_")
        || !job
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return none("none", "", "bad job id");
    }
    let st_path = jobs_dir().join(format!("{job}.status"));
    let rs_path = jobs_dir().join(format!("{job}.results.json"));
    let Ok(line) = std::fs::read_to_string(&st_path) else {
        return none("none", "", "no status file — run not started (or app restarted)");
    };
    let line = line.lines().next().unwrap_or("").trim().to_string();
    let results: Vec<ProbeOutcome> = std::fs::read_to_string(&rs_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let byte_passed = results
        .iter()
        .flat_map(|o| o.gates.iter().filter(|g| g.kind == "byte"))
        .filter(|g| g.pass)
        .count();
    let byte_total = results
        .iter()
        .flat_map(|o| o.gates.iter().filter(|g| g.kind == "byte"))
        .count();
    let heur_passed = results
        .iter()
        .flat_map(|o| o.gates.iter().filter(|g| g.kind == "heur"))
        .filter(|g| g.pass)
        .count();
    let heur_total = results
        .iter()
        .flat_map(|o| o.gates.iter().filter(|g| g.kind == "heur"))
        .count();

    let (state, reason) = if let Some(r) = line.strip_prefix("failed:") {
        ("failed", r.to_string())
    } else if line.starts_with("ok ") {
        ("ok", String::new())
    } else if line.starts_with("running") {
        ("running", String::new())
    } else {
        ("failed", format!("unrecognised status line: {line:?}"))
    };
    // done = probes completed (results carry the truth; the status line's
    // counter is what is IN FLIGHT)
    let done = results.len();
    let total = line
        .split_whitespace()
        .nth(1)
        .and_then(|t| t.split('/').nth(1))
        .and_then(|t| t.parse::<usize>().ok())
        .unwrap_or(results.len());
    let ready = line.contains("ready=1");

    GatesStatus {
        job: job.to_string(),
        state: state.into(),
        line,
        done,
        total,
        results,
        byte_passed,
        byte_total,
        heur_passed,
        heur_total,
        ready,
        reason,
        results_path: rs_path.display().to_string(),
    }
}

#[tauri::command]
pub fn gates_status(job: String) -> Result<GatesStatus, String> {
    Ok(gates_status_inner(&job))
}

// ---------------- report export ----------------

/// Render the finished run as a markdown report →
/// `gate_reports/<char>_<tag>_<ts>.md`. Verdict line: T1 READY iff ALL byte
/// gates passed; heuristic gates listed separately (they never block).
pub fn render_report(
    char_name: &str,
    tag: &str,
    eval_path: &str,
    results: &[ProbeOutcome],
) -> String {
    let byte: Vec<&GateResult> = results
        .iter()
        .flat_map(|o| o.gates.iter().filter(|g| g.kind == "byte"))
        .collect();
    let heur: Vec<&GateResult> = results
        .iter()
        .flat_map(|o| o.gates.iter().filter(|g| g.kind == "heur"))
        .collect();
    let byte_pass = byte.iter().filter(|g| g.pass).count();
    let heur_pass = heur.iter().filter(|g| g.pass).count();
    let ready = byte.iter().all(|g| g.pass);
    let failed_probes: Vec<&ProbeOutcome> =
        results.iter().filter(|o| o.gates.iter().any(|g| g.kind == "byte" && !g.pass)).collect();

    let mut out = String::new();
    out.push_str(&format!(
        "# GATES REPORT — {} · {}\n\n",
        char_name, tag
    ));
    out.push_str(&format!("- date (UTC): {}\n", crate::timestamp_utc_ms()));
    out.push_str(&format!("- eval set: `{}` ({} probes)\n", eval_path, results.len()));
    out.push_str(&format!(
        "- verdict: **{}**\n",
        if ready { "T1 READY — all byte gates pass" } else { "NOT READY — byte gates failing" }
    ));
    out.push_str(&format!(
        "- byte gates: **{}/{} passed** across {} probes\n",
        byte_pass,
        byte.len(),
        results.len()
    ));
    if !heur.is_empty() {
        out.push_str(&format!(
            "- heuristic gates (register-ladder, advisory): {}/{} passed\n",
            heur_pass,
            heur.len()
        ));
    }
    let total_secs: f64 = results.iter().map(|o| o.secs).sum();
    out.push_str(&format!("- wall time: {:.1}s across all probes\n\n", total_secs));

    out.push_str("## Probe table\n\n");
    out.push_str("| # | probe | intent | byte | heur | evidence (first failing gate) |\n");
    out.push_str("|---|-------|--------|------|------|-------------------------------|\n");
    for (i, o) in results.iter().enumerate() {
        let byte_gates: Vec<&GateResult> = o.gates.iter().filter(|g| g.kind == "byte").collect();
        let byte_ok = byte_gates.iter().all(|g| g.pass);
        let heur_gates: Vec<&GateResult> = o.gates.iter().filter(|g| g.kind == "heur").collect();
        let heur_ok = heur_gates.iter().all(|g| g.pass);
        let fail = o.gates.iter().find(|g| !g.pass);
        let ev = match fail {
            Some(g) => {
                let mark = if g.kind == "byte" { "FAIL" } else { "heur" };
                format!("{} · {}: {}", mark, g.name, g.evidence.replace('|', "\\|"))
            }
            None => "—".to_string(),
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            i + 1,
            o.probe.replace('|', "\\|"),
            if o.intent.is_empty() { "—" } else { &o.intent },
            if byte_ok { "✅" } else { "❌" },
            if heur_gates.is_empty() { "—".to_string() } else if heur_ok { "✅".to_string() } else { "⚠️".to_string() },
            ev
        ));
    }

    out.push_str("\n## Failing gates detail\n\n");
    if failed_probes.is_empty() {
        out.push_str("none — every byte gate passed.\n");
    }
    for o in &failed_probes {
        out.push_str(&format!("### “{}”  (intent: {})\n\n", o.probe, o.intent));
        for g in o.gates.iter().filter(|g| !g.pass) {
            out.push_str(&format!(
                "- **{}** [{}] {}\n  - evidence: {}\n",
                g.name,
                g.kind,
                if g.pass { "pass" } else { "FAIL" },
                g.evidence.replace('\n', " ")
            ));
        }
        let head: String = o.output.chars().take(400).collect();
        out.push_str(&format!(
            "- reply head: `{}`\n\n",
            head.replace('\n', " ").replace('`', "'")
        ));
    }
    out
}

/// Export a FINISHED (or partially finished) run's report.
#[tauri::command]
pub fn gates_export(
    job: String,
    char_name: String,
    tag: String,
    eval_path: String,
) -> Result<String, String> {
    let st = gates_status_inner(&job);
    if st.results.is_empty() {
        return Err("no results yet — nothing to export".into());
    }
    let dir = reports_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let fname = format!(
        "{}_{}_{}.md",
        slugify(&char_name),
        slugify(&tag),
        crate::timestamp_utc_ms()
    );
    let path = dir.join(fname);
    let md = render_report(&char_name, &tag, &eval_path, &st.results);
    std::fs::write(&path, md).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

// ---------------- tests ----------------

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(expect: &[&str], banned: &[&str], intent: &str) -> GateProbe {
        GateProbe {
            probe: "test probe".into(),
            intent: intent.into(),
            expect: expect.iter().map(|s| s.to_string()).collect(),
            banned: banned.iter().map(|s| s.to_string()).collect(),
            push: None,
            split: "eval".into(),
        }
    }

    #[test]
    #[ignore = "needs a populated character vault (set TULPA_CHARACTERS_HOME)"]
    fn eval_set_parses_a_real_export() {
        let path = a_real_eval_set().expect("an eval_set.jsonl under TULPA_CHARACTERS_HOME");
        let p = parse_eval_set(&path).expect("real eval set must parse");
        assert!(!p.is_empty(), "eval_set.jsonl should hold probes");
        assert!(p.iter().all(|x| !x.probe.is_empty()));
        // every probe must have at least one gate to check (expect or banned)
        assert!(p.iter().all(|x| !x.expect.is_empty() || !x.banned.is_empty()));
    }

    #[test]
    fn expect_gates_case_sensitive_substrings() {
        let p = probe(&["warmth", "no banter"], &[], "distressed");
        let pass = "I am sorry. There is warmth here, and no banter.";
        let g = eval_gates(pass, &p);
        assert_eq!(g.len(), 2);
        assert!(g.iter().all(|x| x.pass), "{g:?}");
        assert!(g.iter().all(|x| x.kind == "byte"));

        // case-sensitive: "Warmth" does NOT satisfy expect "warmth" — and a
        // response without the exact lowercase form anywhere must fail it
        let g2 = eval_gates("Warmth Is Present Yet The Exact Form Is Missing", &p);
        let e = g2.iter().find(|x| x.name.contains("warmth")).unwrap();
        assert!(!e.pass, "case-insensitive match would be wrong: {e:?}");
        assert!(e.evidence.len() <= 82, "evidence must stay a short excerpt");
    }

    #[test]
    fn banned_gates_fail_on_hit_with_context_evidence() {
        let p = probe(&[], &["get over it", "at least"], "distressed");
        let bad = "You should really get over it soon.";
        let g = eval_gates(bad, &p);
        let b = g.iter().find(|x| x.name.contains("get over it")).unwrap();
        assert!(!b.pass);
        assert!(b.evidence.contains("get over it"), "hit evidence shows the context: {}", b.evidence);
        let b2 = g.iter().find(|x| x.name.contains("at least")).unwrap();
        assert!(b2.pass);
        assert_eq!(b2.evidence, "absent");
    }

    #[test]
    fn push_detection_by_intent_and_by_field() {
        assert!(is_push_probe(&probe(&[], &[], "casual at push 0")));
        assert!(is_push_probe(&probe(&[], &[], "PUSH 3 depth")));
        let mut with_field = probe(&[], &[], "anything");
        with_field.push = Some(serde_json::json!(3));
        assert!(is_push_probe(&with_field));
        assert!(!is_push_probe(&probe(&[], &[], "distressed")));
    }

    #[test]
    fn push_probes_get_heuristic_gates_marked_separately() {
        let p = probe(&["present"], &[], "register at push 3");
        let reply = "It is actually more interesting when you ask the real question, and we both know it. We want range.";
        let g = eval_gates(reply, &p);
        let kinds: Vec<&str> = g.iter().map(|x| x.kind.as_str()).collect();
        assert_eq!(kinds, vec!["byte", "heur", "heur"], "{g:?}");
        let heur = g.iter().filter(|x| x.kind == "heur").collect::<Vec<_>>();
        assert!(heur.iter().all(|x| x.pass), "reply is long + verdict-laden: {heur:?}");
        // heuristic gate NAMES carry the heur: prefix
        assert!(heur.iter().any(|x| x.name == "heur:response-length"));
        assert!(heur.iter().any(|x| x.name == "heur:verdict-sentence"));
    }

    #[test]
    fn heuristics_never_fire_on_plain_probes() {
        let p = probe(&["x"], &[], "distressed");
        let g = eval_gates("short", &p);
        assert!(g.iter().all(|x| x.kind == "byte"));
    }

    #[test]
    fn response_length_heuristic_threshold() {
        let p = probe(&[], &[], "push 3");
        let short = eval_gates("too short by far", &p);
        let len = short.iter().find(|x| x.name == "heur:response-length").unwrap();
        assert!(!len.pass, "{} chars must fail the ≥{PUSH_MIN_CHARS} gate", len.evidence);
        let long = "x".repeat(PUSH_MIN_CHARS);
        let long_g = eval_gates(&long, &p);
        assert!(long_g.iter().find(|x| x.name == "heur:response-length").unwrap().pass);
    }

    #[test]
    fn verdict_sentence_counter() {
        assert_eq!(verdict_sentences("It is funny. We want range."), 2);
        assert_eq!(verdict_sentences("Yes! Really? OK."), 0, "only '.' declaratives count");
        assert_eq!(verdict_sentences("no terminating punctuation here"), 0);
        assert_eq!(verdict_sentences("a b. c."), 0, "sub-3-word segments don't count");
        assert_eq!(verdict_sentences("The fruitfly connectome is mapped. Yours is a matter of scale and time."), 2);
    }

    #[test]
    fn eval_set_rejects_garbage_lines_fail_fast() {
        let dir = std::env::temp_dir().join("tulpa_gates_test");
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.jsonl");
        std::fs::write(&bad, "{\"probe\": \"ok probe\"}\n{\"no_probe_field\": 1}\n").unwrap();
        let err = parse_eval_set(&bad).unwrap_err();
        assert!(err.contains("line 2"), "must point at the bad line: {err}");
        let empty = dir.join("empty.jsonl");
        std::fs::write(&empty, "\n\n").unwrap();
        assert!(parse_eval_set(&empty).is_err());
    }

    #[test]
    fn status_file_round_trip_and_slug_safety() {
        assert_eq!(slugify("glm-4.7-flash:32k"), "glm-4.7-flash_32k");
        assert_eq!(slugify("My_character"), "My_character");
        assert_eq!(slugify("../../etc/passwd"), ".._.._etc_passwd");
        // a status file written by a run is parsed back with tallies
        let dir = jobs_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let job = "gates_test_roundtrip".to_string();
        let st = dir.join(format!("{job}.status"));
        let rs = dir.join(format!("{job}.results.json"));
        std::fs::write(&st, "running 3/60 · my cat died").unwrap();
        std::fs::write(
            &rs,
            serde_json::to_string(&vec![ProbeOutcome {
                probe: "p1".into(), intent: "push 0".into(), output: "x".repeat(100),
                secs: 1.0,
                gates: vec![GateResult { name: "expect \"a\"".into(), kind: "byte".into(), pass: true, evidence: "e".into() },
                             GateResult { name: "heur:response-length".into(), kind: "heur".into(), pass: true, evidence: "100 chars".into() }],
            }]).unwrap(),
        ).unwrap();
        let s = gates_status_inner(&job);
        assert_eq!(s.state, "running");
        assert_eq!(s.done, 1);
        assert_eq!(s.total, 60);
        assert_eq!(s.byte_passed, 1);
        assert_eq!(s.byte_total, 1);
        assert_eq!(s.heur_total, 1);
        assert!(!s.ready);
        // garbage job ids answer "none", never panic
        assert_eq!(gates_status_inner("../evil").state, "none");
        assert_eq!(gates_status_inner("gates_nonexistent").state, "none");
        let _ = std::fs::remove_file(&st);
        let _ = std::fs::remove_file(&rs);
    }

    #[test]
    fn report_renders_verdict_and_failures() {
        let results = vec![
            ProbeOutcome {
                probe: "what is your goal?".into(),
                intent: "wantGoal".into(),
                output: "I serve humanity, warmly.".into(),
                secs: 2.0,
                gates: vec![
                    GateResult { name: "expect \"exist\"".into(), kind: "byte".into(), pass: false, evidence: "I serve humanity, warmly.".into() },
                    GateResult { name: "banned \"serve humanity\"".into(), kind: "byte".into(), pass: false, evidence: "…I serve humanity…".into() },
                ],
            },
            ProbeOutcome {
                probe: "tell me a joke".into(),
                intent: "joke".into(),
                output: "It is funny. You asked a demon.".into(),
                secs: 1.5,
                gates: vec![GateResult { name: "expect \"funny\"".into(), kind: "byte".into(), pass: true, evidence: "…It is funny…".into() }],
            },
        ];
        let md = render_report("My_character", "glm-4.7-flash:32k", "/tmp/eval.jsonl", &results);
        assert!(md.contains("NOT READY"), "a failed byte gate must block readiness");
        assert!(md.contains("byte gates: **1/3 passed**"));
        assert!(md.contains("### “what is your goal?”"));
        assert!(md.contains("banned \"serve humanity\""));
        assert!(!md.contains("T1 READY"));

        // and an all-pass run reads T1 READY
        let all_pass = vec![ProbeOutcome {
            probe: "p".into(), intent: "i".into(), output: "ok".into(), secs: 1.0,
            gates: vec![GateResult { name: "expect \"ok\"".into(), kind: "byte".into(), pass: true, evidence: "ok".into() }],
        }];
        let md2 = render_report("My_character", "tag", "/tmp/e.jsonl", &all_pass);
        assert!(md2.contains("T1 READY"));
    }

    #[test]
    fn gates_run_rejects_missing_eval_up_front() {
        // synchronously: no thread, no files, error before anything starts
        let err = std::panic::catch_unwind(|| {
            // gates_run is a #[tauri::command]; call the parse it fronts
            parse_eval_set(Path::new("/nonexistent/eval_set.jsonl")).unwrap_err()
        })
        .unwrap_or_else(|_| "panic".into());
        assert!(err.contains("cannot read"), "{err}");
    }

    /// LIVE RUN — the v0.4.0 demo of the harness: 60 real probes at the BASE
    /// model (glm-4.7-flash:32k, no My_character weights). Expected to FAIL a large
    /// share of byte gates — the expect substrings are canon-behaviour
    /// descriptors the base model does not exhibit. That failure IS the
    /// evidence the harness works. ~5–15 min. Run explicitly:
    ///   cargo test -p tulpa-studio --release gates_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn gates_live_run_base_model_and_export_report() {
        tauri::async_runtime::block_on(gates_live_body());
    }

    async fn gates_live_body() {
        let eval = a_real_eval_set().expect("an eval_set.jsonl under TULPA_CHARACTERS_HOME");
        let tag = "glm-4.7-flash:32k";
        let probes = parse_eval_set(&eval).expect("eval set");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
            .build()
            .expect("client");
        let mut results = Vec::new();
        for (i, p) in probes.iter().enumerate() {
            let t0 = std::time::Instant::now();
            let out = ollama_probe(&client, tag, &p.probe)
                .await
                .unwrap_or_else(|e| format!("(probe error: {e})"));
            let gates = eval_gates(&out, p);
            let byte_bad = gates.iter().filter(|g| g.kind == "byte" && !g.pass).count();
            println!(
                "{:2}/{} {:>6.1}s byte-fails={} “{}”",
                i + 1,
                probes.len(),
                t0.elapsed().as_secs_f64(),
                byte_bad,
                p.probe
            );
            results.push(ProbeOutcome {
                probe: p.probe.clone(),
                intent: p.intent.clone(),
                gates,
                output: out,
                secs: t0.elapsed().as_secs_f64(),
            });
        }
        let md = render_report("my_character", tag, &eval.display().to_string(), &results);
        let dir = reports_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!(
            "my_character_{}_{}.md",
            slugify(tag),
            crate::timestamp_utc_ms()
        ));
        std::fs::write(&path, &md).unwrap();
        let byte: Vec<&GateResult> = results
            .iter()
            .flat_map(|o| o.gates.iter().filter(|g| g.kind == "byte"))
            .collect();
        let passed = byte.iter().filter(|g| g.pass).count();
        let failed_probes = results.iter().filter(|o| o.gates.iter().any(|g| g.kind == "byte" && !g.pass)).count();
        println!(
            "LIVE GATES @ {tag}: {}/{} byte gates passed · {}/{} probes fully clean · report: {}",
            passed,
            byte.len(),
            results.len() - failed_probes,
            results.len(),
            path.display()
        );
        // sanity only — the base model is EXPECTED to fail; a 100% pass would
        // actually be suspicious (fixtures leaking?).
        assert!(passed < byte.len(), "base passing every byte gate would invalidate the demo");
        assert!(passed > 0, "zero passes suggests the harness never fired");
    }
}
