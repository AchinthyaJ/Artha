# Installing Artha (`arthac`)

Artha distributes portable prebuilt **x86-64 Linux** release archives built in an **Ubuntu 22.04** container (`glibc >= 2.35`) with **LLVM 23.1.5**, `libstdc++`, and `libgcc` statically linked. No Rust toolchain or LLVM development packages are required for prebuilt installs.

## Quick Install (Prebuilt First, Source Fallback)

```sh
curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
```

`install.sh`:
1. Downloads the latest `arthac-<version>-x86_64-unknown-linux-gnu.tar.gz` and its `.sha256` checksum from GitHub Releases.
2. Verifies the SHA-256 checksum (aborts on mismatch).
3. Installs `bin/arthac`, `stdlib/`, `docs/`, `LICENSE`, `README.md`, and `MANIFEST.txt` under `~/.local/share/artha`.
4. Symlinks `~/.local/bin/arthac` onto your `PATH` (so `stdlib/` is auto-discovered from any working directory).
5. Verifies `arthac --version` and `arthac --smoke-llvm`.
6. Falls back to building from source if no compatible prebuilt release is available.

### Explicit Source Install

```sh
./install.sh --from-source
# or:
ARTHA_BUILD_FROM_SOURCE=1 curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
```

Source builds additionally require `rustc`/`cargo` and LLVM 23 development headers (`llvm-config` and `libLLVM-23.so` or static archives).

### Environment Overrides

| Variable | Default | Purpose |
|---|---|---|
| `ARTHA_HOME` | `$HOME/.local/share/artha` | Install prefix holding `bin/arthac`, `stdlib/`, docs, and `LICENSE` |
| `ARTHA_BIN_DIR` | `$HOME/.local/bin` | Directory for the `arthac` symlink |
| `ARTHA_VERSION` | `latest` | Release tag to install (e.g. `v0.2.0`) |
| `ARTHA_BUILD_FROM_SOURCE` | `0` | Set to `1` to force building from source |
| `ARTHA_REF` | `main` (or `ARTHA_VERSION`) | Git branch/tag for source fallback |
| `ARTHA_ARCHIVE_PATH` | unset | Install from a local `.tar.gz` archive (offline/CI testing) |
| `ARTHA_CHECKSUM_PATH` | `<archive>.sha256` | Checksum file for `ARTHA_ARCHIVE_PATH` |

## Remaining Runtime Dependencies (Prebuilt Release)

Although LLVM 23.1.5 and the C++ runtime are statically linked into `arthac`, compiling an Artha program into a final native ELF64 executable invokes **`clang`** as the linker driver (preferring `mold`, then `ld.lld`, then `ld`) and links against the system C library.

Install these minimal packages:

- **Ubuntu / Debian:**
  ```sh
  sudo apt install clang lld libc6-dev
  ```
- **Fedora:**
  ```sh
  sudo dnf install clang lld glibc-devel
  ```
- **Arch Linux:**
  ```sh
  sudo pacman -S clang lld glibc
  ```

*(Installing `mold` is optional and speeds up linking.)*

## Release Archive Contents

Each `arthac-<version>-x86_64-unknown-linux-gnu.tar.gz` archive includes:

- `bin/arthac` — stripped x86-64 Linux compiler binary (static LLVM 23.1.5, `glibc <= 2.35` baseline)
- `stdlib/` — complete Artha standard library (`artha/core`, `artha/alloc`, `artha/std`, `bytes`, `fs`, `net`)
- `docs/` — language, ABI, IR, memory model, and benchmark documentation
- `LICENSE` — Apache-2.0 license
- `README.md` — project overview and quickstart
- `MANIFEST.txt` — version, git commit, timestamp, max required `GLIBC_*` symbol, and `ldd` snapshot
- Companion `.sha256` checksum file

## Building & Testing Releases (Maintainers)

- **CI workflow:** [.github/workflows/release.yml](../.github/workflows/release.yml) uses prebuilt `apt.llvm.org` jammy static LLVM 23 inside `ubuntu:22.04`, builds `arthac` with `ARTHA_LLVM_STATIC=1 ARTHA_LLVM_STATIC_SYSTEM_LIBS=1 ARTHA_STATIC_LIBSTDCPP=1`, verifies `ldd` contains no `libLLVM`/`libstdc++`/`libxml2`/`libicu`/`libedit`/`libzstd`/`libtinfo`/`libncurses`/`libz.so`/`libffi`/`libz3` and `GLIBC_* <= 2.35`, packages via [scripts/package_release.sh](../scripts/package_release.sh), runs clean-container compatibility tests via [scripts/test_compat.sh](../scripts/test_compat.sh) on **Ubuntu 22.04, Ubuntu 24.04, Debian Bookworm, Fedora (latest), and Arch Linux**, and publishes on `v*` tags after all checks pass.
- **Local packaging check:**
  ```sh
  ./scripts/package_release.sh v0.2.0 target/release/arthac dist
  ```
- **Clean-container test (requires Docker):**
  ```sh
  docker run --rm -v "$PWD":/src -w /src ubuntu:22.04 \
    sh -c "apt-get update && apt-get install -y ca-certificates curl tar clang lld binutils libc6-dev diffutils coreutils && ./scripts/test_compat.sh dist/arthac-v0.2.0-x86_64-unknown-linux-gnu.tar.gz"
  ```
