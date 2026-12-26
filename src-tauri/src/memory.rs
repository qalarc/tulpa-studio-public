//! ▚ MEMORY & CONTROL backend (v0.3.1) — the FOUNDRY memory panel.
//!
//! "computer is about to take off" — this module is the instrumentation that
//! answers WHY, plus the two kill-switches that give the RAM back:
//!
//!   mem_detail()     -> one JSON snapshot: system RAM, trainer RSS + uptime,
//!                       loaded ollama models (GET /api/ps, 2s timeout,
//!                       empty on any failure), swap, 1-min load average.
//!   train_stop()     -> documented clean stop: SIGTERM to
//!                       `llamafactory-cli train` ONLY, SIGKILL fallback 10s
//!                       later if it lingers (armed on a detached thread so
//!                       the button answers instantly). NEVER matches
//!                       anything else — same narrow pattern the FOUNDRY stop
//!                       path has used since v0.2.0.
//!   unload_models()  -> `ollama stop <name>` for every model /api/ps lists.
//!
//! Dry-run guard: TULPA_DRY_STOP=1 (or true) makes train_stop/unload_models
//! LOG exactly what they would kill and touch nothing — so the stop path can
//! be verified live against a REAL training run without aborting it.
//!
//! Platforms (v0.4.55): the memory numbers come from the system on all three
//! — /proc on Linux, sysctl on macOS, GlobalMemoryStatusEx on Windows. The
//! trainer controls are Linux-only, because the trainer is: elsewhere they
//! say so in their usual "nothing to …" words.

use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::time::Duration;

/// The one and only process pattern we are ever allowed to signal. It is
/// deliberately a full `llamafactory-cli train` invocation fragment — no
/// python/ollama/bun/comfy process can ever match it.
const TRAIN_PATTERN: &str = "llamafactory-cli train";


fn dry_stop() -> bool {
    std::env::var("TULPA_DRY_STOP")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

// ---------------- /proc readers (Linux) ----------------

/// Parse /proc/meminfo into { field -> GiB } (values are kB in the file).
#[cfg(target_os = "linux")]
fn meminfo_gib() -> HashMap<String, f64> {
    let mut out = HashMap::new();
    let Ok(s) = std::fs::read_to_string("/proc/meminfo") else {
        return out;
    };
    for line in s.lines() {
        let mut it = line.split_whitespace();
        let (Some(k), Some(v)) = (it.next(), it.next()) else { continue };
        let key = k.trim_end_matches(':').to_string();
        let kb: f64 = v.parse().unwrap_or(0.0);
        out.insert(key, kb * 1024.0 / 1_073_741_824.0);
    }
    out
}

// ---------------- system memory ----------------
//
// Linux reads /proc/meminfo. macOS asks sysctl (hw.memsize, hw.pagesize, the
// vm.page_* counters, vm.swapusage). Windows asks GlobalMemoryStatusEx. One
// shape for all three, so the MEMORY panel, the status line and the MODELS
// host line show real numbers everywhere.

/// Physical memory and swap, in GiB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SystemMemory {
    pub total_gb: f64,
    pub avail_gb: f64,
    pub swap_total_gb: f64,
    pub swap_used_gb: f64,
}

impl SystemMemory {
    /// What an unreadable system reports: zeros, never a guess.
    pub const UNREADABLE: SystemMemory = SystemMemory {
        total_gb: 0.0,
        avail_gb: 0.0,
        swap_total_gb: 0.0,
        swap_used_gb: 0.0,
    };

    #[cfg_attr(target_os = "linux", allow(dead_code))] // Linux reads /proc in GiB
    fn from_bytes(total: u64, avail: u64, swap_total: u64, swap_used: u64) -> SystemMemory {
        const GIB: f64 = 1_073_741_824.0;
        SystemMemory {
            total_gb: total as f64 / GIB,
            avail_gb: avail as f64 / GIB,
            swap_total_gb: swap_total as f64 / GIB,
            swap_used_gb: swap_used as f64 / GIB,
        }
    }
}

/// The system's memory right now. `None` when the system will not say.
pub fn system_memory() -> Option<SystemMemory> {
    platform_memory()
}

