#!/bin/sh
set -eu

# Package a portable Artha release archive + SHA-256 checksum.
#
# Usage:
#   ./scripts/package_release.sh <version> [binary_path] [out_dir]
#
# Example:
#   ./scripts/package_release.sh v0.2.0 target/release/arthac dist

VERSION="${1:-}"
if [ -z "$VERSION" ]; then
    printf '%s\n' "usage: $0 <version> [binary_path] [out_dir]" >&2
    exit 2
fi

BIN_PATH="${2:-target/release/arthac}"
OUT_DIR="${3:-dist}"
TARGET="x86_64-unknown-linux-gnu"
PKG_NAME="arthac-${VERSION}-${TARGET}"
ARCHIVE="${OUT_DIR}/${PKG_NAME}.tar.gz"
SHA_FILE="${ARCHIVE}.sha256"

if [ ! -x "$BIN_PATH" ]; then
    printf '%s\n' "error: binary '$BIN_PATH' does not exist or is not executable" >&2
    exit 1
fi
if [ ! -d "stdlib" ]; then
    printf '%s\n' "error: stdlib/ directory not found (run from repository root)" >&2
    exit 1
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT INT TERM
PKG_DIR="$STAGE/$PKG_NAME"
mkdir -p "$PKG_DIR/bin" "$OUT_DIR"

install -m 755 "$BIN_PATH" "$PKG_DIR/bin/arthac"
cp -R stdlib "$PKG_DIR/stdlib"
cp LICENSE README.md "$PKG_DIR/"
cp -R docs "$PKG_DIR/docs"

# Record reproducible release metadata & dynamic linkage inspection.
GIT_SHA="$(git rev-parse --short HEAD 2>/dev/null || printf 'unknown')"
LLVM_VER="$("$BIN_PATH" --version 2>/dev/null || printf 'unknown')"
GLIBC_MAX="unknown"
if command -v objdump >/dev/null 2>&1; then
    GLIBC_MAX="$(objdump -T "$BIN_PATH" 2>/dev/null \
        | grep -oE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' \
        | sort -Vu \
        | tail -n 1 || printf 'none')"
fi

{
    printf 'name=arthac\n'
    printf 'version=%s\n' "$VERSION"
    printf 'target=%s\n' "$TARGET"
    printf 'git_commit=%s\n' "$GIT_SHA"
    printf 'binary_version=%s\n' "$LLVM_VER"
    printf 'max_glibc_symbol=%s\n' "$GLIBC_MAX"
    printf 'runtime_deps=clang, linker (mold/ld.lld/ld), system libc + headers\n'
    printf 'built_at_utc=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    if command -v ldd >/dev/null 2>&1; then
        printf '\n[ldd]\n'
        ldd "$BIN_PATH" 2>&1 || true
    fi
} > "$PKG_DIR/MANIFEST.txt"

# Normalize mtimes and ownership inside the tarball when GNU tar is available.
if tar --version 2>/dev/null | grep -qi 'GNU tar'; then
    tar --owner=0 --group=0 --numeric-owner -C "$STAGE" -czf "$ARCHIVE" "$PKG_NAME"
else
    tar -C "$STAGE" -czf "$ARCHIVE" "$PKG_NAME"
fi

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$OUT_DIR" && sha256sum "$(basename "$ARCHIVE")" > "$(basename "$SHA_FILE")")
elif command -v shasum >/dev/null 2>&1; then
    (cd "$OUT_DIR" && shasum -a 256 "$(basename "$ARCHIVE")" > "$(basename "$SHA_FILE")")
else
    printf '%s\n' "error: neither sha256sum nor shasum found" >&2
    exit 1
fi

SIZE_BYTES="$(wc -c < "$ARCHIVE" | tr -d ' ')"
SIZE_HUMAN="$(du -h "$ARCHIVE" | cut -f1)"
printf 'Packaged: %s (%s, %s bytes)\n' "$ARCHIVE" "$SIZE_HUMAN" "$SIZE_BYTES"
printf 'Checksum: %s\n' "$(cat "$SHA_FILE")"
printf 'Max GLIBC symbol: %s\n' "$GLIBC_MAX"
