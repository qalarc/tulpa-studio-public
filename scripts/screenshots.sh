#!/usr/bin/env bash
# screenshots.sh — regenerate the README screenshots (assets/screenshots/)
# with no display, no model in memory, and no private data.
#
# Starts a headless X server (Xvfb), the demo server (scripts/demo_ollama.py)
# and the release binary, walks the tabs, and captures each one with
# ImageMagick. It never talks to a real Ollama or media studio, and it points
# the engine workspace at an empty directory, so the screenshots cannot leak
# installed model tags, dataset names or training logs.
#
# Needs: Xvfb, xdotool, ImageMagick (import, plus magick or convert),
# python3, curl, and a built binary:  cd src-tauri && cargo build --release
#
#   scripts/screenshots.sh              # writes assets/screenshots/
#   SCALE=1 scripts/screenshots.sh      # 1x captures
#   BIN=… OUT=… scripts/screenshots.sh  # another binary / folder
#
# Coordinates below are CSS pixels in the 1280x1000 window and are multiplied
# by SCALE. Recalibrate only if the header / BENCH layout moves.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${BIN:-$ROOT/src-tauri/target/release/tulpa-studio}"
OUT="${OUT:-$ROOT/assets/screenshots}"
SCALE="${SCALE:-2}"
WIN_W=1280
WIN_H=1000                # the shipped 860 leaves the BENCH composer below the fold
WORK="$(mktemp -d /tmp/tulpa_shots.XXXXXX)"
: > "$WORK/empty"
pids=()
cleanup() {
  local p alive
  for p in "${pids[@]:-}"; do [[ -n "$p" ]] && kill "$p" 2>/dev/null || true; done
  for _ in 1 2 3 4 5 6 7 8 9 10; do        # up to 5s for a clean exit
    alive=0
    for p in "${pids[@]:-}"; do [[ -n "$p" ]] && kill -0 "$p" 2>/dev/null && alive=1 || true; done
    [[ "$alive" -eq 0 ]] && break
    sleep 0.5
  done
  for p in "${pids[@]:-}"; do [[ -n "$p" ]] && kill -9 "$p" 2>/dev/null || true; done
  return 0
}
trap cleanup EXIT

for t in Xvfb xdotool import python3 curl; do
  command -v "$t" >/dev/null 2>&1 || { echo "missing tool: $t" >&2; exit 1; }
done
command -v magick >/dev/null 2>&1 || command -v convert >/dev/null 2>&1 || { echo "missing tool: magick or convert (ImageMagick)" >&2; exit 1; }
[[ -x "$BIN" ]] || { echo "no release binary at $BIN — build it: cd src-tauri && cargo build --release" >&2; exit 1; }
mkdir -p "$OUT"

# A free display number and port. xvfb-run defaults to :99 and the CI smoke
# test uses 11499, so fixed defaults collide with whatever else is running.
free_display() {
  local n
  for n in $(seq 120 220); do
    [[ ! -e "/tmp/.X$n-lock" && ! -e "/tmp/.X11-unix/X$n" ]] && { echo "$n"; return 0; }
  done
  return 1
}
DISPLAY_NO="${DISPLAY_NO:-$(free_display || true)}"
[[ -n "$DISPLAY_NO" ]] || { echo "no free X display number between :120 and :220" >&2; exit 1; }
PORT="${PORT:-$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')}"

export DISPLAY=":$DISPLAY_NO"
export TULPA_OLLAMA_URL="http://127.0.0.1:$PORT"
export TULPA_MEDIA_STUDIO_URL="http://127.0.0.1:$PORT"
export TULPA_HOME="${TULPA_HOME:-$ROOT}"   # point it at an empty dir to exercise the embedded docs
# An empty engine workspace: left at its default, FOUNDRY lists the real
# datasets and training-log tail of whatever is on this machine.
export TULPA_WEIGHTS_HOME="$WORK/engine"
export TULPA_CHARACTERS_HOME="$WORK/characters"
export XDG_DATA_HOME="$WORK/data"       # webview storage stays out of the operator's profile
export GDK_BACKEND=x11
export GDK_SCALE="$SCALE"
export WEBKIT_DISABLE_DMABUF_RENDERER=1
export LIBGL_ALWAYS_SOFTWARE=1
mkdir -p "$XDG_DATA_HOME" "$TULPA_WEIGHTS_HOME/datasets" "$TULPA_CHARACTERS_HOME"

