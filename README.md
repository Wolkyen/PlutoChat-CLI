# PlutoChat CLI

Terminal client for **Wolkyen Pluto 1.8** (`pluto-1.8`), made by [Wolkyen](https://wolkyen.com).

Single native Rust binary (~2.3 MB, ~4.5 MB RAM) with zero runtime dependencies.

## Features

- **Streaming Pluto 1.8 chat:** Markdown formatting, hidden reasoning shown as a live `thinking... Xs` timer, and a real-time `tok/s` readout.
- **Controlled `bash` tool:** Pluto 1.8 can request shell commands, and every command waits for your explicit `y` / `n` approval before running (unlimited commands per turn, no timeout, `Esc` / `Ctrl+C` cancels cleanly).
- **Optional Fly web search:** Add a [Fly API](https://wolkyen.com/fly-api) key during setup or with `/fly` to give Pluto 1.8 live web search (up to 2 searches per turn, automatic `fly-1.8-lite` fallback on `502`).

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

1. **Wolkyen API key (required):** Get an API key at [wolkyen.com/wolkyen-api](https://wolkyen.com/wolkyen-api) and paste it at the `>` prompt. It is verified via `GET /v1/pluto/health` (no tokens spent) before being saved.
2. **Fly API key (optional):** Get a key at [wolkyen.com/fly-api](https://wolkyen.com/fly-api) for live web search, or press `Enter` to skip and add it later with `/fly` or `/fly <key>`.

Keys are stored locally at:
- **Linux / macOS:** `~/.config/plutochat/config.json` (`chmod 600`)
- **Windows:** `%APPDATA%\plutochat\config.json`

API docs: [Wolkyen API](https://wolkyen.com/docs/wolkyen-api) · [Fly API](https://wolkyen.com/docs/fly-api)

## Controls & Commands

| Key / Command | Action |
|---|---|
| `Enter` | Send message |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | Insert new line |
| `Up` / `Down` / `PageUp` / `PageDown` / Mouse wheel | Scroll conversation |
| `y` / `Enter` | Approve requested bash command |
| `n` / `Esc` | Deny requested bash command |
| `Esc` | Cancel active stream or running tool |
| `Ctrl+C` | Cancel active stream/tool, or quit |
| `Ctrl+L` or `/clear` | Clear conversation |
| `/key` or `pluto --reset-key` | Update Wolkyen API key |
| `/fly` or `/fly <key>` | Add or update optional Fly API key |
| `/fly clear` | Disable web search |
| `/quit` or `/exit` | Quit |

## License

Licensed under the [Apache License 2.0](LICENSE) — © 2026 [Wolkyen](https://wolkyen.com).
