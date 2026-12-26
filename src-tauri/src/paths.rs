// paths.rs — every filesystem location the app touches, resolved at RUNTIME.
//
// Nothing is pinned to one machine. Each location resolves in the same order:
//
//   1. an explicit env var (documented in AGENTS.md + README),
//   2. a dev checkout, discovered from the running executable,
//   3. a per-user default.
//
// On the original dev rig every resolution lands on exactly the directories
// the app always used — no behaviour change there; everywhere else the env
// vars are the whole configuration surface.
//
//   TULPA_HOME             app root (docs/, presets.json, shelf_exports/,
//                          scenes/, gate_reports/, logs/, raise/)
//   TULPA_WEIGHTS_HOME     the Tulpa engine workspace (models/, adapters/,
//                          datasets/, saves/, tools/)
//   TULPA_CHARACTERS_HOME  the character vault RAISE reads packages from
//   TULPA_ZAI_ENV_FILE     an env file holding `GLM_API_KEY=…` (optional)
//   HF_CLI                 the `hf` executable (optional)
//   TULPA_OLLAMA_URL       the Ollama endpoint (default http://localhost:11434)
//   TULPA_MEDIA_STUDIO_URL the scene-image studio (default http://127.0.0.1:8931)
//   TULPA_DOCS_DIR         docs/ override (kept from v0.3.0)

use std::path::{Path, PathBuf};

/// The app's own root. Order: `$TULPA_HOME` → the dev checkout (nearest
/// ancestor of the executable that holds `ui/index.html` and `docs/`) → the
/// per-user data dir. Never created here; whoever writes under it does.
pub fn app_home() -> PathBuf {
    if let Some(p) = env_path("TULPA_HOME") {
        return p;
    }
    if let Some(p) = dev_checkout() {
        return p;
    }
    data_dir()
}

/// The Tulpa engine workspace the LoRA features drive (adapter library,
/// blend lab, datasets, training runs). `$TULPA_WEIGHTS_HOME`, else the
/// original layout under the home directory.
pub fn weights_home() -> PathBuf {
    env_path("TULPA_WEIGHTS_HOME")
        .or_else(|| home_join(&["projects", "GLM_projects", "investigation", "glm_47_flash_weights"]))
        .unwrap_or_else(|| PathBuf::from("glm_47_flash_weights"))
}

/// The character vault: `<slug>/training_export/…` packages that RAISE scans.
/// `$TULPA_CHARACTERS_HOME`, else `~/projects/goetica/characters`.
pub fn characters_home() -> PathBuf {
    env_path("TULPA_CHARACTERS_HOME")
        .or_else(|| home_join(&["projects", "goetica", "characters"]))
        .unwrap_or_else(|| PathBuf::from("characters"))
}

/// The `hf` CLI the adapter library shells out to. `$HF_CLI` → whatever is on
/// PATH → `~/.local/bin/hf`. Returns the candidate even when it is missing,
/// so callers can name it in their error.
pub fn hf_bin() -> PathBuf {
    if let Some(p) = env_path("HF_CLI") {
        return p;
    }
    if let Some(found) = which("hf") {
        return found;
    }
    home_join(&[".local", "bin", "hf"]).unwrap_or_else(|| PathBuf::from("hf"))
}

/// An optional env file holding `GLM_API_KEY=…` — only when the operator
/// names one. There is no guessed default: the key comes from SETTINGS, the
/// `GLM_API_KEY` environment variable, or this file, in that order.
pub fn zai_env_file() -> Option<PathBuf> {
    env_path("TULPA_ZAI_ENV_FILE").filter(|p| p.is_file())
}

/// The Ollama endpoint: `$TULPA_OLLAMA_URL`, else `http://localhost:11434`.
/// Trailing slashes are dropped so callers can append `/api/...` directly.
/// Set it to talk to a remote host — or to an isolated demo server
/// (`scripts/demo_ollama.py`) for UI checks with no model in memory.
pub fn ollama_base() -> String {
    std::env::var("TULPA_OLLAMA_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://localhost:11434".to_string())
}

/// The Local Media Studio endpoint (scene images): `$TULPA_MEDIA_STUDIO_URL`,
/// else `http://127.0.0.1:8931`. Same trailing-slash rule as `ollama_base`.
pub fn media_studio_base() -> String {
    std::env::var("TULPA_MEDIA_STUDIO_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8931".to_string())
}

