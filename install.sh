#!/bin/sh
set -eu

# Artha compiler (arthac) installer for x86-64 Linux.
#
# Default (prefers verified prebuilt release, falls back to building from source):
#   curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
#
# Explicit source build:
#   ./install.sh --from-source
#   ARTHA_BUILD_FROM_SOURCE=1 curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
#
# Optional environment variables:
#   ARTHA_HOME             Install prefix for binary + stdlib (default: $HOME/.local/share/artha)
#   ARTHA_BIN_DIR          Directory for the `arthac` symlink (default: $HOME/.local/bin)
#   ARTHA_VERSION          Release tag to install (default: latest release)
#   ARTHA_REPO             GitHub owner/repo (default: AchinthyaJ/Artha)
#   ARTHA_REPO_URL         Git repository URL for source fallback
#   ARTHA_REF              Git branch or tag for source fallback (default: main or ARTHA_VERSION)
#   ARTHA_BUILD_FROM_SOURCE Set to 1 to skip prebuilt release and build from source
#   ARTHA_ARCHIVE_PATH     Install from a local release tarball (for offline/CI testing)
#   ARTHA_CHECKSUM_PATH    Matching .sha256 file for ARTHA_ARCHIVE_PATH

ARTHA_REPO="${ARTHA_REPO:-AchinthyaJ/Artha}"
ARTHA_REPO_URL="${ARTHA_REPO_URL:-https://github.com/${ARTHA_REPO}.git}"
ARTHA_VERSION="${ARTHA_VERSION:-latest}"
ARTHA_REF="${ARTHA_REF:-}"
ARTHA_HOME="${ARTHA_HOME:-$HOME/.local/share/artha}"
ARTHA_BIN_DIR="${ARTHA_BIN_DIR:-$HOME/.local/bin}"
ARTHA_BUILD_FROM_SOURCE="${ARTHA_BUILD_FROM_SOURCE:-0}"
ARTHA_ARCHIVE_PATH="${ARTHA_ARCHIVE_PATH:-}"
ARTHA_CHECKSUM_PATH="${ARTHA_CHECKSUM_PATH:-}"
TARGET="x86_64-unknown-linux-gnu"

for arg in "$@"; do
    case "$arg" in
        --from-source) ARTHA_BUILD_FROM_SOURCE=1 ;;
        -h|--help)
            sed -n '3,22p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            printf '%s\n' "error: unknown option '$arg' (supported: --from-source, --help)" >&2
            exit 2
            ;;
    esac
done

info() {
    printf '%s\n' "==> $*"
}

warn() {
    printf '%s\n' "warning: $*" >&2
}

die() {
    printf '%s\n' "error: $*" >&2
    exit 1
}

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        die "missing required tool '$1'. $2"
    fi
}

TMP_DIR=""
cleanup() {
    if [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ]; then
        rm -rf "$TMP_DIR"
    fi
}
trap cleanup EXIT INT TERM

os="$(uname -s)"
arch="$(uname -m)"
if [ "$os" != "Linux" ]; then
    die "unsupported OS '$os'; arthac currently targets x86-64 Linux."
fi
case "$arch" in
    x86_64|amd64) ;;
    *) die "unsupported architecture '$arch'; arthac currently targets x86-64 Linux." ;;
esac

check_runtime_deps() {
    if ! command -v clang >/dev/null 2>&1; then
        warn "'clang' was not found. arthac requires clang + a linker + C dev headers to link executables."
        printf '  Ubuntu/Debian: sudo apt install clang lld libc6-dev\n' >&2
        printf '  Fedora:        sudo dnf install clang lld glibc-devel\n' >&2
        printf '  Arch Linux:    sudo pacman -S clang lld glibc\n' >&2
    fi
    if ! command -v mold >/dev/null 2>&1 && ! command -v ld.lld >/dev/null 2>&1 && ! command -v ld >/dev/null 2>&1; then
        warn "no system linker (mold, ld.lld, or ld) found on PATH."
    fi
}

verify_sha256() {
    file="$1"
    sha_file="$2"
    expected="$(awk '{print $1}' "$sha_file" | head -n 1)"
    if [ -z "$expected" ]; then
        die "checksum file '$sha_file' is empty or malformed."
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$file" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$file" | awk '{print $1}')"
    else
        die "missing 'sha256sum' (or 'shasum') to verify release integrity."
    fi
    if [ "$expected" != "$actual" ]; then
        die "SHA-256 checksum mismatch for '$file' (expected $expected, got $actual)."
    fi
}

