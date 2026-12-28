<div align="center">
  <img src="favicon.svg" alt="Artha logo" width="72" height="72">

  # Artha

  **A systems programming language for operating systems, desktop software, game engines, AI infrastructure, and low-level systems.**

  [![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
  [![Version](https://img.shields.io/badge/arthac-0.2.0-informational)](docs/DECISIONS.md)
  [![LLVM](https://img.shields.io/badge/LLVM-23.1.5-orange)](docs/CODEGEN.md)
  [![Platform](https://img.shields.io/badge/platform-x86--64%20Linux-lightgrey)](#install)
</div>

---

Artha is memory-safe without a garbage collector. Instead of borrow-checker lifetimes, it uses **mutable value semantics**: values act like they're copied on assignment and passed by reference only through explicit, non-escaping projections (`inout`/`sink` parameters, slices). Ownership, moves, and aliasing rules are enforced at compile time — see [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md).

Syntax is Python-style indentation with static types up front:

```artha
import artha.core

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
        output("----- Player Stats -----")
        output("Name: {self.name}")
        output("Level: {self.level}")
        output("Health: {self.health}")
        output("XP: {self.experience}/100")

fn main():
    str name = input("Enter player name: ")
    Player player = Player(name: name)

    int[] rewards = [25, 50, 75, 100]
    for reward in (rewards):
        player.gain_xp(reward)

    player.display()
```

## Language features

- **No braces, no semicolons** — a colon opens a block, indentation closes it.
- **Type-first declarations** — `int x = 1` (mutable) / `const x = 1` (immutable), with inferred-width literal defaults (`i32`, `f64`) and explicit width overrides (`int health:i16`).
- **Structs & enums** — named-field construction (`Point(x: 1, y: 2)`), `#[repr(C)]`/`#[repr(artha)]` layout control, payload enums with exhaustive `match`.
- **Inherent `impl` blocks** — `self` / `inout self` / `sink self` receivers, associated functions (`Type.new`), deterministic reverse-order `Drop`.
- **Generics** — `[T]` inference with `::[T]` explicit fallback, deduplicated monomorphization, `size_of::[T]()` / `align_of::[T]()`.
- **Arrays & slices** — fixed `T[N]` / `[v; N]`, growable `int[]`/`T[]`, non-escaping `Slice[T]` / `MutSlice[T]` views, all bounds-checked.
- **Control flow** — `if`/`elif`/`else`, `while`/`loop`/`for..in` with step and `continue`, short-circuiting `and`/`or`/`not` (and `&&`/`||`/`!`).
- **`unsafe`-gated low-level access** — raw pointers (`*p`, `addr_of`, `p.add`/`p.offset`), `extern "C"` FFI, `#[no_mangle]`.
- **Checked by default** — integer overflow/shift traps and div-by-zero traps in debug builds, with explicit opt-in to wrapping behavior in release.
- **Interpolated strings** — `"Level {self.level}"`, with `\xNN` escapes and nested literals.
- **Modules** — multi-file `import`, selective imports and aliases, private-by-default visibility (`pub`).

See [docs/SPEC.md](docs/SPEC.md) for the full grammar and semantics, and [the supported subset](docs/SPEC.md#hosted-adr-017-subset-implemented-adr-018) for what's implemented today.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/AchinthyaJ/Artha/main/install.sh | sh
```

This prefers a verified prebuilt **x86-64 Linux** release and falls back to building from source. No Rust toolchain or LLVM dev headers are needed for prebuilt installs.

Verify the install:

```sh
arthac --version
arthac --smoke-llvm
```

<details>
<summary><b>Runtime dependencies</b></summary>

Compiling an Artha program into a native executable invokes `clang` as the linker driver (preferring `mold`, then `ld.lld`, then `ld`) and links against the system C library:

```sh
# Ubuntu / Debian
sudo apt install clang lld libc6-dev

# Fedora
sudo dnf install clang lld glibc-devel

# Arch Linux
sudo pacman -S clang lld glibc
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
| `ARTHA_REF` | `main` (or `ARTHA_VERSION`) | Git branch/tag for source fallback |
| `ARTHA_ARCHIVE_PATH` | unset | Install from a local `.tar.gz` archive |

</details>

## Quick start

```sh
arthac tests/run/player.artha --run -o target/player
```

Or, building the compiler yourself first:

```sh
cargo run --offline -p artha-cli -- tests/run/player.artha --run --verify-ir -o target/player
```

## Documentation

Start with [AGENTS.md](AGENTS.md) for mandatory contributor/agent rules. Each document below carries its own `IMPLEMENTED`/`ACCEPTED`/`PROPOSED`/`UNRESOLVED`/`DEFERRED` status tags.

| Document | Scope |
|---|---|
| [docs/SPEC.md](docs/SPEC.md) | Language specification, EBNF grammar, MVS semantics, evaluation order, UB rules |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 12-stage compiler pipeline and 6-crate workspace design |
| [docs/MEMORY_MODEL.md](docs/MEMORY_MODEL.md) | Mutable value semantics, projections, explicit moves, aliasing, unsafe |
| [docs/TYPE_SYSTEM.md](docs/TYPE_SYSTEM.md) | Type representation, inference, `[T]`/`::[T]` generics, mono dedup, layout |
| [docs/IR.md](docs/IR.md) | `HIR` and `AIR` (SSA CFG), verifier, caching, worked lowerings |
| [docs/CODEGEN.md](docs/CODEGEN.md) | LLVM 23 C API backend (verified), pass strategy, deferred Cranelift |
| [docs/PERFORMANCE.md](docs/PERFORMANCE.md) | Per-stage profiling, provisional budgets, incremental caching |
| [docs/BENCHMARKS.md](docs/BENCHMARKS.md) | Dual-track (Cargo + controlled `rustc`) benchmark methodology (B1–B9) |
| [docs/ABI.md](docs/ABI.md) | System V AMD64 ABI, MVS lowering, layouts, mangling, C FFI, ELF64 linking |
| [docs/STDLIB.md](docs/STDLIB.md) | Layered `core`/`alloc`/`sys`/`std` library architecture |
| [docs/TESTING.md](docs/TESTING.md) | Testing pyramid, MVS negative tests, LLVM/AIR verification, differential & fuzz tests |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Milestones from Dec 23, 2026 through post-Jan 20, 2027 |
| [docs/DECISIONS.md](docs/DECISIONS.md) | Architectural Decision Records (ADR-001 to ADR-018) |

## Legacy v0.1

The previous Artha v0.1 bytecode VM (`artha-core`, `artha-cli`, `artha-stdlib`, docs, and earlier `src/`) is preserved intact on git branch `legacy-v0.1` and tag `v0.1-legacy` (`5355e21`). Untracked v0.1 demos are archived under `legacy/demos/`.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