/// The user's home directory: `$HOME`, else `$USERPROFILE` (Windows sets no
/// `HOME`). Every per-user default below hangs off this.
pub fn home() -> Option<PathBuf> {
    env_path("HOME").or_else(|| env_path("USERPROFILE"))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

fn home_join(rel: &[&str]) -> Option<PathBuf> {
    home().map(|h| rel.iter().fold(h, |p, part| p.join(part)))
}

/// A checkout run from `target/{debug,release}/…`: the ancestor holding the
/// frontend and the docs is the repo root.
fn dev_checkout() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .find(|a| a.join("ui/index.html").is_file() && a.join("docs").is_dir())
        .map(Path::to_path_buf)
}

/// `~/.local/share/tulpa-studio` (or `$XDG_DATA_HOME/tulpa-studio`).
pub fn data_dir() -> PathBuf {
    if let Some(p) = env_path("XDG_DATA_HOME") {
        return p.join("tulpa-studio");
    }
    home_join(&[".local", "share", "tulpa-studio"])
        .unwrap_or_else(|| std::env::temp_dir().join("tulpa-studio"))
}

/// Find `bin` on PATH. Windows installs its launcher as `<bin>.exe`, so there
/// the suffixed name is looked for too (pip's `hf.exe`, `ollama.exe`).
fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{bin}.exe"), bin.to_string()]
    } else {
        vec![bin.to_string()]
    };
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Tests that change the process environment hold this for their run: the
    /// environment is process-global and the tests run in parallel.
    pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // Env vars are process-global and tests run in parallel, so every
    // env-touching assertion lives in this ONE test, restoring as it goes.
    #[test]
    fn resolution_env_override_then_home_relative_defaults() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 1. an explicit env var always wins
        std::env::set_var("TULPA_WEIGHTS_HOME", "/tmp/tulpa_paths_test_weights");
        assert_eq!(weights_home(), PathBuf::from("/tmp/tulpa_paths_test_weights"));
        std::env::remove_var("TULPA_WEIGHTS_HOME");

        std::env::set_var("TULPA_CHARACTERS_HOME", "/tmp/tulpa_paths_test_chars");
        assert_eq!(characters_home(), PathBuf::from("/tmp/tulpa_paths_test_chars"));
        std::env::remove_var("TULPA_CHARACTERS_HOME");

        std::env::set_var("TULPA_HOME", "/tmp/tulpa_paths_test_app");
        assert_eq!(app_home(), PathBuf::from("/tmp/tulpa_paths_test_app"));
        std::env::remove_var("TULPA_HOME");

        std::env::set_var("TULPA_OLLAMA_URL", "http://127.0.0.1:11499/");
        assert_eq!(ollama_base(), "http://127.0.0.1:11499", "trailing slash dropped");
        std::env::remove_var("TULPA_OLLAMA_URL");
        assert_eq!(ollama_base(), "http://localhost:11434");

        std::env::set_var("TULPA_MEDIA_STUDIO_URL", "http://127.0.0.1:11499/");
        assert_eq!(media_studio_base(), "http://127.0.0.1:11499");
        std::env::remove_var("TULPA_MEDIA_STUDIO_URL");
        assert_eq!(media_studio_base(), "http://127.0.0.1:8931");

        // 2. with nothing set, every default is RELATIVE TO $HOME — never a
        //    literal path baked in at compile time
        let h = home().expect("a home directory (HOME, or USERPROFILE on Windows)");
        let w = weights_home();
        assert!(w.starts_with(&h), "{} is not under {}", w.display(), h.display());
        assert!(w.ends_with("glm_47_flash_weights"));
        let c = characters_home();
        assert!(c.starts_with(&h) && c.ends_with("characters"));
        let d = data_dir();
        assert!(d.starts_with(&h) && d.ends_with("tulpa-studio"));

        // 3. run from target/, the app root is the dev checkout
        let home = app_home();
        assert!(home.join("ui/index.html").is_file(), "app_home() -> {}", home.display());
        assert!(home.join("docs/CHANGELOG.md").is_file());
    }
}