/// A string sysctl on macOS (`machdep.cpu.brand_string`): `None` when unset.
#[cfg(target_os = "macos")]
pub(crate) fn macos_sysctl_string(name: &[u8]) -> Option<String> {
    use std::ffi::c_void;
    // the length first, then the bytes
    // SAFETY: a length query, then a buffer of that length.
    unsafe {
        let mut len: libc::size_t = 0;
        if libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
            || len == 0
        {
            return None;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        buf.pop(); // the NUL
        Some(String::from_utf8_lossy(&buf).into_owned())
    }
}

#[cfg(target_os = "linux")]
fn platform_memory() -> Option<SystemMemory> {
    let mi = meminfo_gib();
    let total_gb = mi.get("MemTotal").copied()?;
    let avail_gb = mi.get("MemAvailable").copied().unwrap_or(0.0);
    let swap_total_gb = mi.get("SwapTotal").copied().unwrap_or(0.0);
    let swap_free = mi.get("SwapFree").copied().unwrap_or(swap_total_gb);
    Some(SystemMemory {
        total_gb,
        avail_gb,
        swap_total_gb,
        swap_used_gb: (swap_total_gb - swap_free).max(0.0),
    })
}

#[cfg(target_os = "macos")]
fn platform_memory() -> Option<SystemMemory> {
    use std::ffi::c_void;
    use libc::{c_char, size_t};

    // Every call passes a writable buffer and declares its length. `name`
    // must be NUL-terminated.
    unsafe fn sysctl(name: &[u8], buf: *mut c_void, len: *mut size_t) -> bool {
        unsafe {
            libc::sysctlbyname(
                name.as_ptr() as *const c_char,
                buf,
                len,
                std::ptr::null_mut(),
                0,
            ) == 0
        }
    }
    unsafe fn sysctl_int(name: &[u8]) -> Option<u32> {
        let mut v: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as size_t;
        unsafe { sysctl(name, &mut v as *mut u32 as *mut c_void, &mut len) }.then_some(v)
    }
    unsafe fn sysctl_u64(name: &[u8]) -> Option<u64> {
        let mut v: u64 = 0;
        let mut len = std::mem::size_of::<u64>() as size_t;
        unsafe { sysctl(name, &mut v as *mut u64 as *mut c_void, &mut len) }.then_some(v)
    }

    // SAFETY: plain integer buffers of the declared length.
    let total = unsafe { sysctl_u64(b"hw.memsize\0") }?;
    // SAFETY: as above.
    let page = u64::from(unsafe { sysctl_int(b"hw.pagesize\0") }.unwrap_or(4096));
    // A page macOS can hand out without compressing or swapping anything
    // first: free + inactive + speculative. (Activity Monitor keeps no single
    // "available" number; this is the honest floor of it.)
    let mut pages: u64 = 0;
    let counters: [&[u8]; 3] = [
        b"vm.page_free_count\0",
        b"vm.page_inactive_count\0",
        b"vm.page_speculative_count\0",
    ];
    for name in counters {
        // SAFETY: as above.
        pages += u64::from(unsafe { sysctl_int(name) }.unwrap_or(0));
    }
    let mut swap: libc::xsw_usage = unsafe { std::mem::zeroed() };
    let mut swap_len = std::mem::size_of::<libc::xsw_usage>() as size_t;
    // SAFETY: a zeroed struct of the declared length.
    let has_swap = unsafe {
        sysctl(
            b"vm.swapusage\0",
            &mut swap as *mut libc::xsw_usage as *mut c_void,
            &mut swap_len,
        )
    };
    let (swap_total, swap_used) = if has_swap {
        (swap.xsu_total, swap.xsu_used)
    } else {
        (0, 0)
    };
    Some(SystemMemory::from_bytes(
        total,
        pages * page,
        swap_total,
        swap_used,
    ))
}

#[cfg(target_os = "windows")]
fn platform_memory() -> Option<SystemMemory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    // SAFETY: MEMORYSTATUSEX is plain integers; dwLength is the field to set.
    let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a valid pointer to a struct of the length it declares.
    if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 {
        return None;
    }
    // Windows reports one commit limit for RAM + page file together, so swap
    // is what is left once physical memory is taken out.
    let swap_total = ms.ullTotalPageFile.saturating_sub(ms.ullTotalPhys);
    let commit_left = ms.ullAvailPageFile.saturating_sub(ms.ullAvailPhys);
    Some(SystemMemory::from_bytes(
        ms.ullTotalPhys,
        ms.ullAvailPhys,
        swap_total,
        swap_total.saturating_sub(commit_left),
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn platform_memory() -> Option<SystemMemory> {
    None
}

/// 1-minute load average: /proc/loadavg on Linux, getloadavg on macOS.
/// Windows has no such number, so it reports 0.0.
fn load1() -> f64 {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|s| s.split_whitespace().next().and_then(|f| f.parse().ok()))
            .unwrap_or(0.0)
    }
    #[cfg(target_os = "macos")]
    {
        let mut load = [0f64; 3];
        // SAFETY: a writable array of the length passed in.
        if unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } == 3 {
            load[0]
        } else {
            0.0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0.0
    }
}

/// PIDs+cmdlines of live `llamafactory-cli train` processes, **filtered to
/// the trainer's own comm** (v0.3.2 audit fix): `pgrep -f` matches ANY
/// cmdline containing the pattern — an echoing `bash -c`, a `tail | grep`,
/// an editor buffer — and those must never be counted as the trainer,
/// displayed as TRAINING, paused, or signalled. The real trainer's
/// /proc/<pid>/comm is `llamafactory-cl` (kernel truncates comm to 15 chars;
/// the console-script name — NOT python3.11), so accept `llamafactory*` and
/// `python*` (covers dataloader workers and direct python launches).
pub fn llamafactory_listings() -> Vec<(u32, String)> {
    let Ok(o) = std::process::Command::new("pgrep")
        .args(["-af", TRAIN_PATTERN])
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| {
            let pid: u32 = l.split_whitespace().next()?.parse().ok()?;
            let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .unwrap_or_default();
            let comm = comm.trim();
            if comm.starts_with("python") || comm.starts_with("llamafactory") {
                Some((pid, l.chars().take(160).collect()))
            } else {
                None
            }
        })
        .collect()
}

