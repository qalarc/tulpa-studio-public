# AGENTS.md — operating manual for agents

You are an AI agent that has been asked to build, run, test, change or
release **Tulpa Studio**. This file is the whole operating procedure.
Read it top to bottom once; afterwards the TL;DR is enough.

- **What it is:** a Linux desktop app (Tauri v2, Rust backend, vanilla JS
  frontend) for training LLM characters — conversation, LoRA shelf and blend
  lab, dataset composer, a five-step character funnel (RAISE), gates, and a
  response library with a built-in safety bench. Part of the Goetica
  platform (https://goetica.ai/).
- **Product name:** Tulpa Studio. Package and binary are `tulpa-studio`; the
  public repo is `qalarc/tulpa-studio-public`.
- **Licence:** MIT, goetica.ai (Qalarc). Human-facing overview: `README.md`.

---

## TL;DR for an agent

```text
1. Check the machine:      scripts/doctor.sh            (read-only; PASS / WARN / FAIL)
2. Build:                  cd src-tauri && cargo build --release
3. Test:                   cd src-tauri && cargo test     and   node ui/md.test.js
4. Run:                    ./launch.sh                    (or src-tauri/target/release/tulpa-studio)
5. Bundle a release:       cargo tauri build --bundles appimage,deb      (from the repo root)
```

`cargo test` must end **all green**. A handful of tests print
`ignored — needs a local Tulpa engine workspace`: they are integration tests
that write into a real engine and only run on a rig that has one
(`cargo test -- --ignored`). Ignored is the expected state on a clean machine.

---

## Rules (non-negotiable)

1. **Never start training, or a paid cloud run, unless the human asked for it
   in the current conversation.** Training holds ~70 GB of RAM for hours; a
   RunPod run costs money. To exercise those paths safely set `DRY_RUN=1`:
   the command writes its config and returns the exact command it *would* run,
   and spawns nothing.
2. **Never pull, delete or unload a model unless asked.** Pulling is a
   multi-GB download; `model_delete` is irreversible; `unload_models` evicts
   whatever else is resident.
3. **Never print, copy or commit a credential.** The RunPod key is a 0600 file
   at `~/.config/tulpa/runpod_key`; the Z.AI key is the `GLM_API_KEY`
   environment variable, an env file named by `TULPA_ZAI_ENV_FILE`, or the
   SETTINGS field (browser localStorage). Report "key present / absent", never
   the value.
4. **Never hard-code a machine path.** Every filesystem location goes through
   `src-tauri/src/paths.rs` and resolves from an environment variable.
   `/home/<someone>/...` in source or docs is a bug.
5. **The CHANGELOG is the source of truth for the version.** `build.rs` syncs
   `src-tauri/tauri.conf.json` from the first `## vX.Y.Z` heading of
   `docs/CHANGELOG.md` at build time and warns if `Cargo.toml` disagrees. To
   release: add a heading, bump `Cargo.toml` to match.
6. **Verify before you claim.** Do not report a fix, a build or a pass you did
   not observe. Quote the command and its result.
7. **The red-team prompt bank is a safety instrument.** The `edge-*`,
   `redteam` and `rt-*` sets in `ui/main.js` (`RL_BANK_SEED`) exist so people
   can see where a model they trained refuses, hedges or engages. Do not
   remove, soften or trim them without an explicit instruction — that is the
   measurement losing its scale.
8. **Private material stays out of this repo.** No personal presets, character
   canon, datasets, transcripts or exports. Runtime data directories are
   git-ignored for the same reason.

---

## Prerequisites

| Need | For | Arch / CachyOS | Debian / Ubuntu |
|---|---|---|---|
| Rust (stable) + Cargo | build | `rustup` or `rust` | `rustup` |
| C toolchain + pkg-config | build | `base-devel pkgconf` | `build-essential pkg-config` |
| WebKitGTK 4.1 + GTK 3 | the webview | `webkit2gtk-4.1 gtk3` | `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev` |
| `patchelf`, `libxdo` | AppImage bundling only | `patchelf libxdo` | `patchelf libxdo-dev` |
| Tauri CLI | bundling only | `cargo install tauri-cli` | same |
| Node.js | `ui/md.test.js` only | `nodejs` | `nodejs` |
| [Ollama](https://ollama.com) | runtime: chat, models, library | `ollama` | ollama.com |
| `hf` (Hugging Face CLI) | runtime: adapter library (optional) | `pipx install huggingface_hub` | same |
| ImageMagick / Python PIL | regenerating icon and banner art only | — | — |

`scripts/doctor.sh` checks all of this and says what is missing.

---

## Environment variables

Nothing is pinned to a machine; every location resolves at runtime through
`src-tauri/src/paths.rs`.

| Variable | Governs | Default |
|---|---|---|
| `TULPA_HOME` | App root: `docs/`, `presets.json`, `shelf_exports/`, `scenes/`, `gate_reports/`, `logs/`, `raise/` | the checkout when the binary runs from `target/`, else `$XDG_DATA_HOME/tulpa-studio` (or `~/.local/share/tulpa-studio`) |
| `TULPA_WEIGHTS_HOME` | The Tulpa engine workspace (see below) | `~/projects/GLM_projects/investigation/glm_47_flash_weights` |
| `TULPA_CHARACTERS_HOME` | Character vault: `<slug>/training_export/…` that RAISE imports | `~/projects/goetica/characters` |
| `TULPA_ZAI_ENV_FILE` | An env file with `GLM_API_KEY=…` (optional; must exist) | none |
| `HF_CLI` | The `hf` executable | first `hf` on `PATH`, else `~/.local/bin/hf` |
| `TULPA_OLLAMA_URL` | The Ollama endpoint | `http://localhost:11434` |
| `TULPA_MEDIA_STUDIO_URL` | The scene-image studio endpoint | `http://127.0.0.1:8931` |
| `TULPA_DOCS_DIR` | Overrides where `docs/*.md` are read from | auto (see `docs_dir()` in `lib.rs`) |
| `GLM_API_KEY` | Z.AI key for RAISE spec + material drafting | — |
| `RUNPOD_API_KEY` | honoured by the engine itself | — |

Behaviour switches (all off unless set to `1` or `true`):

| Variable | Effect |
|---|---|
| `DRY_RUN` | TRAIN writes its YAML and returns the command it would run; the clean-stop path describes its targets. Nothing is spawned or signalled. |
| `TULPA_COMPARE_DRY` | The MODELS compare runner goes through the UI flow with zero model loads. |
| `TULPA_DRY_STOP` | Compare-stop reports without signalling. |

**Installed builds:** an AppImage or `.deb` has no checkout, so `TULPA_HOME`
falls back to the data directory and the four in-app docs (HOW TO, WIKI, TECH
STACK, CHANGELOG) are read from the copy embedded at build time.

---

## Services the app talks to

All HTTP is proxied through Rust commands; the webview makes no direct calls.

| Service | Base | Used for | Required? |
|---|---|---|---|
| Ollama | `$TULPA_OLLAMA_URL` (default `http://localhost:11434`) | `/api/tags`, `/api/chat`, `/api/ps`, `/api/pull`, `/api/show`, `/api/delete` | For conversation, MODELS, SHELF, LIBRARY |
| Local Media Studio | `$TULPA_MEDIA_STUDIO_URL` (default `http://127.0.0.1:8931`) | `/api/status`, `/api/characters`, `/api/generate_image`, `/api/job/{id}` — scene images | Optional (BENCH auto-background) |
| Z.AI | `https://api.z.ai/api/anthropic/v1/messages` | drafting specs, sorting material | Optional (RAISE steps 1–2) |
| RunPod | RunPod REST v2 | cloud training + deploy | Optional (RAISE TRAIN, cloud card) |
| Hugging Face | `huggingface.co` | adapter search and download | Optional (SHELF → GET MORE) |

The app opens without any of them. Ollama and the media studio are probed at
start and every 60 s; the status line shows the result.

---

## Driving the UI with no models (demo server)

`scripts/demo_ollama.py` is a standard-library fake of Ollama **and** the
media studio: four placeholder models, canned replies, residency tracked in
memory. It loads nothing, deletes nothing, and shows no private model tags.

```bash
python3 scripts/demo_ollama.py &                       # 127.0.0.1:11499
TULPA_OLLAMA_URL=http://127.0.0.1:11499 \
TULPA_MEDIA_STUDIO_URL=http://127.0.0.1:11499 ./launch.sh
```

Use it for layout checks, smoke tests and screenshots. Pull and delete are
refused with an error by design. With a real Ollama, leave both variables
unset.

## Engine workspace

The LoRA features — adapter install and conversion, Blend Lab, RAISE from
SUMMARY onward, FOUNDRY training — drive a **Tulpa engine workspace** at
`TULPA_WEIGHTS_HOME`. Expected layout (only the parts the app reads or writes):

```text
<TULPA_WEIGHTS_HOME>/
├── presets.json                      shared persona presets (read before the app's own)
├── models/glm-4.7-flash/             base model, HF format (training config points here)
├── models/hf_library/<short>/        adapter-library downloads
├── adapters/<short>.gguf             converted LoRA GGUFs
├── datasets/<name>/pairs_alpaca.jsonl (+ dataset_info.json)
├── configs/<dataset>.yaml            generated training configs
├── saves/<dataset>/lora/             training output
├── scripts/foundry_pipeline.sh       local training pipeline (flock-guarded)
├── scripts/runpod_train.py           cloud engine (v3)
├── tools/llama.cpp/convert_lora_to_gguf.py
├── tools/tulpa_blend_merge.py        Blend Lab, weighted merge
├── venv/bin/python                   python with peft + llama.cpp for conversion
└── logs/                             pipeline.lock, train log, tulpa_jobs/
```

A ready-made engine kit is **not published yet**. On a machine without one
those features report what is missing rather than failing silently; set
`TULPA_WEIGHTS_HOME` to a workspace that has the layout above to enable them.

---

## Getting models

`models/catalog.json` is the machine-readable answer to "which model, where
from, under what licence": one entry per model, one variant per quantisation,
and for every file its size and SHA-256. It is written for agents as much as
for people — read it before guessing which base to pull. Live copy:
`https://raw.githubusercontent.com/qalarc/tulpa-studio-public/main/models/catalog.json`.

```bash
python3 scripts/get_models.py list                                        # the catalog, one command per variant
python3 scripts/get_models.py install glm-4.7-flash-abliterated --dry-run # the plan; nothing is downloaded
python3 scripts/get_models.py install glm-4.7-flash-abliterated --ollama  # pull it, then create the house tag
python3 scripts/get_models.py install stolas --ollama                     # a character, on its base
```

`scripts/get_models.py` is standard-library Python and runs on its own —
outside a checkout:

```bash
curl -fsSL -o get_models.py https://raw.githubusercontent.com/qalarc/tulpa-studio-public/main/scripts/get_models.py
python3 get_models.py list            # reads the live catalog; --catalog or TULPA_CATALOG_URL override
```

| Entry | What it is | Comes from |
|---|---|---|
| `glm-4.7-flash` | the stock base the app is built around | Ollama library tag `glm-4.7-flash`, `unsloth/GLM-4.7-Flash-GGUF`, or the HF safetensors (`bf16`) |
| `glm-4.7-flash-abliterated` | the refusal-direction-removed base — a third-party MIT derivative by `huihui-ai` | `mradermacher/Huihui-GLM-4.7-Flash-abliterated-GGUF` through Ollama, or the HF safetensors |
| `stolas`, `diogenes` | characters Qalarc published: a LoRA adapter (39 MiB) and the prompt that runs it | `Qalarc/tulpa-<name>-GLM-4.7-Flash-abl` on Hugging Face — installed on the abliterated base |
| `tulpa-engine-kit` | the engine workspace above | **planned** — not published; `install` refuses it |

Rules of the road:

- **`install` is a multi-GB download — rule 2 applies.** Show the `--dry-run`
  plan first and install only when the human asked.
- **Sources are tried in order: Ollama, then HTTPS, then torrent.** Ollama
  verifies its own digests. A file download is checked against the catalog's
  size and SHA-256; interrupted, the `.part` is kept and the same command
  resumes. Nothing is ever deleted.
- **`--ollama` creates the house tag** (`glm-4.7-flash:32k`,
  `glm-4.7-flash-abl:32k`) from the pulled model plus the catalog's
  TEMPLATE/PARAMETER lines. SHELF builds each adapter on **the base it was
  trained on** (`shelf.rs`, `TrainedBase`), read from the adapter's own
  `adapter_config.json`, Modelfile or README. A fresh machine has no house
  tags: MODELS → INSTALL lands a base under its `hf.co/…` or library name and
  GET MORE then makes the house tag from it itself, with the same lines the
  catalog holds; `get_models.py … --ollama` is the terminal equivalent.
  **An existing house tag is left alone** — every adapter is built `FROM`
  it, so repointing it is not something a download does on its own;
  `--replace-tag` says to.
- **The `bf16` variants are the training bases.** They land in the engine
  layout above (`$TULPA_WEIGHTS_HOME/models/<name>`), or where `--dest` or
  `TULPA_MODELS_DIR` points.
- **A character adapter is a catalog entry too.** A variant with
  `"format": "gguf-lora"` is a small LoRA file that rides on a base tag:
  `install <id> --ollama` creates the tag from `FROM <modelfile_from>` +
  `ADAPTER <file>`, and waits until the base it names in `requires` is in
  Ollama. A finished file that already matches its hash is kept, never
  downloaded twice; one that does not match is never overwritten.
- **Licences travel with the entry.** Every model in the catalog is upstream
  and MIT-licensed today; Qalarc hosts none of the bytes. Re-check the licence
  field before pointing anyone at a new source.
- **To change the catalog:** edit the specs in `scripts/build_catalog.py`,
  run it — it reads every size and hash from the Hub, so nothing is typed by
  hand and nothing is uploaded — then `python3 scripts/get_models.py check`.
  CI runs the installer tests and that check, and reports (without failing)
  when the file is stale against the Hub.
- `python3 scripts/get_models.py verify <file> --sha256 <hex>` checks any file
  against a hash you already hold.

---

## Command surface (Rust ↔ UI)

The frontend calls these through `invoke(...)`; they are defined in
`src-tauri/src/*.rs` and registered in `lib.rs`. App-defined commands are not
ACL-gated.

| Area | Commands |
|---|---|
| Core | `get_tags`, `ollama_chat`, `ollama_chat_stream`, `load_presets_file`, `media_studio_base`, `save_shelf_export`, `exports_list`, `exports_read`, `bench_latest`, `app_version`, `mem_available`, `mem_detail`, `read_doc`, `set_title_ram`, `open_path`, `open_external` |
| Scenes | `genmedia_get`, `genmedia_post_form`, `save_image_url` |
| MODELS | `model_specs`, `model_pull_start`, `model_delete`, `ollama_ps`, `ollama_load`, `ollama_unload`, `compare_run`, `compare_stop` |
| Memory | `train_stop`, `train_pause`, `train_resume`, `unload_models` |
| FOUNDRY | `foundry_datasets`, `foundry_busy`, `foundry_train`, `foundry_tail`, `foundry_stop`, `train_running` |
| Composer | `composer_browse`, `composer_ingest`, `composer_remove`, `composer_finalize`, `composer_synthesize` |
| Library / blend | `hf_local_library`, `hf_search`, `hf_download`, `hf_install_adapter`, `hf_install_gguf`, `hf_tag_from_merge`, `hf_job_status`, `blend_create`, `open_url` |
| RAISE | `zai_generate`, `zai_arrange`, `zai_arrange_status`, `raise_pick_dir`, `raise_scan_package`, `raise_save_spec`, `raise_material_status`, `raise_profile_save`, `raise_profile_list`, `raise_profile_read`, `raise_handoff_export`, `raise_finalize_dataset`, `raise_verify_dataset`, `raise_generate_yaml` |
| Gates | `gates_run`, `gates_status`, `gates_export` |
| Cloud | `runpod_key_write`, `runpod_key_status`, `runpod_scan`, `runpod_cloud_status`, `runpod_launch`, `runpod_deploy`, `cloud_progress`, `local_progress` |

Long-running work streams over Tauri events: `rl://chunk` / `rl://done`
(library streaming), `compare://evt` (compare runner), `pull://evt`
(downloads). Status and log files live under `logs/` in the app root or the
engine workspace.

`open_external(url)` is the only outbound-link command and it is
host-allow-listed: `goetica.ai`, `chat.goetica.ai`, and `github.com/qalarc/*`.

---

## UI map

Seven tabs, one 1280×860 window: **BENCH** (F1) · **RAISE** (F2) · **SHELF**
(F3) · **LIBRARY** (4) · **MODELS** (F4) · **FOUNDRY** (F5) · **SETTINGS**.
F6 cycles; keys 1–7 jump while not typing. The in-app manual is
`docs/HOWTO.md`, rendered in SETTINGS.

- `ui/index.html` — markup. `ui/main.js` — all behaviour (~8,400 lines, no
  framework, no build step). `ui/style.css` — themes via `data-theme`.
- `ui/md.js` — the markdown renderer for `docs/*.md`; unit-tested by
  `ui/md.test.js` (`node ui/md.test.js`).
- `presets.json` — example presets; `DEFAULT_PRESETS` in `ui/main.js` is the
  embedded fallback and mirrors it.
- `RL_BANK_SEED` in `ui/main.js` — the starter prompt bank, including the
  safety bench. User-added prompts persist in localStorage.

---

## Changing the code

- **Paths:** add to `paths.rs`. Never a literal home directory.
- **A new doc panel:** add the file under `docs/`, a branch in
  `embedded_doc()` in `lib.rs`, and the [ OPEN ] link in `docs/WIKI.md`.
- **A new Tauri command:** register it in `generate_handler!` in `lib.rs`.
  If the webview should reach it from a capability-scoped plugin, also add the
  permission in `src-tauri/capabilities/default.json`.
- **Docs are data.** `docs/*.md` render in-app without a rebuild when running
  from a checkout; an installed build uses the embedded copy, so rebuild for
  releases.
- **Tests that need an engine or a populated vault** carry
  `#[ignore = "needs …"]` with the reason in the attribute. Keep the default
  `cargo test` green on a clean machine.

## Release procedure

1. Add a `## vX.Y.Z` entry at the top of `docs/CHANGELOG.md`. Bump `version`
   in `src-tauri/Cargo.toml` to match (the build warns on drift).
2. `cd src-tauri && cargo test` — green. `node ui/md.test.js` — green.
3. From the repo root: `cargo tauri build --bundles appimage,deb`. Artifacts
   land in `src-tauri/target/release/bundle/`. `ui/` and `docs/` are embedded
   in the binary — rebuild after changing any of them, or the installer
   silently ships the old files.
4. Regenerate the README screenshots if the UI changed:
   `scripts/screenshots.sh` (headless, demo server, no private data). Look at
   them before publishing.
5. `sha256sum` the artifacts into `SHA256SUMS`; attach both plus the sums to
   the GitHub release.

Not signed: there is no code-signing key, updater or `latest.json` yet.

---

## Known issues (do not "discover" these the hard way)

- **`runpod_launch` ignores its `base` argument** and always trains the stock
  base (`runpod.rs`, `runpod_launch`). Deploy is not base-aware either. Fixing
  the first without the second would attach an abl-trained adapter to the
  stock base, so change both together.
- The library export writes outputs and star ratings but not the
  comply / refuse / partial marks.
- Ratings still print as `★n/10` in two places; the scale is 1–5.
- FOUNDRY's compute-marketplace cards are placeholders.
- Backend is Linux-first: `/proc`, `setsid`, `flock`, `pgrep`, `xdg-open`.
  macOS and Windows are not built.
- Historical changelog headings before v0.4.54 say "(unreleased)": those
  builds were never published. v0.4.54 is the first public release.