install_from_archive() {
    archive="$1"
    sha_file="$2"

    need_cmd tar "Install tar to extract the release archive."
    info "Verifying SHA-256 checksum..."
    verify_sha256 "$archive" "$sha_file"

    if [ -z "$TMP_DIR" ]; then
        TMP_DIR="$(mktemp -d)"
    fi
    EXTRACT_DIR="$TMP_DIR/extract"
    mkdir -p "$EXTRACT_DIR"
    tar -xzf "$archive" -C "$EXTRACT_DIR"

    ROOT_DIR="$(find "$EXTRACT_DIR" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
    if [ -z "$ROOT_DIR" ] || [ ! -x "$ROOT_DIR/bin/arthac" ] || [ ! -d "$ROOT_DIR/stdlib" ]; then
        die "release archive layout is invalid (expected <pkg>/bin/arthac and <pkg>/stdlib)."
    fi

    info "Installing prebuilt arthac to $ARTHA_HOME and linking $ARTHA_BIN_DIR/arthac..."
    mkdir -p "$ARTHA_HOME/bin" "$ARTHA_BIN_DIR"
    install -m 755 "$ROOT_DIR/bin/arthac" "$ARTHA_HOME/bin/arthac"

    for item in stdlib docs; do
        if [ -d "$ROOT_DIR/$item" ]; then
            rm -rf "$ARTHA_HOME/${item}.new"
            cp -R "$ROOT_DIR/$item" "$ARTHA_HOME/${item}.new"
            rm -rf "$ARTHA_HOME/$item"
            mv "$ARTHA_HOME/${item}.new" "$ARTHA_HOME/$item"
        fi
    done
    for file in LICENSE README.md MANIFEST.txt; do
        if [ -f "$ROOT_DIR/$file" ]; then
            cp "$ROOT_DIR/$file" "$ARTHA_HOME/$file"
        fi
    done

    ln -sf "$ARTHA_HOME/bin/arthac" "$ARTHA_BIN_DIR/arthac"
}

try_prebuilt_download() {
    if ! command -v curl >/dev/null 2>&1; then
        warn "'curl' not found; cannot download prebuilt release."
        return 1
    fi

    if [ "$ARTHA_VERSION" = "latest" ]; then
        api_url="https://api.github.com/repos/${ARTHA_REPO}/releases/latest"
        resolved_tag="$(curl -fsSL "$api_url" 2>/dev/null \
            | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
            | head -n 1 || true)"
        if [ -z "$resolved_tag" ]; then
            warn "no published GitHub release found for ${ARTHA_REPO}."
            return 1
        fi
        tag="$resolved_tag"
    else
        tag="$ARTHA_VERSION"
    fi

    pkg_name="arthac-${tag}-${TARGET}"
    base_url="https://github.com/${ARTHA_REPO}/releases/download/${tag}"
    archive_url="${base_url}/${pkg_name}.tar.gz"
    sha_url="${archive_url}.sha256"

    if [ -z "$TMP_DIR" ]; then
        TMP_DIR="$(mktemp -d)"
    fi
    dl_archive="$TMP_DIR/${pkg_name}.tar.gz"
    dl_sha="${dl_archive}.sha256"

    info "Downloading prebuilt release ${tag} (${TARGET})..."
    if ! curl -fsSL "$archive_url" -o "$dl_archive" 2>/dev/null; then
        warn "failed to download ${archive_url}."
        return 1
    fi
    if ! curl -fsSL "$sha_url" -o "$dl_sha" 2>/dev/null; then
        warn "failed to download checksum ${sha_url}."
        return 1
    fi

    install_from_archive "$dl_archive" "$dl_sha"
    return 0
}