pub fn llamafactory_pids() -> Vec<u32> {
    llamafactory_listings().into_iter().map(|(p, _)| p).collect()
}

/// Signal an explicit pid list (never pkill -f — explicit pids cannot hit a
/// bystander whose cmdline merely quotes the pattern). Pub so foundry.rs's
/// stop path shares the same filtered targeting.
pub fn kill_pids_pub(pids: &[u32], sig: &str) {
    for pid in pids {
        let _ = std::process::Command::new("kill")
            .arg(format!("-{sig}"))
            .arg(pid.to_string())
            .status();
    }
}

fn kill_pids(pids: &[u32], sig: &str) {
    kill_pids_pub(pids, sig)
}

/// VmRSS of a pid in GiB, from /proc/<pid>/status.
fn vmrss_gib(pid: u32) -> Option<f64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.trim().trim_end_matches("kB").trim().parse().ok()?;
            return Some(kb * 1024.0 / 1_073_741_824.0);
        }
    }
    None
}

/// Elapsed "hh:mm" of a pid, from /proc math: uptime − starttime/HZ.
/// HZ is the userspace CLK_TCK (100 on every mainstream Linux userspace).
fn proc_uptime_hhmm(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm (field 2) may contain spaces/parens — everything after the LAST
    // ')' is fields 3.., so starttime (field 22) is index 22-3 = 19 there.
    let rest = stat.rsplit_once(')')?.1;
    let starttime_tics: f64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let uptime_s: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let elapsed = (uptime_s - starttime_tics / 100.0).max(0.0);
    let h = (elapsed / 3600.0).floor() as u64;
    let m = ((elapsed % 3600.0) / 60.0).floor() as u64;
    Some(format!("{h:02}:{m:02}"))
}

// ---------------- ollama /api/ps ----------------

#[derive(Deserialize)]
struct PsResponse {
    #[serde(default)]
    models: Vec<PsModel>,
}

#[derive(Deserialize)]
struct PsModel {
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: f64, // bytes
    #[serde(default)]
    expires_at: String,
}

#[derive(Serialize, Debug, Clone)]
pub struct OllamaModelEntry {
    pub name: String,
    pub size_gb: f64,
    pub expires: String,
}

