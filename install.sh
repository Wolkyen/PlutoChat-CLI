#!/usr/bin/env bash
set -euo pipefail

# PlutoChat CLI installer for Linux (Debian/Ubuntu, Arch, etc.) and macOS
# Builds from source and installs `plutochat`, `pluto`, and `plutocli` commands.

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL_DIR="${PLUTOCHAT_INSTALL_DIR:-$HOME/.local/bin}"

info()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
ok()    { printf '\033[1;32m==>\033[0m %s\n' "$*"; }
warn()  { printf '\033[1;33m==>\033[0m %s\n' "$*"; }
error() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

# Add default cargo bin to PATH if present
if [ -d "$HOME/.cargo/bin" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

detect_os() {
    case "$(uname -s)" in
        Darwin) echo "macos" ;;
        Linux)
            if [ -f /etc/os-release ]; then
                # shellcheck disable=SC1091
                . /etc/os-release
                case "${ID:-} ${ID_LIKE:-}" in
                    *arch*|*manjaro*|*endeavouros*|*cachyos*) echo "arch" ;;
                    *debian*|*ubuntu*|*deepin*|*mint*|*pop*) echo "debian" ;;
                    *) echo "linux" ;;
                esac
            else
                echo "linux"
            fi
            ;;
        *) echo "unknown" ;;
    esac
}

ensure_build_tools() {
    local os="$1"
    if ! command -v cc >/dev/null 2>&1 && ! command -v gcc >/dev/null 2>&1 && ! command -v clang >/dev/null 2>&1; then
        info "C linker not found; installing minimal build tools for $os..."
        case "$os" in
            debian)
                sudo apt-get update -qq
                sudo apt-get install -y build-essential curl
                ;;
            arch)
                sudo pacman -Sy --noconfirm --needed base-devel curl
                ;;
            macos)
                xcode-select --install || true
                warn "Finish installing Xcode Command Line Tools, then re-run ./install.sh"
                exit 1
                ;;
            *)
                error "Please install a C compiler/linker (gcc or clang) and re-run ./install.sh"
                ;;
        esac
    fi
}

ensure_rust() {
    local os="$1"
    if command -v cargo >/dev/null 2>&1 && command -v rustc >/dev/null 2>&1; then
        return 0
    fi

    info "Rust toolchain not found; installing..."
    case "$os" in
        arch)
            if command -v pacman >/dev/null 2>&1; then
                sudo pacman -Sy --noconfirm --needed rust || true
            fi
            ;;
    esac

    if ! command -v cargo >/dev/null 2>&1; then
        if ! command -v curl >/dev/null 2>&1; then
            case "$os" in
                debian) sudo apt-get update -qq && sudo apt-get install -y curl ;;
                arch)   sudo pacman -Sy --noconfirm --needed curl ;;
                *)      error "curl is required to install Rust via rustup." ;;
            esac
        fi
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
        export PATH="$HOME/.cargo/bin:$PATH"
    fi

    command -v cargo >/dev/null 2>&1 || error "Failed to locate cargo after installation."
}

ensure_path_in_shell() {
    case ":$PATH:" in
        *":$INSTALL_DIR:"*) return 0 ;;
    esac

    local export_line="export PATH=\"$INSTALL_DIR:\$PATH\""
    local shell_name
    shell_name="$(basename "${SHELL:-sh}")"

    case "$shell_name" in
        zsh)
            local rc="$HOME/.zshrc"
            grep -qsF "$INSTALL_DIR" "$rc" 2>/dev/null || printf '\n# PlutoChat CLI\n%s\n' "$export_line" >> "$rc"
            warn "Added $INSTALL_DIR to $rc — run: source $rc"
            ;;
        fish)
            local fish_cfg="$HOME/.config/fish/config.fish"
            mkdir -p "$(dirname "$fish_cfg")"
            grep -qsF "$INSTALL_DIR" "$fish_cfg" 2>/dev/null || printf '\n# PlutoChat CLI\nfish_add_path %s\n' "$INSTALL_DIR" >> "$fish_cfg"
            warn "Added $INSTALL_DIR to $fish_cfg — restart your shell."
            ;;
        *)
            local rc="$HOME/.bashrc"
            grep -qsF "$INSTALL_DIR" "$rc" 2>/dev/null || printf '\n# PlutoChat CLI\n%s\n' "$export_line" >> "$rc"
            warn "Added $INSTALL_DIR to $rc — run: source $rc"
            ;;
    esac
}

OS="$(detect_os)"
info "Detected platform: $OS"

ensure_build_tools "$OS"
ensure_rust "$OS"

info "Building PlutoChat CLI (release)..."
(cd "$REPO_DIR" && cargo build --release)

mkdir -p "$INSTALL_DIR"
cp "$REPO_DIR/target/release/plutochat" "$INSTALL_DIR/plutochat"
chmod +x "$INSTALL_DIR/plutochat"

ln -sf "$INSTALL_DIR/plutochat" "$INSTALL_DIR/pluto"
ln -sf "$INSTALL_DIR/plutochat" "$INSTALL_DIR/plutocli"

ensure_path_in_shell

ok "Installed commands to $INSTALL_DIR:"
echo "  - pluto"
echo "  - plutochat"
echo "  - plutocli"
echo ""
echo "Run 'pluto' to get started."