install_from_source() {
    need_cmd cargo "Install Rust via https://rustup.rs and re-run."
    need_cmd rustc "Install Rust via https://rustup.rs and re-run."
    need_cmd clang "Install Clang/LLVM 23 (e.g. 'pacman -S clang llvm' or your distro equivalent)."
    need_cmd llvm-config "Install LLVM 23 development headers and libLLVM-23.so."

    llvm_ver="$(llvm-config --version 2>/dev/null || true)"
    case "$llvm_ver" in
        23.*) ;;
        *) die "LLVM 23 is required to build arthac from source, found '${llvm_ver:-unknown}'." ;;
    esac

    if command -v mold >/dev/null 2>&1; then
        LINKER_MODE="mold"
    elif command -v ld.lld >/dev/null 2>&1; then
        LINKER_MODE="lld"
        warn "'mold' not found; falling back to 'ld.lld'."
    else
        LINKER_MODE="default"
        warn "neither 'mold' nor 'ld.lld' found; falling back to clang's default linker."
    fi

    SCRIPT_DIR=""
    if [ -n "${0:-}" ] && [ -f "$0" ]; then
        SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
    fi

    if [ -n "$SCRIPT_DIR" ] \
        && [ -f "$SCRIPT_DIR/Cargo.toml" ] \
        && [ -d "$SCRIPT_DIR/crates/artha-cli" ] \
        && [ -d "$SCRIPT_DIR/stdlib" ]; then
        SRC_DIR="$SCRIPT_DIR"
        info "Building from local checkout at $SRC_DIR..."
    elif [ -f "./Cargo.toml" ] \
        && [ -d "./crates/artha-cli" ] \
        && [ -d "./stdlib" ]; then
        SRC_DIR="$(pwd)"
        info "Building from local checkout at $SRC_DIR..."
    else
        need_cmd git "Install git to fetch $ARTHA_REPO_URL."
        if [ -z "$TMP_DIR" ]; then
            TMP_DIR="$(mktemp -d)"
        fi
        SRC_DIR="$TMP_DIR/artha"
        ref="${ARTHA_REF:-main}"
        if [ "$ARTHA_VERSION" != "latest" ] && [ -z "$ARTHA_REF" ]; then
            ref="$ARTHA_VERSION"
        fi
        info "Cloning $ARTHA_REPO_URL ($ref)..."
        git clone --depth 1 --branch "$ref" "$ARTHA_REPO_URL" "$SRC_DIR"
    fi

    info "Building arthac (release, offline)..."
    if [ "$LINKER_MODE" = "mold" ]; then
        (cd "$SRC_DIR" && cargo build --release --offline -p artha-cli)
    elif [ "$LINKER_MODE" = "lld" ]; then
        (cd "$SRC_DIR" && CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld" cargo build --release --offline -p artha-cli)
    else
        (cd "$SRC_DIR" && CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="" cargo build --release --offline -p artha-cli)
    fi

    BIN_SRC="$SRC_DIR/target/release/arthac"
    if [ ! -x "$BIN_SRC" ]; then
        die "expected built binary at '$BIN_SRC', but it was not found."
    fi

    info "Installing to $ARTHA_HOME and linking $ARTHA_BIN_DIR/arthac..."
    mkdir -p "$ARTHA_HOME/bin" "$ARTHA_BIN_DIR"
    install -m 755 "$BIN_SRC" "$ARTHA_HOME/bin/arthac"
    for item in stdlib docs; do
        if [ -d "$SRC_DIR/$item" ]; then
            rm -rf "$ARTHA_HOME/${item}.new"
            cp -R "$SRC_DIR/$item" "$ARTHA_HOME/${item}.new"
            rm -rf "$ARTHA_HOME/$item"
            mv "$ARTHA_HOME/${item}.new" "$ARTHA_HOME/$item"
        fi
    done
    for file in LICENSE README.md; do
        if [ -f "$SRC_DIR/$file" ]; then
            cp "$SRC_DIR/$file" "$ARTHA_HOME/$file"
        fi
    done
    ln -sf "$ARTHA_HOME/bin/arthac" "$ARTHA_BIN_DIR/arthac"
}

if [ -n "$ARTHA_ARCHIVE_PATH" ]; then
    sha="${ARTHA_CHECKSUM_PATH:-${ARTHA_ARCHIVE_PATH}.sha256}"
    if [ ! -f "$ARTHA_ARCHIVE_PATH" ]; then
        die "local archive '$ARTHA_ARCHIVE_PATH' not found."
    fi
    if [ ! -f "$sha" ]; then
        die "checksum file '$sha' not found."
    fi
    install_from_archive "$ARTHA_ARCHIVE_PATH" "$sha"
elif [ "$ARTHA_BUILD_FROM_SOURCE" = "1" ]; then
    install_from_source
else
    if ! try_prebuilt_download; then
        info "Falling back to building arthac from source..."
        install_from_source
    fi
fi

check_runtime_deps

info "Verifying installation..."
"$ARTHA_BIN_DIR/arthac" --version
"$ARTHA_BIN_DIR/arthac" --smoke-llvm

info "Installed arthac to $ARTHA_BIN_DIR/arthac (stdlib: $ARTHA_HOME/stdlib)"
case ":${PATH:-}:" in
    *":$ARTHA_BIN_DIR:"*) ;;
    *)
        warn "$ARTHA_BIN_DIR is not on your PATH."
        printf 'Add it to your shell profile:\n  export PATH="%s:$PATH"\n' "$ARTHA_BIN_DIR" >&2
        ;;
esac