/// Loaded-model list from GET /api/ps. Any failure (ollama down, odd shape,
/// slow) folds to an empty list — the panel just shows 0.
async fn ollama_ps_models() -> Vec<OllamaModelEntry> {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
    {
        Ok(c) => c,
        Err(_) => return vec![],
    };
    let Ok(resp) = client.get(format!("{}/api/ps", crate::paths::ollama_base())).send().await else {
        return vec![];
    };
    let Ok(ps) = resp.json::<PsResponse>().await else {
        return vec![];
    };
    ps.models
        .into_iter()
        .map(|m| OllamaModelEntry {
            name: m.name,
            size_gb: m.size / 1_073_741_824.0,
            expires: m.expires_at,
        })
        .collect()
}

// ---------------- mem_detail ----------------

#[derive(Serialize, Debug)]
pub struct MemDetail {
    pub total_gb: f64,
    pub used_gb: f64,
    pub avail_gb: f64,
    pub train_running: bool,
    /// v0.3.2: trainer is SIGSTOPped (paused from this panel) — compute
    /// freed, RAM still held.
    pub train_paused: bool,
    /// VmRSS of the first `llamafactory-cli train` python (0.0 when idle).
    pub train_rss_gb: f64,
    /// Trainer elapsed "hh:mm" (None when idle — panel shows "—").
    pub train_up: Option<String>,
    pub ollama_models: Vec<OllamaModelEntry>,
    pub swap_used_gb: f64,
    /// Extra (denominator for the SWAP bar); 0.0 when swap is disabled.
    pub swap_total_gb: f64,
    pub load1: f64,
}

/// Everything except the /api/ps call — sync so cargo tests can exercise it.
fn mem_detail_sync() -> MemDetail {
    let m = system_memory().unwrap_or(SystemMemory::UNREADABLE);
    let mut train_rss = 0.0;
    let mut train_up = None;
    let mut train_running = false;
    if let Some(pid) = llamafactory_pids().into_iter().next() {
        train_running = true;
        train_rss = vmrss_gib(pid).unwrap_or(0.0);
        train_up = proc_uptime_hhmm(pid);
    }
    MemDetail {
        total_gb: m.total_gb,
        used_gb: (m.total_gb - m.avail_gb).max(0.0),
        avail_gb: m.avail_gb,
        train_running,
        train_paused: train_running && train_paused(),
        train_rss_gb: train_rss,
        train_up,
        ollama_models: vec![], // filled by the async wrapper
        swap_used_gb: m.swap_used_gb,
        swap_total_gb: m.swap_total_gb,
        load1: load1(),
    }
}

/// One memory snapshot for the ▚ MEMORY & CONTROL panel (10s poll).
#[tauri::command]
pub async fn mem_detail() -> Result<MemDetail, String> {
    let mut d = mem_detail_sync();
    d.ollama_models = ollama_ps_models().await;
    Ok(d)
}

// ---------------- train_stop (clean stop + SIGKILL fallback) ----------------

/// The "no trainer" answer. On Linux no `llamafactory-cli train` is running;
/// elsewhere none can — local training is a Linux pipeline, and the panel
/// says so instead of letting a button look like it merely missed one.
fn no_trainer(verb: &str) -> String {
    if cfg!(target_os = "linux") {
        format!("no `{TRAIN_PATTERN}` process — nothing to {verb}")
    } else {
        format!(
            "local training does not run on this system (it is a Linux pipeline) — nothing to {verb}"
        )
    }
}

fn pattern_alive() -> bool {
    !llamafactory_pids().is_empty()
}

/// Read the state char (field 3) of /proc/<pid>/stat — 'T'/'t' = job-stopped
/// (SIGSTOP), 'R' running, 'S' sleeping, 'D' uninterruptible (swap-in — the
/// thrash signature), 'Z' zombie.
fn proc_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')').and_then(|(_, rest)| rest.trim_start().chars().next())
}

/// True if the first matched trainer pid is in stopped state (SIGSTOPped —
/// e.g. paused from this panel).
fn train_paused() -> bool {
    llamafactory_pids()
        .into_iter()
        .next()
        .and_then(|pid| proc_state(pid))
        .map(|s| s == 'T' || s == 't')
        .unwrap_or(false)
}

fn pkill(sig: &str) -> Result<(), String> {
    // v0.3.2: explicit filtered-pid signalling — pkill -f could hit a
    // bystander whose cmdline merely QUOTES the pattern.
    let pids = llamafactory_pids();
    if pids.is_empty() {
        return Err(format!("no python `llamafactory-cli train` process for -{sig}"));
    }
    kill_pids(&pids, sig);
    Ok(())
}

