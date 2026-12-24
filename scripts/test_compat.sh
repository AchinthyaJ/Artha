#!/bin/sh
set -eu

# Clean-environment compatibility test for a packaged Artha release tarball.
# Runs inside clean Ubuntu, Debian, Fedora, and Arch containers in CI (or locally).
#
# Usage:
#   ./scripts/test_compat.sh <archive.tar.gz> [player.artha]

ARCHIVE="${1:-}"
PLAYER_SRC="${2:-tests/run/player.artha}"

if [ -z "$ARCHIVE" ] || [ ! -f "$ARCHIVE" ]; then
    printf '%s\n' "usage: $0 <archive.tar.gz> [player.artha]" >&2
    exit 2
fi
if [ ! -f "${ARCHIVE}.sha256" ]; then
    printf '%s\n' "error: missing checksum file ${ARCHIVE}.sha256" >&2
    exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT INT TERM

printf '=== Environment ===\n'
cat /etc/os-release || true
uname -a
ldd --version 2>&1 | head -n 1 || true
clang --version 2>&1 | head -n 1 || true

printf '\n=== Install via install.sh (prebuilt local archive) ===\n'
ARTHA_HOME="$WORK/share/artha" \
ARTHA_BIN_DIR="$WORK/bin" \
ARTHA_ARCHIVE_PATH="$ARCHIVE" \
ARTHA_CHECKSUM_PATH="${ARCHIVE}.sha256" \
./install.sh

export PATH="$WORK/bin:$PATH"

printf '\n=== Dynamic deps ===\n'
RESOLVED="$(readlink -f "$WORK/bin/arthac")"
ldd "$RESOLVED" || true
if ldd "$RESOLVED" 2>&1 | grep -qiE 'libLLVM|not found'; then
    printf '%s\n' "error: binary has unexpected libLLVM or missing shared library dependency!" >&2
    exit 1
fi

printf '\n=== Smoke checks ===\n'
arthac --version
arthac --smoke-llvm

printf '\n=== Compile & run stdlib + core program from /tmp ===\n'
cat > "$WORK/compat.artha" <<'EOF'
import artha.core.option
import artha.alloc.box
import artha.alloc.vec

type Score = i32
const Score BASE = 10

fn int main():
    Option[Score] o = Option::[Score].Some(BASE + 2 * 3)
    Box[Score] b = Box::[Score].new(26)
    Vec[i32] v = Vec::[i32].new()
    v.push(b.get())
    int ans = 0
    match(o):
        case Option.Some(x):
            ans = x
        case Option.None:
            return 1
    output(ans, v.len, 'A', str(10000000000000000.0))
    return 0
EOF

(cd /tmp && arthac "$WORK/compat.artha" -o "$WORK/compat_dev" --opt=dev --verify-ir --run) > "$WORK/out_dev.txt"
(cd /tmp && arthac "$WORK/compat.artha" -o "$WORK/compat_o3" --opt=o3 --verify-ir --run) > "$WORK/out_o3.txt"
EXPECTED="16 1 A 1e+16"
if [ "$(cat "$WORK/out_dev.txt")" != "$EXPECTED" ] || [ "$(cat "$WORK/out_o3.txt")" != "$EXPECTED" ]; then
    printf 'error: unexpected output\n  expected: %s\n  dev: %s\n  o3: %s\n' \
        "$EXPECTED" "$(cat "$WORK/out_dev.txt")" "$(cat "$WORK/out_o3.txt")" >&2
    exit 1
fi

if [ -f "$PLAYER_SRC" ]; then
    printf '\n=== Compile & run player.artha (dev + o3) ===\n'
    printf 'Alex\n' | arthac "$PLAYER_SRC" -o "$WORK/player_dev" --opt=dev --verify-ir --run > "$WORK/player_dev.txt"
    printf 'Alex\n' | arthac "$PLAYER_SRC" -o "$WORK/player_o3" --opt=o3 --verify-ir --run > "$WORK/player_o3.txt"
    diff -u "$WORK/player_dev.txt" "$WORK/player_o3.txt"
    grep -q "Name: Alex" "$WORK/player_o3.txt"
    grep -q "Level: 3" "$WORK/player_o3.txt"
    grep -q "XP: 50/100" "$WORK/player_o3.txt"
fi

printf '\n=== PASS: all compatibility checks succeeded ===\n'
