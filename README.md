# PlutoChat CLI

Terminal client for the **Wolkyen API** (`Pluto 1.8`, `Pluto 1.8 Lite`, `Minico M2`), made by [Wolkyen](https://wolkyen.com).

Single native Rust binary (~2.4 MB, ~4.5 MB RAM) with zero runtime dependencies.

## Features

- **Multi-model switching, effort & speed:** Switch between `Pluto 1.8` (default), `Pluto 1.8 Lite`, and `Minico M2`, with reasoning effort (`Low`/`High` on `Pluto 1.8` & `M2`) and speed mode (`Fast`/`Ultrafast` on `Pluto 1.8 Lite`).
- **Built-in tools (`bash`, `web_fetch`, optional Fly search):** Strict `y`/`n`-approved `bash` (PowerShell on Windows, with scrollable full-command viewer), clean plain-text `web_fetch` (2,000-char cap, no Fly key needed), and optional [Fly API](https://wolkyen.com/fly-api) web search + ephemeral `/fly answer "prompt"`.
- **Headless one-shot mode (`pluto oneshot "<prompt>"`):** Runs tasks with auto-approved bash (after `y`/`n` confirmation) and prints only the final answer, with dedicated Oneshot settings in `/settings`.
- **Signed self-updater (`pluto update`):** Auto-detects 6 OS/arch targets, verifies offline Ed25519-signed checksums, and updates in-place while keeping your settings and encrypted API keys.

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