/// Clean stop for the MEMORY panel: SIGTERM to `llamafactory-cli train` only;
/// if it is still alive 10 s later a detached thread sends SIGKILL. The
/// command itself returns immediately after the SIGTERM (no UI hang).
///
/// Dry-run is a PARAMETER, never an env read inside the kill path: a test
/// (or a stray env mutation) must never be able to turn a dry stop real.
/// The #[tauri::command] wrapper below reads TULPA_DRY_STOP exactly once,
/// single-threaded, at the app boundary.
#[tauri::command]
pub fn train_stop() -> Result<String, String> {
    train_stop_impl(dry_stop())
}

pub fn train_stop_impl(dry: bool) -> Result<String, String> {
    let listing: Vec<String> = llamafactory_listings().into_iter().map(|(_, l)| l).collect();
    if listing.is_empty() {
        return Ok(no_trainer("stop"));
    }
    if dry {
        let msg = format!(
            "TULPA_DRY_STOP=1 — would SIGTERM (SIGKILL after 10s) ONLY `llamafactory-cli train`:\n  {}",
            listing.join("\n  ")
        );
        eprintln!("{msg}");
        return Ok(msg);
    }
    // A SIGSTOPped process holds pending SIGTERM until resumed — if the user
    // paused the trainer, wake it first so the TERM lands immediately
    // (otherwise we'd always ride the 10s SIGKILL fallback).
    if train_paused() {
        let _ = pkill("-CONT");
    }
    pkill("-TERM")?;
    // SIGKILL fallback on a detached thread: if the trainer has not exited
    // within 10 s, force it — then verify once more and report via stderr.
    std::thread::spawn(|| {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(1));
            if !pattern_alive() {
                return;
            }
        }
        if pattern_alive() {
            let _ = pkill("-KILL");
            eprintln!("train_stop: SIGTERM ignored for 10s — SIGKILL sent (pattern: `{TRAIN_PATTERN}` only)");
        }
    });
    Ok(format!(
        "SIGTERM sent to `llamafactory-cli train` ({} process{}) — SIGKILL fallback armed for +10s",
        listing.len(),
        if listing.len() == 1 { "" } else { "es" }
    ))
}

// ---------------- train_pause / train_resume (v0.3.2) ----------------

/// Pause the trainer: SIGSTOP to `llamafactory-cli train` only. Frees the
/// COMPUTE (CPU stops, load average falls) — RAM stays held by the frozen
/// process, which the panel shows honestly ("PAUSED · N GB held"). Instantly
/// reversible via train_resume. No confirmation needed (non-destructive).
/// NOTE: the overnight pipeline's own thrash guard treats a paused trainer
/// as paused (not stalled) — pausing for long periods is safe.
#[tauri::command]
pub fn train_pause() -> Result<String, String> {
    train_pause_impl(dry_stop())
}

pub fn train_pause_impl(dry: bool) -> Result<String, String> {
    let listing: Vec<String> = llamafactory_listings().into_iter().map(|(_, l)| l).collect();
    if listing.is_empty() {
        return Ok(no_trainer("pause"));
    }
    if dry {
        let msg = format!(
            "TULPA_DRY_STOP=1 — would SIGSTOP (pause, RAM held) ONLY `llamafactory-cli train`:\n  {}",
            listing.join("\n  ")
        );
        eprintln!("{msg}");
        return Ok(msg);
    }
    if train_paused() {
        return Ok("trainer is already paused — resume it first".into());
    }
    pkill("-STOP")?;
    Ok(format!(
        "paused {} process{} — CPU freed (load will fall), RAM stays held by the frozen process",
        listing.len(),
        if listing.len() == 1 { "" } else { "es" }
    ))
}

/// Resume the trainer: SIGCONT to `llamafactory-cli train` only.
#[tauri::command]
pub fn train_resume() -> Result<String, String> {
    train_resume_impl(dry_stop())
}

