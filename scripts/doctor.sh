#!/usr/bin/env bash
# doctor.sh — read-only pre-flight for Tulpa Studio.
#
# Checks everything an agent or a person needs before building or running the
# app and prints PASS / WARN / FAIL per item. Changes nothing: no installs, no
# writes, no model loads. Exit code 0 when nothing FAILed, 1 otherwise.
#
#   scripts/doctor.sh            build + runtime checks
#   scripts/doctor.sh --runtime  runtime only (skip the build toolchain)
#
# FAIL = required for the thing you are doing and absent.
# WARN = optional; a feature will be unavailable without it.

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNTIME_ONLY=0
[[ "${1:-}" == "--runtime" ]] && RUNTIME_ONLY=1

fails=0
warns=0
pass() { printf '  \033[32mPASS\033[0m  %s\n' "$*"; }
warn() { warns=$((warns + 1)); printf '  \033[33mWARN\033[0m  %s\n' "$*"; }
fail() { fails=$((fails + 1)); printf '  \033[31mFAIL\033[0m  %s\n' "$*"; }
have() { command -v "$1" >/dev/null 2>&1; }

echo "Tulpa Studio doctor — $ROOT"
echo

echo "[os]"
if [[ -r /proc/meminfo ]]; then
  pass "Linux with a readable /proc (the backend is Linux-first)"
else
  fail "no /proc — the backend reads /proc/meminfo and /proc/*/cmdline; Linux only today"
fi
if have xdg-open; then pass "xdg-open present (link-outs)"; else warn "xdg-open missing — [ OPEN ] links will not launch"; fi
for t in setsid flock pgrep; do
  if have "$t"; then pass "$t present"; else fail "$t missing — training launch and busy probes need it"; fi
done

