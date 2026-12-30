<div align="center">
  <img src="favicon.svg" alt="Artha logo" width="72" height="72">

  # Artha

  **A fast, memory-safe systems programming language with Python-style syntax and an LLVM 23 native backend.**

  [![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
  [![Version](https://img.shields.io/badge/arthac-0.3.0-informational)](CHANGELOG.md)
  [![LLVM](https://img.shields.io/badge/LLVM-23.1.5-orange)](docs/CODEGEN.md)
  [![Platform](https://img.shields.io/badge/platform-x86--64%20Linux-lightgrey)](#install)
</div>

---

Artha is memory-safe without a garbage collector. Instead of borrow-checker lifetimes, it uses **mutable value semantics**: values behave like copies on assignment and are passed by reference only through explicit, non-escaping projections (`let`/`inout`/`sink` parameters and slices). Ownership, moves, and aliasing rules are enforced at compile time — see [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md).

Syntax uses Python-style indentation with static types up front:

```artha
import artha.core.option
import artha.fs

struct Player:
    str name
    int level = 1
    int experience = 0
    int health:i16 = 100

    fn gain_xp(inout self, int amount):
        self.experience += amount
        while(self.experience >= 100):
            self.experience -= 100
            self.level++
            output("Level up! Level {self.level}")

    fn display(self):
        output("Name: {self.name} | Level: {self.level} | HP: {self.health}")

fn Result[(), IoError] save_status(str path, str msg):
    try write(path, msg)
    return Result::[(), IoError].Ok(())

fn int main():
    str name = input("Enter player name: ")
    Player player = Player(name: name)

    int[] rewards = [25, 50, 75, 100]
    for reward in (rewards):
        player.gain_xp(reward)

    player.display()
    str summary = "{player.name}: lvl {player.level}"
    match(save_status("save.txt", summary)):
        case Result.Ok(_):
            output("Saved.")
        case Result.Err(e):
            output(io_error_message(e))
    return 0
```

## Language features

- **No braces, no semicolons** — a colon opens an indented block; `{}` appears only in map literals and string interpolation (`{{`/`}}` for literal braces).
- **Type-first declarations** — `int x = 1` (mutable), `const MAX = 100` (immutable), width overrides (`int health:i16 = 100`), inferred defaults (`int`=`i32`, `uint`=`u32`, `float`=`f64`).
- **Structs & enums** — inline methods, named-field construction (`Point(x: 1, y: 2)`), `#[repr(C)]`/`#[repr(artha)]`/`#[unsafe_send]`, tagged enums with exhaustive value-producing `match`.
- **Error propagation** — recoverable `Result[T, E]` / `Option[T]` with prefix `try expr` (deterministically drops live locals on early return).
- **Ownership & `Drop`** — inherent `impl` / `impl[T]` methods, `self` / `inout self` / `sink self` receivers, explicit `move` (`E0401`), deterministic reverse-order `Drop`.
- **Generics** — `[T]` inference with `::[T]` explicit fallback, deduplicated monomorphization, compile-time queries (`size_of::[T]()`, `align_of::[T]()`, `needs_drop::[T]()`, `is_copy::[T]()`, `is_send::[T]()`).
- **Arrays & slices** — fixed `T[N]` / `[v; N]`, growable `int[]` / `Vec[T]`, non-escaping `Slice[T]` / `MutSlice[T]` views, bounds-checked.
- **Control flow** — `if`/`elif`/`else`, `while`/`loop`, unified `for i in (start, end, step)` (with `continue` always advancing the step), short-circuiting `and`/`or`/`not` (and `&&`/`||`/`!`).
- **Standalone interpolated strings** — `str msg = "Level {self.level}"` with UTF-8 validation and single left-to-right evaluation.
- **Modules** — module-scoped symbol tables, `import artha.fs`, aliases (`import artha.toml as tmod`), selective imports (`import artha.math (sin, cos as cosine)`), private-by-default visibility (`pub`).
- **Low-level & FFI** — `unsafe`-gated raw pointers, `fn_addr(fn_name)`, `extern "C"`, `#[no_mangle]`, `#[link(name = "...")]`, `#[link(native = "...")]`.
- **Checked by default** — overflow/shift/div-by-zero traps in `dev` builds; wrapping (never UB) in release builds.

See [docs/SPEC.md](docs/SPEC.md) for the complete grammar and semantics.

## Standard library (`v0.3.0`)

Keep `artha.core` minimal and platform-independent; opt into what you need:

| Module | Highlights |
|---|---|
| `artha.fs` | Read/write files, metadata, timestamps, directories, copy/move/rename/delete, temp files, atomic replace, symlinks, permissions, deterministic FD `Drop` |
| `artha.io` | `BufReader` / `BufWriter`, stdin/stdout/stderr, line iteration, partial read/write handling |
| `artha.string` | UTF-8 validation & char boundaries, `StringBuilder`, split/join/trim/search/replace, numeric parsing |
| `artha.path` | Join, normalize, resolve, parent/filename/ext, canonicalization, confined paths |
| `artha.collections` | `Vec[T]`, `HashMapU64[V]`, `HashMapI64[V]`, `HashMapStr[V]`, `HashSetU64`, `HashSetStr`, `Deque[T]`, `Queue[T]`, `Stack[T]`, `BinaryHeapI64`, keyed SipHash-2-4 |
| `artha.json` | Strict RFC 8259 parser/DOM/serializer, nesting/size limits, duplicate-key rejection, line/col errors |
| `artha.toml` | Tables, arrays of tables, multiline strings, dates/times, duplicate-key rejection, diagnostics |
| `artha.regex` | Bounded-complexity regex compilation, matching, searching, capture groups, replacement |
| `artha.process` | Explicit argv spawning (no implicit shell), stdout/stderr capture, env/cwd, timeouts, exit codes |
| `artha.time` | Monotonic `Instant`, wall-clock `SystemTime`, `Duration`, `Deadline`, UTC dates, sleeping |
| `artha.net` / `artha.tls` | IPv4/IPv6 TCP & UDP sockets, DNS, timeouts, OpenSSL TLS |
| `artha.thread` | Threads, mutexes, rwlocks, condvars, atomics, `ChannelI64`, `Send` safety enforcement |
| `artha.crypto` | OpenSSL CSPRNG, SHA-256/512, HMAC, AEAD |
| `artha.compress` | zlib gzip/deflate streaming & bounded decompression |
| `artha.math` / `artha.parse` | Trig, log/exp, checked/saturating/wrapping arithmetic, stats, recoverable numeric parsing |

See [docs/STDLIB_REFERENCE.md](docs/STDLIB_REFERENCE.md) for APIs and usage, and [examples/](examples/) for 6 complete apps (`file_tool`, `config_proc`, `tcp_echo_server`, `proc_supervisor`, `zip_util`, `diag_reporter`).

## Performance snapshot (`v0.3.0`)

Measured on Linux `x86_64` (i7-10850H, `powersave` governor), Artha `--opt=o3` (LLVM `23.1.5`) vs `rustc 1.98.1 -C opt-level=3` (LLVM `22.1.8`) vs `clang 23.1.5 -O3`:

- **Transitive DCE + selective linking + SHA-256 CGU/native cache:** unused `import artha.compress` compiles in **36.2 ms** (down from ~1,680 ms, `8,096 B` binary, 0 native shims linked).
- **Cold clean (`--no-cache`) / warm cached compile:** `math_dot_1m` `52.9 / 32.7 ms` (Rust `95.4 ms`), `string_build_100k` `62.7 / 32.3 ms` (Rust `79.2 ms`), `hashmap_u64_100k` `63.8 / 36.6 ms` (Rust `212.4 ms`), `b1_nbody_primes` `74.8 / 40.7 ms` (Rust `112.1 ms`).
- **Runtime (median inner, checksums match):** `math_dot_1m` **1.368 ms** (`0.71×` Rust), `string_build_100k` **1.335 ms** (`0.44×` Rust), `hashmap_u64_100k` **6.021 ms** (`1.05×` Rust), `b1_nbody_primes` **32.5 ms** (`0.968×` Rust), `b6_datastructs` **4.2 ms** (`0.959×` Rust), `b9_voxel_bench` **2.7 ms** (`0.960×` Rust).

Full tables, methodology, and remaining bottlenecks: [docs/PERFORMANCE.md](docs/PERFORMANCE.md).

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
```

Prefers a verified prebuilt **x86-64 Linux** release and falls back to building from source. No Rust toolchain or LLVM dev headers are needed for prebuilt installs.

```sh
arthac --version
arthac --smoke-llvm
```

<details>
<summary><b>Runtime dependencies</b></summary>

Compiling an Artha program into a native executable invokes `clang` as the linker driver (preferring `mold`, then `ld.lld`, then `ld`) and links against the system C library. Optional dev libraries are only needed when importing `artha.compress` (`zlib`), `artha.crypto` (`libcrypto`), or `artha.tls` (`libssl` + `libcrypto`):

```sh
# Ubuntu / Debian
sudo apt install clang lld libc6-dev
# Optional for artha.compress / artha.crypto / artha.tls:
sudo apt install zlib1g-dev libssl-dev

# Fedora
sudo dnf install clang lld glibc-devel
# Optional:
sudo dnf install zlib-devel openssl-devel

# Arch Linux
sudo pacman -S clang lld glibc
# Optional:
sudo pacman -S zlib openssl
```

</details>

<details>
<summary><b>Building from source</b></summary>

```sh
./install.sh --from-source
# or
ARTHA_BUILD_FROM_SOURCE=1 curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
```

Source builds additionally require `rustc`/`cargo` and LLVM 23 development headers (`llvm-config` and `libLLVM-23.so` or static archives).

| Variable | Default | Purpose |
|---|---|---|
| `ARTHA_HOME` | `$HOME/.local/share/artha` | Install prefix |
| `ARTHA_BIN_DIR` | `$HOME/.local/bin` | Directory for the `arthac` symlink |
| `ARTHA_VERSION` | `latest` | Release tag to install |
| `ARTHA_BUILD_FROM_SOURCE` | `0` | Set to `1` to force building from source |
| `ARTHA_CACHE_DIR` | `$XDG_CACHE_HOME/artha` | Content-addressed native/CGU cache directory |
| `ARTHA_NO_CACHE` | `0` | Set to `1` to bypass compilation cache |

</details>

## Quick start

```sh
arthac tests/run/player.artha --run -o target/player
```

Common compiler flags:

```text
arthac <file.artha> [-o <out>] [--opt=dev|lean|o2|o3] [--target-cpu=<cpu>]
       [--sanitize=address|undefined|thread] [--cgu=<n>] [--no-cache]
       [--verify-ir] [--emit-air] [--emit-llvm] [--timings] [--timings-json]
       [--run] [--verbose-errors]
```

## Documentation

Start with [AGENTS.md](AGENTS.md) for mandatory contributor/agent rules.

| Document | Scope |
|---|---|
| [CHANGELOG.md](CHANGELOG.md) | Release notes and notable changes |
| [docs/SPEC.md](docs/SPEC.md) | Language specification, EBNF grammar, MVS semantics, UB rules |
| [docs/STDLIB_REFERENCE.md](docs/STDLIB_REFERENCE.md) | Standard library API reference and usage guide |
| [docs/STDLIB.md](docs/STDLIB.md) | Layered `core`/`alloc`/`sys`/`std` architecture |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 12-stage compiler pipeline and 6-crate workspace design |
| [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md) | Mutable value semantics, projections, explicit moves, aliasing, unsafe |
| [docs/TYPE_SYSTEM.md](docs/TYPE_SYSTEM.md) | Type representation, inference, `[T]`/`::[T]` generics, mono dedup, layout |
| [docs/IR.md](docs/IR.md) | `HIR` and `AIR` (SSA CFG), verifier, caching, worked lowerings |
| [docs/CODEGEN.md](docs/CODEGEN.md) | LLVM 23 C API backend, pass strategy, deferred Cranelift |
| [docs/PERFORMANCE.md](docs/PERFORMANCE.md) | Per-stage profiling, optimization results, cache metrics |
| [docs/BENCHMARKS.md](docs/BENCHMARKS.md) | Dual-track (Cargo + controlled `rustc`) benchmark methodology (B1–B9) |
| [docs/ABI.md](docs/ABI.md) | System V AMD64 ABI, MVS lowering, layouts, mangling, C FFI, ELF64 linking |
| [docs/TESTING.md](docs/TESTING.md) | Testing pyramid, MVS negative tests, LLVM/AIR verification, differential & fuzz tests |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Milestones and roadmap |
| [docs/DECISIONS.md](docs/DECISIONS.md) | Architectural Decision Records |

## Legacy v0.1

The previous Artha v0.1 bytecode VM is preserved intact on git branch `legacy-v0.1` and tag `v0.1-legacy` (`5355e21`). Untracked v0.1 demos are archived under `legacy/demos/`.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
