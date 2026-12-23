# WIKI — doc index

Guides that live **inside this app** (SETTINGS tab panels, rendered from these
markdown files at runtime): HOW TO (usage), TECH STACK (build), CHANGELOG
(release history).

Everything below is external — the [ OPEN ] button launches it in your
default browser.

- [goetica.ai](https://goetica.ai/) — the Goetica platform: every element of a character, together
- [Tulpa Studio on goetica.ai](https://goetica.ai/suite/companions) — this app's page on the platform
- [Releases](https://github.com/qalarc/tulpa-studio-public/releases) — installers and checksums
- [Source + AGENTS.md](https://github.com/qalarc/tulpa-studio-public) — how agents build, run and verify the app
- [LICENCE](https://github.com/qalarc/tulpa-studio-public/blob/main/LICENSE) — MIT

Where things live on your machine is environment-configured (see AGENTS.md in
the repository): `TULPA_HOME`, `TULPA_WEIGHTS_HOME`, `TULPA_CHARACTERS_HOME`,
`TULPA_ZAI_ENV_FILE`, `HF_CLI`.

Editing any `docs/*.md` in a checkout changes the app — no rebuild, no code.
They are plain markdown: headings, lists, bold/italic, code spans + fences,
and links that render as [ OPEN ] buttons. An installed build carries the
docs embedded in the binary.