if [[ "$RUNTIME_ONLY" -eq 0 ]]; then
  echo
  echo "[build toolchain]"
  # rustup's proxies decide the tool from argv[0]; ask the real binaries.
  real() { # print the toolchain's actual binary path for a rustup proxy, if any
    local tc
    for tc in "${RUSTUP_HOME:-$HOME/.rustup}/toolchains"/*/bin; do
      [[ -x "$tc/$1" ]] && { echo "$tc/$1"; return 0; }
    done
    return 1
  }
  RUSTC_BIN="$(real rustc || true)"
  CARGO_BIN="$(real cargo || true)"
  if [[ -n "$RUSTC_BIN" ]]; then pass "rustc: $("$RUSTC_BIN" --version 2>&1 | head -1)"; else fail "rustc not found — install Rust (rustup)"; fi
  if [[ -n "$CARGO_BIN" ]]; then pass "cargo: $("$CARGO_BIN" --version 2>&1 | head -1)"; else fail "cargo not found — install Rust (rustup)"; fi
  if have cc; then pass "C compiler: $(cc --version 2>&1 | head -1)"; else fail "no C compiler — install base-devel / build-essential"; fi
  if have pkg-config; then
    pass "pkg-config present"
    for p in webkit2gtk-4.1 javascriptcoregtk-4.1 gtk+-3.0 libsoup-3.0; do
      v="$(pkg-config --modversion "$p" 2>/dev/null || true)"
      if [[ -n "$v" ]]; then pass "$p $v"; else fail "$p not found — the WebKitGTK webview cannot build without it"; fi
    done
  else
    fail "pkg-config missing"
  fi
  if have node; then pass "node $(node --version) — ui/md.test.js runnable"; else warn "node missing — ui/md.test.js cannot run (frontend tests skipped)"; fi
  if have cargo-tauri || [[ -x "$HOME/.cargo/bin/cargo-tauri" ]]; then pass "tauri CLI present — can bundle AppImage/deb"; else warn "tauri CLI missing — 'cargo build --release' still works; bundling needs 'cargo install tauri-cli'"; fi
  for t in patchelf dpkg-deb ar; do
    if have "$t"; then pass "$t present (bundling)"; else warn "$t missing — only needed to bundle installers"; fi
  done
fi

echo
echo "[runtime services]"
probe() { # label, url, what
  local code
  code="$(curl -sS -o /dev/null -m 3 -w '%{http_code}' "$2" 2>/dev/null || true)"
  if [[ "$code" =~ ^[23] ]]; then pass "$1 reachable at $2"; else warn "$1 not reachable at $2 — $3"; fi
}
if have ollama; then pass "ollama binary present"; else warn "ollama binary not on PATH"; fi
probe "Ollama" "${TULPA_OLLAMA_URL:-http://localhost:11434}/api/tags" "conversation, MODELS, SHELF and LIBRARY need it (or run scripts/demo_ollama.py)"
probe "Local Media Studio" "${TULPA_MEDIA_STUDIO_URL:-http://127.0.0.1:8931}/api/status" "only BENCH scene images need it (optional)"

echo
echo "[environment]"
show() { # label, var, default-description
  if [[ -n "${!2:-}" ]]; then
    if [[ "$2" == "GLM_API_KEY" ]]; then pass "$1 is set (value not shown)"; else pass "$1 = ${!2}"; fi
  else
    warn "$1 unset — default: $3"
  fi
}
show "TULPA_HOME" TULPA_HOME "the checkout, else ~/.local/share/tulpa-studio"
show "TULPA_WEIGHTS_HOME" TULPA_WEIGHTS_HOME "~/projects/GLM_projects/investigation/glm_47_flash_weights"
show "TULPA_CHARACTERS_HOME" TULPA_CHARACTERS_HOME "~/projects/goetica/characters"
show "TULPA_ZAI_ENV_FILE" TULPA_ZAI_ENV_FILE "none (key from SETTINGS or GLM_API_KEY)"
show "GLM_API_KEY" GLM_API_KEY "unset — RAISE spec/material drafting then needs the SETTINGS field"
show "HF_CLI" HF_CLI "first hf on PATH, else ~/.local/bin/hf"
show "TULPA_OLLAMA_URL" TULPA_OLLAMA_URL "http://localhost:11434"
show "TULPA_MEDIA_STUDIO_URL" TULPA_MEDIA_STUDIO_URL "http://127.0.0.1:8931"

W="${TULPA_WEIGHTS_HOME:-$HOME/projects/GLM_projects/investigation/glm_47_flash_weights}"
echo
echo "[engine workspace]  (LoRA raise · blend · FOUNDRY training)"
if [[ -d "$W" ]]; then
  pass "workspace directory exists: $W"
  for rel in models/glm-4.7-flash scripts/foundry_pipeline.sh scripts/runpod_train.py tools/llama.cpp/convert_lora_to_gguf.py venv/bin/python; do
    if [[ -e "$W/$rel" ]]; then pass "  $rel"; else warn "  $rel missing — the features that need it will report it absent"; fi
  done
else
  warn "no engine workspace at $W — conversation, MODELS and LIBRARY work; RAISE from SUMMARY, blend and training wait for one (see AGENTS.md)"
fi
if have hf || [[ -x "$HOME/.local/bin/hf" ]]; then pass "hf CLI present (adapter library)"; else warn "hf CLI missing — SHELF 'GET MORE' downloads need it (pipx install huggingface_hub)"; fi
if [[ -f "$HOME/.config/tulpa/runpod_key" ]]; then pass "RunPod key file present (0600) — cloud card available"; else warn "no RunPod key file — cloud training card stays locked (optional)"; fi

echo
echo "[source tree]"
for f in src-tauri/Cargo.toml src-tauri/tauri.conf.json ui/index.html ui/main.js docs/CHANGELOG.md LICENSE AGENTS.md; do
  if [[ -e "$ROOT/$f" ]]; then pass "$f"; else fail "$f missing from $ROOT"; fi
done
if [[ -x "$ROOT/src-tauri/target/release/tulpa-studio" ]]; then
  pass "release binary built: src-tauri/target/release/tulpa-studio — run with ./launch.sh"
else
  warn "no release binary yet — build with: cd src-tauri && cargo build --release"
fi

echo
if [[ "$fails" -eq 0 ]]; then
  echo "OK — $fails failed, $warns warnings. Warnings are optional features."
else
  echo "NOT READY — $fails failed, $warns warnings. Fix the FAIL lines first."
fi
exit $((fails > 0 ? 1 : 0))
