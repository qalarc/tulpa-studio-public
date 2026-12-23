#!/usr/bin/env bash
# launch.sh — launch Tulpa Studio (Tauri v2 release build).
#
# Runs the compiled binary; the app talks to:
#   - Ollama        http://localhost:11434  (chat, /api/tags)
#   - genmedia      http://127.0.0.1:8931   (scenes, /api/characters, jobs)
# Both are probed at startup and re-probed every 60s — neither is required
# for the window to open. Scene images persist in ./scenes/.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="${SCRIPT_DIR}/src-tauri/target/release/tulpa-studio"

if [[ ! -x "${BIN}" ]]; then
  echo "[tulpa_studio] binary not found or not executable: ${BIN}" >&2
  echo "[tulpa_studio] build it with: cd ${SCRIPT_DIR}/src-tauri && cargo build --release" >&2
  exit 1
fi

exec "${BIN}" "$@"