pub fn train_resume_impl(dry: bool) -> Result<String, String> {
    let listing: Vec<String> = llamafactory_listings().into_iter().map(|(_, l)| l).collect();
    if listing.is_empty() {
        return Ok(no_trainer("resume"));
    }
    if dry {
        let msg = format!(
            "TULPA_DRY_STOP=1 — would SIGCONT (resume) ONLY `llamafactory-cli train`:\n  {}",
            listing.join("\n  ")
        );
        eprintln!("{msg}");
        return Ok(msg);
    }
    if !train_paused() {
        return Ok("trainer is not paused — nothing to resume".into());
    }
    pkill("-CONT")?;
    Ok("resumed — training continues (SIGCONT to `llamafactory-cli train` only)".into())
}

// ---------------- unload_models ----------------

/// `ollama stop <name>` for every model /api/ps reports — hands their RAM
/// back immediately. (Equivalent to keep_alive 0, but works for models that
/// are already resident from other apps.)
#[tauri::command]
pub async fn unload_models() -> Result<String, String> {
    let models = ollama_ps_models().await;
    unload_models_sync(models, dry_stop())
}

/// Sync core (testable without a runtime / a live ollama). Dry-run is a
/// parameter — same no-env rule as train_stop_impl.
fn unload_models_sync(models: Vec<OllamaModelEntry>, dry: bool) -> Result<String, String> {
    if models.is_empty() {
        return Ok("no ollama models are loaded right now — nothing to unload".into());
    }
    let names: Vec<String> = models.iter().map(|m| m.name.clone()).collect();
    if dry {
        let msg = format!(
            "TULPA_DRY_STOP=1 — would run `ollama stop <name>` for: {}",
            names.join(", ")
        );
        eprintln!("{msg}");
        return Ok(msg);
    }
    let mut freed = 0.0;
    let mut stopped: Vec<String> = Vec::new();
    for m in &models {
        let ok = std::process::Command::new("ollama")
            .arg("stop")
            .arg(&m.name)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            stopped.push(m.name.clone());
            freed += m.size_gb;
        }
    }
    Ok(format!(
        "unloaded {} model{} ({} GB): {}",
        stopped.len(),
        if stopped.len() == 1 { "" } else { "s" },
        freed.round(),
        if stopped.is_empty() { "none — already gone?".to_string() } else { stopped.join(", ") }
    ))
}