Xvfb ":$DISPLAY_NO" -screen 0 "$((WIN_W * SCALE))x$((WIN_H * SCALE))x24" >"$WORK/xvfb.log" 2>&1 <"$WORK/empty" &
pids+=($!)
python3 "$ROOT/scripts/demo_ollama.py" --port "$PORT" >"$WORK/demo.log" 2>&1 <"$WORK/empty" &
pids+=($!)
# Both take a moment to accept connections; the app probes them at startup.
for _ in $(seq 1 60); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.25; done
for _ in $(seq 1 60); do curl -sf "http://127.0.0.1:$PORT/api/tags" >/dev/null 2>&1 && break; sleep 0.25; done

"$BIN" >"$WORK/app.log" 2>&1 <"$WORK/empty" &
pids+=($!)

WID=""
for _ in $(seq 1 80); do
  # Only the visible client window: the plain search also lists its parent
  # frame. A numeric id only — an xdotool error on stderr is not a window.
  WID="$(xdotool search --onlyvisible --name 'Tulpa Studio|TULPA STUDIO' 2>/dev/null | head -1 || true)"
  [[ "$WID" =~ ^[0-9]+$ ]] && break
  WID=""
  sleep 0.5
done
[[ -n "$WID" ]] || { echo "app window never appeared:" >&2; tail -20 "$WORK/app.log" >&2; exit 1; }
xdotool windowsize "$WID" "$((WIN_W * SCALE))" "$((WIN_H * SCALE))"
sleep 6   # probes, tag list, relayout

click()  { xdotool mousemove --window "$WID" "$(( $1 * SCALE ))" "$(( $2 * SCALE ))" click 1; }
# The web view only takes keyboard focus after a click inside it. The status
# line is inert; two spots are alternated so two quick clicks are never read
# as a double-click (which selects the words).
focus()  { click "${focus_x}" 83; sleep 0.6; [[ "$focus_x" == 250 ]] && focus_x=690 || focus_x=250; }
tab()    { focus; xdotool key --clearmodifiers "$1"; }
focus_x=250
shot() { # name, note
  sleep 1.8
  timeout 30 import -window "$WID" "$WORK/$1.png"
  if command -v magick >/dev/null 2>&1; then
    magick "$WORK/$1.png" -resize 1600x -strip "$OUT/$1.png"
  else
    convert "$WORK/$1.png" -resize 1600x -strip "$OUT/$1.png"
  fi
  echo "  $1.png  ($2)"
}

# --- BENCH: a short exchange so the conversation view is alive ---------------
# Nothing is clicked in the header: the first button there is the goetica.ai
# link, and the banner already sits compact at this window size.
click 640 897                               # the composer
sleep 0.5
xdotool type --delay 12 --clearmodifiers "What was the harbour like this morning?"
xdotool key --clearmodifiers Return
sleep 7                                     # three variants stream in from the demo server
shot bench    "BENCH — conversation, three reply variants"

tab F2; shot raise    "RAISE — the character funnel"
tab F3; shot shelf    "SHELF — every LoRA against one prompt"
tab 4;  shot library  "LIBRARY — prompt bank × models, with the safety bench"
tab F4; shot models   "MODELS — catalog, RAM cost, residency"
tab F5; shot foundry  "FOUNDRY — datasets and training"
tab 7;  shot settings "SETTINGS — about, stack, options, manual"

echo "wrote 7 screenshots to $OUT (source scale ${SCALE}x, published at 1600px wide)"
