# PlutoChat CLI

Terminal client for the **Wolkyen API** (`Pluto 1.8`, `Pluto 1.8 Lite`, `Minico M2`), made by [Wolkyen](https://wolkyen.com).

Single native Rust binary (~2.4 MB, ~4.5 MB RAM) with zero runtime dependencies.

## Features

- **Multi-model switching, effort & speed:** Switch between `Pluto 1.8` (default), `Pluto 1.8 Lite`, and `Minico M2` anytime with `/model Pluto 1.8`, `/model Pluto 1.8 Lite`, `/model M2`, or `/model` for an interactive picker. Control reasoning depth on `Pluto 1.8` & `M2` with `/effort low` or `/effort high` (default: `High`), and switch speed on `Pluto 1.8 Lite` with `/speed fast` (default) or `/speed ultrafast` (Wolkyen Pro). Active model, mode, and real-time `tok/s` are shown at the bottom-left.
- **Controlled `bash` tool:** Every requested shell command waits for strict `y` / `n` approval (`v` opens a scrollable full-command viewer when truncated). Uses `bash` on Linux/macOS and PowerShell automatically on Windows, with on/off toggle and configurable timeout (default: infinite) in `/settings`.
- **Headless one-shot mode (`pluto oneshot "<prompt>"`):** Runs your task in the background with auto-approved bash (requires bash enabled in `/settings` and explicit `y`/`n` confirmation before starting), then prints only the model's final answer and exits. Dedicated **Oneshot settings** in `/settings` let you pick the oneshot model, effort (`Low`/`High` for `Pluto 1.8` & `M2`) or speed (`Fast`/`Ultrafast` for `Pluto 1.8 Lite`), max bash rounds (default: unlimited), web search mode (`off`, `Fly`, `Fetch`, `Fly + Fetch`), and web rounds.
- **Built-in `web_fetch` tool:** Fetches clean plain text from any public URL (capped at 2,000 characters, stripping HTML, scripts, images, videos, and other non-text elements). Works without a Fly API key and can be toggled in `/settings`.
- **Optional Fly web search & `/fly answer`:** Add a [Fly API](https://wolkyen.com/fly-api) key during setup, via `/fly`, or in `/settings` to enable the `web_search` tool (powered by `fly-1.8-lite`, configurable per-turn limit, default 2) and `/fly answer "prompt"` (direct `fly-1.8-lite` answer printed in chat without entering AI memory).
- **Built-in self-updater (`pluto update`):** Automatically detects your OS & architecture (`linux-x86_64`, `linux-i686`, `linux-arm64`, `linux-armv7`, `macos-arm64`, `windows-x86_64`), verifies Ed25519-signed release checksums, shows disk space needed, asks `y`/`n`, streams with a live progress bar, and updates in-place while keeping your settings and encrypted API keys.
- **Themes, speed stats & API cost calculator:** Switch between 5 built-in themes via `/theme <name>` (with `Tab` autocomplete) or in `/settings` (`Pluto Blue`, `Wolkyen Ember`, `Terminal Matrix`, `Sakura Violet`, `Nord Frost`), choose `Simple` (live `tok/s`) or `Advanced` (live + per-answer peak `top` and `low` `tok/s`) speed stats, and toggle a live bottom-right **API cost calculator** priced from [wolkyen.com/docs/wolkyen-api](https://wolkyen.com/docs/wolkyen-api).
- **Smooth scrolling, `/retry`, `/undo` & update check:** Scroll chat with `Up`/`Down`, `Alt/Ctrl+Up/Down`, `PageUp`/`PageDown`, `Home`/`End`, mouse wheel, or a draggable right-edge scrollbar (stays pinned while streaming). Use `/retry` to regenerate the last response and `/undo` to roll back the last turn and revert non-read-only bash file changes (with honest warnings for irreversible external actions). A silent 24h-cached startup check lets you know when a newer release is available.

## Setup

### Linux (Debian / Ubuntu / Arch / etc.) & macOS

```bash
git clone https://github.com/Wolkyen/PlutoChat-CLI.git
cd PlutoChat-CLI
./install.sh
```

### Windows (PowerShell)

```powershell
git clone https://github.com/Wolkyen/PlutoChat-CLI.git
cd PlutoChat-CLI
.\install.ps1
```

The installer checks for Rust (installing it if needed), compiles the release binary, and sets up:

- `pluto`
- `plutochat`
- `plutocli`

Prebuilt binaries for Linux (`x86_64`, `i686`, `arm64`, `armv7`), macOS (Apple Silicon), and Windows (`x86_64`) are also available on [GitHub Releases](https://github.com/Wolkyen/PlutoChat-CLI/releases).

## First-Launch Setup & API Keys

Run `pluto`:

1. **Wolkyen API key (required):** Get an API key at [wolkyen.com/wolkyen-api](https://wolkyen.com/wolkyen-api) and paste it at the `>` prompt. One key works across every model on the Wolkyen API and is verified via `GET /v1/pluto/health` (no tokens spent).
2. **Fly API key (optional):** Get a key at [wolkyen.com/fly-api](https://wolkyen.com/fly-api) for live web search and `/fly answer`, or press `Enter` to skip and add it later in `/settings` or with `/fly`.

Keys are encrypted on-device and stored locally at:
- **Linux / macOS:** `~/.config/plutochat/config.json` (`0600`)
- **Windows:** `%APPDATA%\plutochat\config.json`

API docs: [Wolkyen API](https://wolkyen.com/docs/wolkyen-api) · [Fly API](https://wolkyen.com/docs/fly-api)

## CLI Commands

All subcommands work identically with `pluto`, `plutochat`, and `plutocli`:

| Command | Action |
|---|---|
| `pluto` | Launch the interactive TUI |
| `pluto update` | Check GitHub Releases, show space needed, confirm `y`/`n`, and update in-place |
| `pluto oneshot "<prompt>"` | Headless mode with auto-approved bash (requires bash ON + `y`/`n` confirmation) |
| `pluto --reset-key` | Re-enter your Wolkyen API key |
| `pluto --version` / `--help` | Print version or help |

## TUI Controls & Slash Commands

Type `/` in chat to open the interactive command menu (`↑`/`↓` select, `Tab` complete, `Enter` run, `Esc` dismiss).

| Key / Command | Action |
|---|---|
| `Enter` | Send message |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | Insert new line |
| `Up` / `Down` / `Alt+Up` / `Alt+Down` / `PageUp` / `PageDown` / Mouse wheel & scrollbar | Scroll conversation (`Home`/`End` jump to top/bottom) |
| `y` / `n` | Approve or deny a requested bash command |
| `v` | Open/close scrollable full-command viewer (when truncated) |
| `Esc` | Cancel active stream or running tool |
| `Ctrl+C` | Cancel active stream/tool, or quit |
| `Ctrl+L` or `/clear` | Clear conversation |
| `/model` or `/models` | Open model picker (supports `Tab` completion after `/model `) |
| `/model Pluto 1.8` / `/model Pluto 1.8 Lite` / `/model M2` | Switch active model directly |
| `/effort` / `/effort low` / `/effort high` | Toggle or set reasoning effort on `Pluto 1.8` & `M2` (`Low` / `High`, default `High`) |
| `/speed` / `/speed fast` / `/speed ultrafast` | Toggle or set speed mode on `Pluto 1.8 Lite` (`Fast` default, `Ultrafast` Pro) |
| `/fly answer "prompt"` | Direct Fly 1.8 Lite answer (ephemeral, not in AI memory) |
| `/theme` or `/theme <name>` | Cycle or switch UI theme (`Tab` autocomplete) |
| `/retry` | Revert last turn's edits and regenerate response |
| `/undo` | Pop last turn and revert non-read-only bash file changes |
| `/settings` | Open interactive settings menu (`Esc` saves & closes) |
| `/key` | Update Wolkyen API key |
| `/fly` or `/fly <key>` | Add or update optional Fly API key |
| `/fly clear` | Remove Fly API key |
| `/quit` or `/exit` | Quit |

## License

Licensed under the [Apache License 2.0](LICENSE) — © 2026 [Wolkyen](https://wolkyen.com).