// ---------------- tests (live-evidence style, like foundry.rs) -------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- every system: real numbers, checked against the system's own ----

    #[test]
    fn system_memory_is_sane_on_this_system() {
        let m = system_memory().expect("the system says how much memory it has");
        println!(
            "system memory: total={:.1} avail={:.1} swap={:.1}/{:.1} GiB load1={:.2}",
            m.total_gb, m.avail_gb, m.swap_used_gb, m.swap_total_gb, load1()
        );
        assert!(m.total_gb > 0.5 && m.total_gb < 8192.0, "implausible total RAM: {:.1}", m.total_gb);
        assert!(m.avail_gb > 0.0 && m.avail_gb < m.total_gb, "available {:.1} of {:.1}", m.avail_gb, m.total_gb);
        assert!(
            m.swap_used_gb >= 0.0 && m.swap_used_gb <= m.swap_total_gb.max(0.01),
            "swap used {:.2} of {:.2}",
            m.swap_used_gb, m.swap_total_gb
        );
        assert!(load1() >= 0.0 && load1() < 1024.0);
        // the panel is built from it, unchanged
        let d = mem_detail_sync();
        assert_eq!(d.total_gb, m.total_gb);
        assert!((d.used_gb + d.avail_gb - m.total_gb).abs() < 1e-9);
        assert!(!d.train_running, "no trainer can be running in a test");
    }

    #[test]
    fn system_memory_from_bytes() {
        const GIB: u64 = 1_073_741_824;
        let m = SystemMemory::from_bytes(32 * GIB, 4 * GIB, 0, 0);
        assert_eq!(m.total_gb, 32.0);
        assert_eq!(m.avail_gb, 4.0);
        assert_eq!((m.swap_total_gb, m.swap_used_gb), (0.0, 0.0));
    }

    /// macOS: total must equal `hw.memsize` exactly, and swap — when there is
    /// any — must agree with what `sysctl vm.swapusage` prints (in MB).
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_memory_agrees_with_sysctl() {
        let m = system_memory().unwrap();
        let said = |what: &str| {
            std::process::Command::new("sysctl")
                .args(["-n", what])
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default()
        };
        let memsize: u64 = said("hw.memsize").parse().expect("hw.memsize");
        assert!(
            (m.total_gb * 1_073_741_824.0 - memsize as f64).abs() < 1.0,
            "total {:.4} GiB, hw.memsize {memsize}",
            m.total_gb
        );
        // "total = 1024.00M  used = 0.57M  free = 1023.43M  (encrypted)"
        let swap = said("vm.swapusage");
        let mb = |key: &str| -> Option<f64> {
            let rest = &swap[swap.find(key)? + key.len()..];
            let num: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            num.parse::<f64>().ok().map(|v| v / 1024.0)
        };
        println!("vm.swapusage: {swap:?}; read as {:.3}/{:.3} GiB", m.swap_used_gb, m.swap_total_gb);
        if let (Some(t), Some(u)) = (mb("total ="), mb("used =")) {
            if t > 0.05 {
                assert!((m.swap_total_gb - t).abs() / t < 0.05, "swap total {:.3} GiB, sysctl {t:.3}", m.swap_total_gb);
                assert!((m.swap_used_gb - u).abs() < 0.02 + u * 0.1, "swap used {:.3} GiB, sysctl {u:.3}", m.swap_used_gb);
            }
        }
    }

    /// Windows: total must agree with what WMI reports for the machine (it
    /// runs a little under GlobalMemoryStatusEx, by the firmware's reserve).
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_memory_agrees_with_the_system() {
        let m = system_memory().unwrap();
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory"])
            .output()
            .expect("powershell");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let n: u64 = text.parse().unwrap_or_else(|_| panic!("TotalPhysicalMemory {:?}: {}", text, String::from_utf8_lossy(&out.stderr)));
        let diff = (m.total_gb * 1_073_741_824.0 - n as f64).abs();
        assert!(diff < 268_435_456.0, "total {:.3} GiB, WMI {n}", m.total_gb);
    }

    /// The trainer controls answer in their "nothing to …" words on every
    /// system — and never signal anything while saying it.
    #[test]
    fn trainer_controls_answer_without_a_trainer() {
        for (msg, verb) in [
            (train_stop_impl(true).unwrap(), "stop"),
            (train_pause_impl(true).unwrap(), "pause"),
            (train_resume_impl(true).unwrap(), "resume"),
        ] {
            if cfg!(target_os = "linux") && pattern_alive() {
                continue; // a live trainer: the dry run lists it instead (covered below)
            }
            assert!(msg.contains(&format!("nothing to {verb}")), "{verb}: {msg}");
        }
    }

    // the three tests below read /proc: Linux only (the parsers they rely on
    // have their own pure tests, which run everywhere)
    #[cfg(target_os = "linux")]
    #[test]
    fn mem_detail_sane_and_reports_live_state() {
        // Evidence test: prints the REAL snapshot (built while a ~70GB
        // training job was live — see the report for the captured output).
        let d = mem_detail_sync();
        println!(
            "mem_detail: total={:.1} used={:.1} avail={:.1} swap={:.1}/{:.1} load1={:.2} \
             train_running={} paused={} rss={:.1} up={:?}",
            d.total_gb, d.used_gb, d.avail_gb, d.swap_used_gb, d.swap_total_gb, d.load1,
            d.train_running, d.train_paused, d.train_rss_gb, d.train_up
        );
        // the floor must fit ANY machine: a 16 GB CI runner reports ~15 GiB
        assert!(d.total_gb > 0.5 && d.total_gb < 2048.0, "implausible MemTotal {:.1}", d.total_gb);
        assert!(d.avail_gb >= 0.0 && d.avail_gb <= d.total_gb);
        assert!(d.used_gb >= 0.0 && d.used_gb <= d.total_gb);
        assert!(d.swap_used_gb >= 0.0 && d.swap_used_gb <= d.swap_total_gb.max(1.0));
        assert!(d.load1 >= 0.0 && d.load1 < 10_000.0);
        // consistency: a running trainer must report RSS; an idle one must not.
        // (Re-probe once — a trainer dying between the pgrep and the /proc
        // read is a legitimate live race, not a bug.)
        if d.train_running {
            let (rss, up) = match llamafactory_pids().into_iter().next() {
                Some(pid) => (vmrss_gib(pid).unwrap_or(0.0), proc_uptime_hhmm(pid)),
                None => (0.0, None),
            };
            if rss > 0.0 {
                assert!(up.is_some());
            } else {
                println!("(trainer exited mid-probe — treated as idle, not a failure)");
            }
        } else {
            assert_eq!(d.train_rss_gb, 0.0);
            assert!(d.train_up.is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uptime_hhmm_parses_for_a_live_pid() {
        // Self is a live pid — must produce hh:mm (or None only if unreadable,
        // which would be a bug on Linux).
        let up = proc_uptime_hhmm(std::process::id());
        assert!(up.is_some(), "could not compute own uptime");
        let up = up.unwrap();
        assert!(up.len() == 5 && up.as_bytes()[2] == b':', "bad hh:mm format: {up}");
        println!("own uptime: {up}");
    }

    // Dry-run safety: dry is a PARAMETER (v0.3.1 post-incident hardening —
    // it used to be the TULPA_DRY_STOP env var, which parallel test threads
    // could race into a REAL kill). These tests must never touch the env and
    // never be able to signal anything, by construction.
    #[test]
    fn train_stop_dry_run_never_signals() {
        let before_alive = pattern_alive();
        let msg = train_stop_impl(true).expect("dry stop");
        // environment-tolerant: with a live trainer the dry listing must carry
        // the marker + targets; with none, the polite "nothing to stop" branch.
        if before_alive {
            assert!(msg.contains("TULPA_DRY_STOP"), "dry-run marker missing: {msg}");
            assert!(msg.contains("llamafactory-cli train"), "listing missing: {msg}");
            println!("dry-run stop evidence against live trainer:\n{msg}");
        } else {
            assert!(msg.contains("nothing to stop"), "{msg}");
            println!("dry-run stop: no trainer live — \"nothing to stop\" branch verified");
        }
        let after_alive = pattern_alive();
        assert_eq!(before_alive, after_alive, "dry-run changed liveness — it signalled something!");
    }

    #[test]
    fn unload_models_dry_run_names_targets_without_stopping() {
        // Fabricated list (no live ollama needed): dry-run must NAME the
        // targets and run no `ollama stop`.
        let fake = vec![
            OllamaModelEntry { name: "glm-4.7-flash:32k".into(), size_gb: 18.6, expires: String::new() },
            OllamaModelEntry { name: "qwen3:4b".into(), size_gb: 2.6, expires: String::new() },
        ];
        let msg = unload_models_sync(fake, true).expect("dry unload");
        assert!(msg.contains("TULPA_DRY_STOP"), "dry-run marker missing: {msg}");
        assert!(msg.contains("glm-4.7-flash:32k") && msg.contains("qwen3:4b"), "targets not named: {msg}");
        println!("dry-run unload: {msg}");
    }

    #[test]
    fn unload_models_empty_is_a_noop() {
        let msg = unload_models_sync(vec![], false).expect("empty unload");
        assert!(msg.contains("nothing to unload"), "{msg}");
    }

    // v0.3.2: pause/resume dry paths — same parameter rule, and the live
    // paths must refuse politely on state mismatch instead of signalling.
    #[test]
    fn pause_resume_dry_run_names_targets_and_real_paths_refuse_mismatches() {
        let before = pattern_alive();
        let msg = train_pause_impl(true).expect("dry pause");
        let msg_r = train_resume_impl(true).expect("dry resume");
        // environment-tolerant (see train_stop_dry_run_never_signals)
        if before {
            assert!(msg.contains("TULPA_DRY_STOP") && msg_r.contains("TULPA_DRY_STOP"), "{msg}\n{msg_r}");
            println!("dry pause/resume evidence against live trainer:\n{msg}");
        } else {
            assert!(msg.contains("nothing to pause") && msg_r.contains("nothing to resume"), "{msg}\n{msg_r}");
            println!("no trainer live — empty branches verified for pause/resume");
        }
        assert_eq!(pattern_alive(), before, "dry pause/resume signalled something!");
        if before {
            // state machine: on a RUNNING (unpaused) trainer, real resume
            // must refuse without signalling; pause-when-paused likewise.
            if !train_paused() {
                let m = train_resume_impl(false).expect("resume on unpaused");
                assert!(m.contains("not paused"), "{m}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_state_reads_own_state() {
        let s = proc_state(std::process::id()).expect("own /proc state");
        assert!("RSDTt".contains(s), "odd state char {s:?}");
        println!("own proc state: {s}");
    }
}
