# PlutoChat CLI

Terminal client for the **Wolkyen API** (`Pluto 1.8`, `Minico M2`, `Neptun3 Two Pro`, and more), made by [Wolkyen](https://wolkyen.com).

Single native Rust binary (~2.4 MB, ~4.5 MB RAM) with zero runtime dependencies.

## Features

- **Multi-model switching over one Wolkyen key:** Switch models anytime with `/models Pluto 1.8` (default), `/models M2` (Minico M2), `/models Neptun3 Two Pro`, or run `/models` for an interactive picker. Active model and real-time `tok/s` are shown at the bottom-left.
- **Streaming chat & TUI:** Markdown formatting, hidden reasoning shown as a live `thinking... Xs` timer, live `/` command menu, and an interactive `/settings` menu.
- **Controlled `bash` tool:** Every requested shell command waits for strict `y` / `n` approval (`v` opens a scrollable full-command viewer when truncated). Uses `bash` on Linux/macOS and PowerShell automatically on Windows, with on/off toggle and configurable timeout (default: infinite) in `/settings`.
- **Built-in `web_fetch` tool:** Fetches clean plain text from any public URL (capped at 2,000 characters, stripping HTML, scripts, images, videos, and other non-text elements). Works without a Fly API key and can be toggled in `/settings`.
- **Optional Fly web search & `/fly answer`:** Add a [Fly API](https://wolkyen.com/fly-api) key during setup, via `/fly`, or in `/settings` to enable the `web_search` tool (powered by `fly-1.8-lite`, configurable per-turn limit, default 2) and `/fly answer "prompt"` (direct `fly-1.8` answer printed in chat without entering AI memory).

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

## First-Launch Setup & API Keys

Run `pluto`:

1. **Wolkyen API key (required):** Get an API key at [wolkyen.com/wolkyen-api](https://wolkyen.com/wolkyen-api) and paste it at the `>` prompt. One key works across every model on the Wolkyen API and is verified via `GET /v1/pluto/health` (no tokens spent).
2. **Fly API key (optional):** Get a key at [wolkyen.com/fly-api](https://wolkyen.com/fly-api) for live web search and `/fly answer`, or press `Enter` to skip and add it later in `/settings` or with `/fly`.

Keys are encrypted on-device and stored locally at:
- **Linux / macOS:** `~/.config/plutochat/config.json` (`0600`)
- **Windows:** `%APPDATA%\plutochat\config.json`

API docs: [Wolkyen API](https://wolkyen.com/docs/wolkyen-api) · [Fly API](https://wolkyen.com/docs/fly-api)

## Controls & Commands

Type `/` in chat to open the interactive command menu (`↑`/`↓` select, `Tab` complete, `Enter` run, `Esc` dismiss).

| Key / Command | Action |
|---|---|
| `Enter` | Send message |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | Insert new line |
| `Up` / `Down` / `PageUp` / `PageDown` / Mouse wheel | Scroll conversation |
| `y` / `n` | Approve or deny a requested bash command |
| `v` | Open/close scrollable full-command viewer (when truncated) |
| `Esc` | Cancel active stream or running tool |
| `Ctrl+C` | Cancel active stream/tool, or quit |
| `Ctrl+L` or `/clear` | Clear conversation |
| `/model` or `/models` | Open model picker (supports `Tab` completion after `/model `) |
| `/model Pluto 1.8` / `/model M2` / `/model Neptun3` | Switch active model directly |
| `/fly answer "prompt"` | Direct Fly 1.8 answer (ephemeral, not in AI memory) |
| `/settings` | Open interactive settings menu (`Esc` saves & closes) |
| `/key` or `pluto --reset-key` | Update Wolkyen API key |
| `/fly` or `/fly <key>` | Add or update optional Fly API key |
| `/fly clear` | Remove Fly API key |
| `/quit` or `/exit` | Quit |

## License

Licensed under the [Apache License 2.0](LICENSE) — © 2026 [Wolkyen](https://wolkyen.com).
