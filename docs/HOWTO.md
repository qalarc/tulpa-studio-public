# HOW TO — Tulpa Studio

## ▚ A · BENCH — talk to a character

- **Pick a character preset** (zone A) — it fills the persona + the suggested model tag.
- Type in the input bar and send — **every reply arrives as N variants** (1–5, set in the chat head or SETTINGS).
- `[ USE ▸ ]` adopts a variant into the transcript and the conversation continues from it.
- `[ ↻ ]` regenerates that variant.
- **MEMORY** is your private per-character notes — it is **never sent to the model**.
- **AUTO-BG** (zone C) illustrates the chat as scene images via the media studio — it needs the studio online (statusline dot).

## ▚ B · SHELF — compare models & LoRAs (one at a time)

- Type one prompt, then **[ ▶ RUN CHECKED — ONE AT A TIME ]** — models run SEQUENTIALLY: load → stream the reply live → metrics → unload → next. At most one model sits in RAM at any moment.
- The checklist groups **BASE / ADAPTERS / OTHER MODELS** (ornith, qwen, hf.co pulls…). glm tags default checked; other models opt in per-tag — a fresh 22 GB pull never silently joins a run.
- Watch the **Process Log** (under the grid) — it narrates each model's load, first-token latency, prefill/decode tok/s and the unload confirm. Nothing happens invisibly.
- **[ ■ STOP ]** halts after the current model finishes its reply.
- Compare the dense table — STATE, secs, toks, decode tok/s — and click a row to expand the full output. **[ SAVE GRID ]** writes a markdown review to **shelf_exports/**.
- Chips show friendly names (`BASE · 32k`, adapter names) — hover for the full tag; the results table always shows full tags.
- Model RAM is released the moment each reply lands AND confirmed gone before the next model loads (`keep_alive:0` + `/api/ps` check on every compare call) — compare runs never leave models pinning memory.

## ▚ C · MODELS — specs & management (v0.4.4, F4)

- Every installed model as a **card**: capability badges (TOOLS / THINKING / VISION·mmproj), params · quant · native context · size (≈ RAM when loaded) · family — straight from ollama manifests, so **opening the tab never loads a model**.
- The host line shows the machine (CPU · RAM free · ollama version · what's RESIDENT) — speed numbers are always "measured on THIS rig".
- **Weights & adapters live under their base** (FROM lineage): every `glm-4.7-flash:<name>` tag nests under its base card with quant/size/ctx of its own.
- Each card carries the **last measured** decode/prefill tok/s + load seconds from ▚SHELF compare runs, with the model's reply as an **expandable section** (click to read the actual output).
- **KV/RAM planner** on every card: KV bytes/token from the manifest's attention geometry → KV totals at the running and native context, plus a resident-size estimate BEFORE you load anything. The **architecture** block (expandable) shows layers, experts N/active, attention shape (MLA flagged), rope base.
- **[ COMPARE ▸ ]** stages exactly that model in ▚SHELF — hit RUN CHECKED to measure it (one at a time).
- **Catalog** (below the cards): curated models with honest pros/cons + sizes — **[ INSTALL ▾ ]** downloads via ollama with live GB/% progress in the install log (one download at a time; it's a heavy job — never during training). **INSTALL ANY** takes any tag (`hf.co/owner/repo:Q4_K_M` works). **UNINSTALL** on each model card asks twice — and warns when the base carries adapters that would break.

### ▚ GET MORE — adapter library (v0.3.4)

Two sub-tabs, below the checklist. The panel collapses; the collapsed/expanded
state is remembered.

**LOCAL LIBRARY** — a live scan of the curated download root
(`models/hf_library/` in the `TULPA_WEIGHTS_HOME` workspace — a 20-repo selection the
background downloader keeps landing):

- **KIND** — `peft` (adapter_config.json), `gguf` (LoRA or full model in
  GGUF), `meta` (reference repos, weights deliberately skipped).
- **STATUS** — `downloaded` / `partial` (config landed, weights not yet) /
  `downloading` (dir still growing — newest file younger than 2 min).
- Actions per row. An adapter is stacked on **the base it was trained on**,
  read from the adapter itself (`adapter_config.json`, its Modelfile or its
  README): `glm-4.7-flash:32k` for the stock base, `glm-4.7-flash-abl:32k`
  for the abliterated one, and the new tag takes that base's prefix. If that
  base is in Ollama only under the name MODELS pulls it by (`hf.co/…`), the
  app makes the house tag from it first; if the base is not there at all,
  the button refuses and names both ways to get it.
  - **peft adapters → [ CONVERT & INSTALL ]** — the proven pipeline path:
    peft → `convert_lora_to_gguf.py` (f16) → Modelfile `FROM <that base>`
    + `ADAPTER` → `ollama create <prefix><name>` (prefix noise stripped:
    `lora-claudie-gguf` → tag `glm-4.7-flash:claudie`; the published Stolas
    pack → `glm-4.7-flash-abl:stolas`). Runs detached; the row shows
    progress and the checklist refreshes on success. Failures land inline in
    red — no half-created tags.
  - **gguf LoRAs → [ INSTALL ]** — already-converted adapters (a LoRA
    packaged as gguf): no conversion, just the Modelfile + create. Runs in
    the foreground (seconds) and needs no shell, so it works on macOS and
    Windows too, wherever `ollama` does. (Beware: some repos *named*
    "-LoRA-GGUF" actually ship full merged models — the scan sizes the
    largest gguf and sends anything >5 GB to CREATE TAG instead.)
  - **full merges (>5 GB) → [ CREATE TAG ]** — whole uncensored/distill
    models. This tags them as their **own full model** (`FROM` the gguf
    directly — *full model, separate base*; it is NOT stacked on your base).
    They appear in the checklist + BENCH picker like any tag.
  - CREATE TAG and CONVERT & INSTALL run as detached shell scripts (`bash`,
    `setsid`, `nohup`): Linux. On a system without them the button says so
    and points at `get_models.py`.
- New tags land in the SHELF checklist + BENCH picker automatically (both
  scan `/api/tags`) — compare them with the grid like anything else.

**SEARCH HUGGINGFACE** — live browsing of huggingface.co
(`GET /api/models?search=<q> glm&limit=30`, sorted by downloads):

- Each row shows downloads, last update and **COMPAT** — ✓ this base
  (glm-4.7/glm4.7) · glm-family (untested) · ✗ wrong arch (llama / mistral /
  gemma / qwen — download **blocked**).
- `[ OPEN HF PAGE ]` opens the repo page; `[ DOWNLOAD ]` queues the repo into
  `models/hf_library/<short>/` using the same detached `hf download` pattern
  as the library script — progress then shows in LOCAL LIBRARY.
- Runtime caveat: an ADAPTER applied to the Q4 base is usually fine (slight
  drift vs a bf16 merge); persona adapters are local-use only.

### ▚ BLEND LAB — multiple LoRAs on one tag (v0.3.4)

Stack 2–3 installed adapter tags into one `blend-*` tag:

1. Check the adapters you want; tune each **weight 0.0–1.0** with the
   − / + steppers (default 1.0).
2. Name it (`claudie-rp` → tag `glm-4.7-flash:blend-claudie-rp`) and
   **[ CREATE BLEND TAG ]**.
3. **Path A** — a Modelfile with *multiple ADAPTER lines* is tried first,
   **then verified**: live-testing on this machine's ollama **0.33.1** showed
   it *accepts* the multi-ADAPTER Modelfile with exit 0 but **silently keeps
   only the LAST adapter layer** — so `blend_create` counts the manifest's
   adapter layers after create, removes the half-blend if fewer survived, and
   falls through. On an ollama that truly stacks them, the blend is instant
   but the per-adapter weights are **not** applied — the UI says so honestly
   ("stacked at equal strength").
4. **Path B** — the fallback that actually blends: a weighted peft merge
   (`add_weighted_adapter`) runs detached via the workspace venv, converts
   the merged adapter to GGUF and creates the tag. This path **applies the
   weights** — but it loads the 30B base (~60 GB RAM), so only run it on a
   quiet machine; it takes minutes, not seconds. **Code-reviewed only —
   never live-run yet.**

Blend tags carry the ⚗ glyph in every friendly-name surface and fire in the
comparison grid like any adapter. Blending voices is experimental — outputs
may be coherent hybrids, one dominant voice, or mush; the comparison grid is
how you judge.

## ▚ D · FOUNDRY — train a LoRA

### ▚ MEMORY & CONTROL (top panel)

Live phosphor bars, refreshed every 10 s while FOUNDRY is open:

- **SYSTEM** — RAM in use / total (red past 90 %: close things).
- **TRAINER** — VmRSS of the `llamafactory-cli train` python + its uptime (**— IDLE** when nothing trains). **~70 GB during a run is the model + optimizer states — normal.**
- **OLLAMA** — resident model weights (from `/api/ps`), each model + size + expiry listed underneath.
- **SWAP** — swap in use (dim). Some swap during a 70 GB train is fine; *growing* swap + a stalled train log = thrash.
- **LOAD** — 1-min load average (red past 16 — the machine is "taking off").

**Fans roaring = normal vs thrash:** if the loss curve still moves and the log keeps growing, roaring fans are just training. **Load high + log frozen** = the machine is swap-thrashing — stop and restart when RAM frees up (the overnight pipeline also self-aborts on this signature since v0.3.1).

- `[ ⏸ PAUSE ]` / `[ ▶ RESUME ]` — SIGSTOP/SIGCONT to the trainer only, no confirm needed. **Pause frees CPU/compute** (load falls in seconds); **RAM stays held** — the TRAINER bar blinks red showing "⏸ PAUSED · N GB held". The pipeline's thrash guard knows a paused trainer is paused and will not kill it for being quiet.
- `[ ■ STOP TRAINING ]` — inline-confirm, then SIGTERM to **llamafactory-cli train** ONLY (SIGKILL fallback after 10 s; a paused trainer is woken first so the stop lands immediately). Greyed out when nothing trains.
- `[ ⏏ UNLOAD MODELS ]` — inline-confirm, then `ollama stop` for every resident model — frees their RAM at once.
- `[ ↻ ]` — refresh now.

### train

- Drop text components into the **DATASET COMPOSER** (`.jsonl` pairs merge into a trainable set; `.txt`/`.md`/`.csv` land as raw components) and **[ FINALIZE DATASET ]**.
- **SYNTHESIZE PAIRS** turns dropped `.txt`/`.md` raw components into continuation-style training pairs offline (deterministic) — instruction-style synthesis still runs in the `TULPA_WEIGHTS_HOME` workspace.
- Configure a run: **dataset, rank, epochs** (+ learning rate / cutoff).
- **v0.4.5 — the settings ADVISOR** (RAISE step 5, above the config row):
  picks the house recommendation from the selected dataset's pair count —
  `<300 pairs → rank 8 · 2 ep · lr 2.0e-4` · `sweet spot → rank 16 · 2 ep ·
  1.0e-4` (the proven house shape) · `medium → rank 16 · 1 ep first`
  · `large → rank 32 · 1 ep` — with one-click **APPLY** and a soft note when
  your fields differ from the rec. The **HOW TO CHOOSE** guide under it is
  the once-read human path: the one rule is **1 epoch → ▚ GATES → a second
  epoch only if style gates fail**; overfit looks like banned strings
  appearing and replies collapsing into template phrases. Every field label
  has a plain-language tooltip. Remember the **ARCH LOCK**: LoRA adapters
  train against `glm-4.7-flash` only — the Ornith/Qwen models are the
  inference/compare lane.
- `[ TRAIN ]` launches the local pipeline — **guard-checked** against a train already running. A finished FOUNDRY run auto-deploys: adapter → GGUF → ollama tag `glm-4.7-flash:fx-<ts>`, benchable in ▚ SHELF seconds later.
- `[ STOP ]` is the documented clean stop (SIGINT → SIGTERM to **llamafactory-cli train** only).
- **MARKETPLACE** previews future third-party compute (see VISION_BUSINESS.md in the WIKI).

## ▚ RAISE — raise a character (the funnel, F2)

Five steps, left to right — each step keeps a **SO FAR** strip of everything
before it, and per-character state persists. Steps 4 and 5 can be revisited
any time.

### 1 · CREATE

- Write one honest paragraph about the character (personality, voice, world,
  quirks) and hit **[ GENERATE SPEC ]** — one Z.AI call (glm-4.7-flash) drafts
  a structured spec: **Identity · Voice & Speech · Behaviour & Protocols ·
  Knowledge & Bounds · Style Fingerprint · Eval sketch** (8–10 probe ideas
  with expect/banned hints).
- The spec lands **editable** — fix the draft before keeping. `[ KEEP SPEC ]`
  writes it to `raise/<character>/spec.md`.
- Name + version fields sit under the stepper (placeholders: *Your character* / *4.7-T1*).
- Already have a goetica-style `training_export` folder? **[ IMPORT EXISTING
  PACKAGE ]** scans its inventory instead (persona card, corpora with pair
  counts, eval set, style contract, canon docs — found/missing per role).

### 2 · MATERIAL

- Drag & drop (or **[ + ADD FILES ]**, or paste) everything written about the
  character — `.txt` / `.md` / `.jsonl`.
- **[ ARRANGE WITH Z.AI ]** sorts every ~2k-char chunk into **VOICE** (style
  exemplars) · **CANON** (facts) · **DIALOGUE** (interaction) · **EVAL**
  (draft test probes) · **DISCARD** (noise) — one call per chunk, progress
  streams in the status line. VOICE+DIALOGUE text becomes continuation-style
  training pairs (the composer's deterministic pattern); pre-shaped `.jsonl`
  pairs pass through untouched; a digest paragraph summarizes what was kept
  and why.
- Everything lands under `raise/<character>/material/` and survives restarts.

### 3 · SUMMARY

- One dashboard: the spec card, the material digest, and the DATASET panel —
  pair count, ≈token estimate, and the category mix bar.
- Name the dataset (default `<character>_<version>`) and **[ FINALIZE
  DATASET ]** writes `pairs_alpaca.jsonl` + `dataset_info.json` into the
  `TULPA_WEIGHTS_HOME` workspace. **FINALIZE never overwrites an existing set** —
  a staged dataset (e.g. `your_character`, 592 pairs) shows as
  *already staged ✓* with its manifest, and TRAIN uses it as-is.

### 4 · EVALUATE — the GATES harness

- Pick a tag (any installed `glm-4.7-flash:*`) and an eval set (the funnel's
  draft, an imported package's `eval_set.jsonl`, or a character eval set you
  exported earlier), then **[ RUN GATES ]**.
- Every probe fires sequentially (~5–15 s each; 60 probes ≈ 5–15 min) with
  live progress. Byte gates: **EVERY** expect substring present + **EVERY**
  banned substring absent, case-sensitive. Register-ladder probes (intent
  containing "push" or a push field) also get heuristic gates — response
  length + verdict-sentence count — marked separately, never blocking.
- **Verdict: T1 READY only when ALL byte gates pass.** Base models are
  *expected* to fail — that is the harness doing its job.
- **[ EXPORT REPORT ]** → `gate_reports/<char>_<tag>_<ts>.md` (probe table +
  failing-gate evidence + reply heads). **[ SEND TO SHELF ]** ticks base +
  this tag in the SHELF checklist and switches there for the side-by-side.

### 5 · TRAIN

- Config row (rank 16 · alpha auto = 2×rank · lr 1.0e-4 or 2.0e-4 · epochs
  1–3 — the directions cap at 3, overfit kills the register ladder · cutoff
  2048). **[ WRITE CONFIG YAML ]** writes `configs/<dataset>.yaml` in the
  proven `my_character_lora` shape (template `glm4_7`) for review — the
  cloud kit runs it verbatim.
- **LOCAL** card: a live quiet-check (SYS RAM · trainer state · pipeline
  lock), then **[ TRAIN ]** with confirmation — the FOUNDRY's guarded
  pipeline (single flock, clean stop), progress tails in FOUNDRY (F5).
- **RUNPOD A100** card (engine v3 since 2026-09-09 — see
  the engine's cloud-training design): the cloud card drives
  `scripts/runpod_train.py` in the `TULPA_WEIGHTS_HOME` workspace — the dataset kit goes
  out as an **encrypted ephemeral public gist** (random passphrase per run,
  gist deleted in the same run's cleanup), an A100 pod trains it, and
  `fetch_adapter.py` brings the adapter back to
  `saves/<version>/adapter.tar.gz` with retries + resume. **No HuggingFace
  anywhere** — the old hf-login prerequisite is gone. Cleanup (pod DELETE +
  gist delete) is a TERMINAL step gated on verified retrieval (>50MB +
  decrypt + extract): error handling never destroys the artifact.

  **Prerequisites checklist** (the card shows the key status live; the
  button stays disabled with the precise missing list in its tooltip):

  | # | prerequisite                                | check on the card            | one-line fix                                       |
  |---|---------------------------------------------|------------------------------|----------------------------------------------------|
  | 1 | RunPod API key file, perms 0600             | `✓ runpod key file (N chars)` | paste key → **[ SAVE KEY ]** (writes `~/.config/tulpa/runpod_key`, 0600) |
  | 2 | dataset with `pairs_alpaca.jsonl`           | dropdown row with pair count + cost class | SUMMARY (step 3) → **[ FINALIZE DATASET ]** |
  | 3 | registered `dataset_info.json` for that set | dropdown rows without it are ⚠ + disabled | SUMMARY → VERIFY re-registers         |
  | 4 | config yaml (`configs/*.yaml`)              | dropdown; the set's own yaml auto-picks | **[ WRITE CONFIG YAML ]**                 |
  | 5 | no other cloud run active                   | inline `a cloud run is active` note | wait — one RunPod job at a time (lock-enforced) |

  **The flow:** pick dataset (version auto-fills from its name — the tag
  becomes `glm-4.7-flash:<version>`; each dropdown row shows pair count and
  cost class so you know which class you're buying) → **[ BUY & RUN ]** →
  inline confirm → **[ TRAIN ]**. The launch is written as an inspectable
  job script (`logs/tulpa_jobs/runpod-train.sh`), spawned detached, and
  polled live (status + the runner's stage-line tail; falls back to
  `logs/cloud_waiter.log` when the job log is empty). The **TRAIN QUEUE**
  mini-panel lists every staged set with pair counts and its own
  **[ BUY & RUN ]** — same gating, one click preselects the set.

  **PROGRESS (v0.4.3):** while a run is live, both cards show a live
  percentage, load and ETA — not just a tail. On the cloud side the pod
  serves its work dir over HTTP from the end of kit extraction
  (`runpod_train.py` STAGE 1.6 starts the `:8000` dir server early, and
  `fetch_adapter.py` polls `train.log` through it), parses the newest tqdm
  frame (carriage-return-safe, last-frame-wins in the final 4KB) and
  publishes `logs/cloud_progress.json` (atomic tmp+rename) every cycle.
  The card renders: a 24-cell amber bar driven by the **stage-weighted**
  pct (kit + pip = 10% · base-model pull = 10–60% over its ~25-min window ·
  train = 60–100% by step fraction · fetch = 100%), a label
  (`STAGE 3 · PULL` / `TRAIN 45% · step 90/200` / `FETCHING` — the label's
  % is the raw step fraction), a load row (`GPU ▓▓▓░░ 62% · VRAM ▓▓▓▓░
  76%` — GPU >90% sustained is normal mid-train, hover the row), and
  `ETA ~12m · $0.84 spent (rate $1.19/hr)` (spend = uptime × rate). No
  snapshot yet, or one gone stale (>90s)? The block dims to *stage unknown
  — tail below* and the runner log tail remains the fallback. The FOUNDRY
  local panel gets the same block from `local_progress` (stage TRAIN, raw
  step pct, `$0 — local GPU`), piggybacking its existing 15s poll and
  gated on `train_running()` so a quiet foundry costs one pgrep.

  **When the run finishes:** the card offers **[ DEPLOY ]** — the v3 chain
  as a second job (the engine's deploy chain):
  `tar xzf saves/<version>/adapter.tar.gz -C saves/<version>/` → find
  `adapter_model.safetensors` under it → `convert_lora_to_gguf.py` →
  `adapters/<version>.gguf` → Modelfile `FROM glm-4.7-flash:32k` +
  `ADAPTER` → `ollama create`. A failed convert (tensor mismatch) shows an
  honest red note with the intact adapter path. On success: **[ RUN GATES
  ]** jumps to EVALUATE with the new tag pre-targeted, and **[ SEND TO
  SHELF ]** ticks base + tag in the SHELF checklist.

  **Cost reality:** an A100 80GB runs ≈$1.19–1.59/hr (community).

  | set (pairs)           | est. time  | est. cost   | budget cap      |
  |-----------------------|------------|-------------|-----------------|
  | small play set (≤60)  | ~40–60 min | ≈$0.70–1.00 | hard stop $5    |
  | your_character (592)  | 50–80 min  | ≈$1.00–1.60 | hard stop $5    |
  | my_character (3,866)  | ~2–3× data | ≈$2.50–4.50 | hard stop $5    |

  The engine polls its own spend every 2 min and terminates the pod the
  moment the cap would be exceeded — and the destructive cleanup runs only
  after the adapter is verified on disk — there is **no code path that
  leaves a pod running or destroys an adapter**, and the local wrappers
  never signal any process.

## ▚ TABS & KEYS

- `F1` BENCH · `F2` RAISE · `F3` SHELF · `F4` MODELS · `F5` FOUNDRY · `F6` cycles (⚙ SETTINGS rides the gear). Plain keys `1`–`6` also switch (not while typing).
- If free RAM drops under 3 GB the app holds back automatic fetches and shows a LOW SYSTEM MEMORY banner — manual actions keep working.
