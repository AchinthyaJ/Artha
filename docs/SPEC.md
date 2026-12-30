# Artha Language Specification (`SPEC.md`)

> **Status summary (`v0.3.0`):** **`ADR-017`** (Artha v0.2/v0.3 type-first beginner-friendly syntax, superseding `ADR-016` and `ADR-007`) and **`ADR-006`** (MVS Option B) are **`ACCEPTED`** and **`IMPLEMENTED`** on `main`.
> - **`IMPLEMENTED` on `main` (`v0.3.0`):** type-first `int x = 10` / `int x:i8 = 10` overrides, `fn add(int a, int b):` (inferred return) / `fn int add(...)`, `output()` / `input()`, `if(cond):` / `elif(cond):` / `else:` / `while(cond):` / `loop:` / unified `for i in (n, i += 2):`, fixed `T[N]` / growable `int[]` / `T[]`, non-escaping `Slice[T]` / `MutSlice[T]`, structs with inline methods and `#[repr(C)]` / `#[repr(artha)]` / `#[unsafe_send]`, tagged enums with exhaustive value-producing `match(x): case ...: default:`, prefix `try expr` error propagation on `Result`/`Option`, inherent `impl` / `impl[T]` methods, deterministic reverse-order `Drop` + explicit `move` (`E0401`), demand-driven deduplicated generics (`[T]` / `::[T]`), `size_of::[T]()` / `align_of::[T]()` / `needs_drop::[T]()` / `is_copy::[T]()` / `is_send::[T]()`, `unsafe` raw pointers and `fn_addr(fn_name)`, `extern "C"` with `#[link(name = "...")]` / `#[link(native = "...")]` and `#[no_mangle]`, standalone interpolated `str` (`"hello {name}"`, escape `{{`/`}}`), multi-file `import` with aliases (`as`) and selective imports (`import mod (a, b as c)`), `type` aliases, top-level `const` folding, comprehensive `stdlib/` (15+ modules), transitive HIR dead-code elimination, selective native/system linking, content-addressed SHA-256 shim/CGU caching (`--no-cache`), parallel multi-CGU LLVM 23 codegen, sanitizers (`--sanitize=address|undefined|thread`), and bidirectional SysV AMD64 C interop.
> - **Still `DEFERRED`:** `interface`/`implements` dynamic/static dispatch, `comptime` interpreter, `async`/`await`, closures/lambdas, and `simd[T; N]`.

### Hosted v0.3.0 language highlights (`IMPLEMENTED`)

- `input()` and `input(prompt)` return owned UTF-8 `str`. The prompt is flushed without adding a newline; input consumes one line, strips LF or CRLF, and returns remaining bytes at EOF (empty string on immediate EOF; invalid UTF-8 aborts).
- Interpolated strings (`"XP: {self.experience}/100"`) work both as direct `output(...)` arguments and as standalone owned `str` values (`str msg = "hi {name}"`). Literal braces are escaped as `{{` and `}}`. Embedded expressions evaluate once, left to right.
- Prefix `try expr` propagates `Result[T, E]::Err` and `Option[T]::None`, dropping live locals in reverse scope order on early return.
- `match(expr):` supports exhaustive matching over enums (including payload extraction), booleans, and integers, and works as a value-producing expression (`case ...:` / `default:`). Wildcard arms drop unbound `Drop` payloads safely; rvalue scrutinees are drop-flagged and cleaned up automatically.
- `import` supports module paths (`import artha.fs`), module aliases (`import artha.toml as tmod`), and selective imports (`import artha.math (sin, cos as cosine)`), with private-by-default visibility (`pub`) and ambiguity checks.
- Native linking attributes `#[link(name = "z")]` and `#[link(native = "artha_compress")]` attach to the declaring file; transitive dead-code elimination skips compiling and linking any native shim or system library whose `extern "C"` symbols are unreachable.
- Thread-safety intrinsics: `#[unsafe_send]` opts a struct into `Send` after manual audit, and `is_send::[T]()` queries sendability statically (alongside `needs_drop::[T]()`, `is_copy::[T]()`, `size_of::[T]()`, and `align_of::[T]()`). Non-atomic reference-counted `str` is rejected across thread boundaries.
- Run [the player example](../tests/run/player.artha) with `arthac tests/run/player.artha --run --verify-ir -o target/player` (or `cargo run -p artha-cli -- tests/run/player.artha --run --verify-ir -o target/player`).

---

## 0. Artha v0.3 Grammar Summary (`IMPLEMENTED`, ADR-017 / v0.3.0)

```ebnf
program     = { item } EOF ;
item        = { attr } [ "pub" ] ( fn_decl | struct_decl | enum_decl | iface_decl
                                 | impl_decl | extern_block | import_decl | const_decl | type_alias ) ;
attr        = "#" "[" ( "no_mangle" | "unsafe_send"
                      | "repr" "(" ( "C" | "artha" ) ")"
                      | "link" "(" ( "name" | "native" ) "=" str_lit ")" ) "]" ;
import_decl = "import" ident { "." ident }
              [ "as" ident | "(" import_item { "," import_item } ")" ] NEWLINE ;
import_item = ident [ "as" ident ] ;
type_alias  = "type" ident "=" type NEWLINE ;
fn_decl     = "fn" [ type ] ident [ type_params ] "(" [ param_list ] ")" ( ":" block | NEWLINE ) ;
param       = [ "let" | "inout" | "sink" ] ( "self" [ ":" type ] | type ident ) ;
struct_decl = "struct" ident [ type_params ] [ "implements" type_list ] ":" NEWLINE INDENT
              { [ "pub" ] ( type ident [ ":" width_override ] [ "=" expr ] NEWLINE | fn_decl ) } DEDENT ;
enum_decl   = "enum" ident [ type_params ] ":" NEWLINE INDENT
              { ident [ "(" [ enum_field_list ] ")" ] NEWLINE } DEDENT ;
var_decl    = [ "const" ] type ident [ ":" width_override ] [ "=" expr ] NEWLINE ;
stmt        = var_decl | assign_stmt | inc_dec_stmt | return_stmt | "break" | "continue"
            | if_stmt | while_stmt | loop_stmt | for_stmt | match_stmt | unsafe_stmt | expr NEWLINE ;
if_stmt     = "if" "(" expr ")" ":" block { "elif" "(" expr ")" ":" block } [ "else" ":" block ] ;
while_stmt  = "while" "(" expr ")" ":" block ;
loop_stmt   = "loop" ":" block ;
for_stmt    = "for" ident "in" "(" for_spec ")" ":" block ;
for_spec    = expr                                 (* single count 0..n OR collection *)
            | expr "," for_step                    (* 0..n with positive step *)
            | expr "," expr "," for_step ;         (* [start, end) with signed step *)
for_step    = ident ( "++" | "--" | ( "+=" | "-=" ) expr ) ;
match_stmt  = "match" "(" expr ")" ":" NEWLINE INDENT
              { ( "case" pattern | "default" ) ":" block } DEDENT ;
try_expr    = "try" expr ;                         (* prefix propagation on Result / Option *)
type        = ( prim_or_alias | ident ) [ "[" type_list "]" ] { "[" [ int_lit ] "]" }
            | "*" ( "const" | "mut" ) type | "Slice" "[" type "]" | "MutSlice" "[" type "]" ;
```

**Implemented syntax rules & gotchas:**
- `int`=`i32`, `uint`=`u32`, `float`=`f64`. Width overrides must match family (`int`→signed ints, `uint`→unsigned ints, `float`→floats) and literal bounds.
- `for i in (10, i--):` is rejected (ambiguous start) with hint `for i in (10, 0, i--):`. Zero step and wrong-direction literal step rejected statically.
- `continue` inside `for` ALWAYS runs the loop update clause.
- Recursive/mutual-recursive/`extern "C"` functions require explicit `fn T name(...)`.
- Braces `{}` appear **only** in map literals (`{"k": v}`) and string interpolation (`"{expr}"`; escape literal braces as `{{`/`}}`).
- Prefix `try expr` unwraps `Result.Ok(v)` / `Option.Some(v)` or returns `Err` / `None` early with deterministic `Drop`.
- Pass `inout` arguments without a call-site keyword (`obj.method(x)`, not `obj.method(inout x)`).
- Match-bound locals are immutable; move into a local binding to call `inout self` methods. Nested enum patterns use nested `match` statements.
- `output()`/`input()` parse as normal function calls (no parser statement keyword).
- `unsafe` builtins: `fn_addr(fn_name)` (returns raw function pointer), `addr_of(x)`, `addr_of_mut(x)`, `ptr_read::[T](p)`, `drop_in_place::[T](p)`. Compile-time queries: `size_of::[T]()`, `align_of::[T]()`, `needs_drop::[T]()`, `is_copy::[T]()`, `is_send::[T]()`.
- Standalone `let _ = expr` is rejected (`E0014`); invoke discarded expressions directly as statements.

---
> Cross-references: [TYPE_SYSTEM.md](TYPE_SYSTEM.md), [MEMORY_MODEL.md](MEMORY_MODEL.md), [ABI.md](ABI.md), [STDLIB.md](STDLIB.md), [DECISIONS.md](DECISIONS.md).

---

## 1. Language Philosophy (`ACCEPTED`)

1. **Mechanical sympathy & predictability:** Static types, explicit value vs pointer layouts, no hidden allocations, no implicit deep copies, no mandatory GC, no hidden unwinding (`panic=abort` prototype).
2. **Fast to compile by construction:** LL(1)/Pratt grammar without context-sensitive parsing, `[T]`/`::[T]` generics free of angle-bracket ambiguity, no named lifetime parameters, explicit function signatures, flat modules.
3. **Zero-cost abstractions:** Structs, enums, demand-driven monomorphized generics, static interfaces, and non-escaping `let`/`inout` projections compile to the same machine code as careful C/Rust.
4. **Honest safety:** Undefined behavior is restricted strictly to `unsafe` blocks and foreign calls; safe code prevents memory corruption and data races via mutable value semantics (`ADR-006`).
5. **Freestanding first:** Language semantics require no OS, allocator, or runtime startup beyond a stack and entry point.

---

## 2. Existing v0.1 Audit (`IMPLEMENTED (legacy-v0.1 only)`)

Inspected from `legacy-v0.1` (`artha-core/src/{lexer.rs,parser.rs,interpret.rs,lib.rs}`, `artha-cli/src/main.rs`, `legacy/demos/`):

| Area | v0.1 Reality | Disposition (`ADR-007`) |
|---|---|---|
| Comments | `//` line comments | **Keep** (`ACCEPTED`) |
| Blocks | `{ ... }` braces | **Replaced** by `:` + spaces-only indentation (`NEWLINE`/`INDENT`/`DEDENT`, no `{}` or `;`, **`ACCEPTED` ADR-016**) |
| Control flow | `if (...)`, `elif (...)`, `else`, `while (...)`, `for (i; c; s)`, `for x in xs`, `break`, `continue` | **Keep keywords**, make cond parens **optional**, fix `if`/`elif`/`else` bug (`interpret.rs:292-320` ran `else` unconditionally) |
| Functions | `fn.name(a, b) { ans expr }` (`return` aliased to `Token::Ans`) | **Replaced** by `fn name(...) -> T { return expr; }` (`ACCEPTED`, ADR-007) |
| Classes | `class.Name { fn.init(...) { self.x = ... } }` | **Replaced** by static `struct`/`enum`/`interface`/`impl` (`PROPOSED`; `class.` dropped) |
| Variables | Dynamic, implicit declaration on assignment (`x = 10`) | **Replaced** by explicit `let` / `let mut` / `const` (`PROPOSED`) |
| Types | Only `i64`, `String`, `Nil`, `List`, `JsonObject`, `Instance`, `Response` (all boxed in `Value`) | **Replaced** by static unboxed types, `i32` literal default (`ACCEPTED`, ADR-002/ADR-007) |
| Operators | `+`, `-`, `*`, `/`, `==`, `!=`, `<`, `<=`, `>`, `>=` (precedence fixed in `artha-core`, missing in stale root `src/`) | **Keep**, add unary `-`/`!`, `%`, `&&`, `||`, bitwise ops, compound assignments, `::` (`PROPOSED`) |
| Lexer bugs | `Vec<char>` scan, panics on `i64` overflow, silently drops unknown chars including standalone `!` | **Fix** (UTF-8 byte slice, structured errors) |
| Parser bugs | Panics on error, no bounds checks on `tokens[*current]`, lookahead hack for `fn.name(...)` def vs call | **Fix** (error recovery, explicit diagnostics) |
| Stdlib namespaces | Hardcoded `a.t`, `a.i`, `list`, `string`, `math`, `random`, `time`, `file`, `http`, `json`, `color`, `os`, `sqlite`, `template` | Move to layered imports ([STDLIB.md](STDLIB.md)); drop `sqlite`/`http`/`template` from compiler core |
| FFI | `call_dynamic_lib` reloads `.so` per call, marshals JSON via `CString`, leaks returned `*mut c_char` | **Drop**; replace with direct `extern "C"` ABI ([ABI.md](ABI.md)) |

`legacy/demos/` (`showcase/`, `flask_app.artha`, `test_func.artha`) are preserved strictly as historical references, **not** compatibility targets.

---

## 3. Lexical Grammar (`ACCEPTED` core / `PROPOSED` extensions)

Encoding: valid UTF-8 source files. Byte-slice scanning; `\r\n` treated as `\n`.

```ebnf
token       = ident | keyword | int_lit | float_lit | str_lit | char_lit
            | punct | comment | whitespace ;

whitespace  = (" " | "\t" | "\r" | "\n")+ ;          (* discarded *)
comment     = "//" { any - "\n" }
            | "/*" block_comment_body "*/" ;          (* nestable *)

ident       = (ascii_alpha | "_") { ascii_alnum | "_" } ;
(* Unicode identifiers: DEFERRED to keep lexing strictly ASCII fast-path initially *)

int_lit     = dec_lit [int_suffix]
            | "0x" hex_digit { hex_digit | "_" } [int_suffix]
            | "0b" ("0" | "1") { "0" | "1" | "_" } [int_suffix]
            | "0o" oct_digit { oct_digit | "_" } [int_suffix] ;
dec_lit     = digit { digit | "_" } ;
int_suffix  = "i8" | "i16" | "i32" | "i64" | "isize"
            | "u8" | "u16" | "u32" | "u64" | "usize" ;

float_lit   = dec_lit "." dec_lit [exponent] [float_suffix]
            | dec_lit exponent [float_suffix] ;
exponent    = ("e" | "E") ["+" | "-"] dec_lit ;
float_suffix= "f32" | "f64" ;

str_lit     = '"' { str_char | escape } '"' ;
char_lit    = "'" (char_scalar | escape) "'" ;
escape      = "\" ('"' | "'" | "\" | "n" | "r" | "t" | "0"
            | "x" hex_digit hex_digit
            | "u{" hex_digit+ "}") ;
```

Key multi-character punctuation includes `::` (used for `::[T]` explicit generic arguments), `->`, `=>`, `..`, `..=`, `==`, `!=`, `<=`, `>=`, `&&`, `||`, `<<`, `>>`, and compound assignments (`+=`, `-=`, etc.).  
**Note:** No lifetime tick tokens exist (`ADR-006` Option B removes `'a`!). A single `'` always starts a `char_lit`.  
**Error rule (`ACCEPTED`):** Unrecognized bytes, unterminated strings/comments, invalid escapes, and integer literal overflow MUST emit a spanned lexical diagnostic — never drop characters silently or panic.

### Keywords

- **Core (`IMPLEMENTED`):** `fn`, `const`, `let` (parameter mode), `inout`, `sink`, `move`, `type`, `struct`, `enum`, `impl`, `if`, `elif`, `else`, `match`, `case`, `default`, `while`, `for`, `in`, `loop`, `break`, `continue`, `return`, `import`, `pub`, `as`, `and`, `or`, `not`, `true`, `false`, `unsafe`, `extern`, `try`, `Self`, `self`.
- **Removed from v0.1 (`legacy-v0.1 only`):** `ans`, `class`, `namespace` (not keywords in the new compiler; treated as normal identifiers or rejected cleanly if misused).
- **Reserved / `DEFERRED`:** `interface`, `implements`, `where`, `comptime`, `async`, `await`, `defer`, `region`.

---

## 4. Syntax Grammar (`ACCEPTED` ADR-006/ADR-007 core; `PROPOSED` minor items)

LL(1) declarations + Pratt expressions with **zero** semantic feedback into the parser and **zero** angle-bracket ambiguity.

```ebnf
program     = { item } EOF ;

item        = { attribute } [ "pub" ]
              ( fn_decl | struct_decl | enum_decl | interface_decl
              | impl_block | type_alias | const_decl | import_decl
              | extern_block ) ;

attribute   = "#" "[" ident [ "(" attr_args ")" ] "]" ;

import_decl = "import" ( mod_path | str_lit ) [ "as" ident ] ";" ;
mod_path    = ident { "." ident } ;

fn_decl     = "fn" ident [ generic_params ] "(" [ param_list ] ")"
              [ "->" type_expr ] [ where_clause ] ( block | ";" ) ;

param_list  = param { "," param } [ "," ] ;
param       = [ "let" | "inout" | "sink" ] ident ":" type_expr
            | [ "let" | "inout" | "sink" ] "self" ;
(* Default parameter convention is `let` (immutable non-escaping projection).
   `inout` = exclusive mutable projection; `sink` = takes ownership (move). *)

struct_decl = "struct" ident [ generic_params ] [ where_clause ]
              "{" { [ "pub" ] ident ":" type_expr "," } "}" ;

enum_decl   = "enum" ident [ generic_params ] [ where_clause ]
              "{" { variant "," } "}" ;
variant     = ident [ "(" type_list ")" | "{" { ident ":" type_expr "," } "}" ] ;

interface_decl = "interface" ident [ generic_params ] [ ":" bounds ]
                 "{" { fn_decl } "}" ;
impl_block  = "impl" [ generic_params ] [ interface_ref "for" ] type_expr
              [ where_clause ] "{" { [ "pub" ] fn_decl } "}" ;

type_alias  = "type" ident [ generic_params ] "=" type_expr ";" ;
const_decl  = "const" ident ":" type_expr "=" expr ";" ;
extern_block= "extern" str_lit "{" { fn_decl } "}" ;

generic_params = "[" generic_param { "," generic_param } [ "," ] "]" ;
generic_param  = ident [ ":" bounds ] | "const" ident ":" type_expr ;
generic_args   = "::[" ( type_expr | expr ) { "," ( type_expr | expr ) } [ "," ] "]" ;
bounds         = interface_ref { "+" interface_ref } ;
where_clause   = "where" { type_expr ":" bounds "," } ;

type_expr   = prim_type
            | ident [ generic_args | "[" type_arg_list "]" ]
            (* In type position, `Vec[i32]` and `Vec::[i32]` are both clear;
               canonical style in type position is `Vec[i32]`; in expression
               position `::[T]` is MANDATORY: `foo::[i32](x)`, `Vec::[u8].new()`. *)
            | "[" type_expr ";" expr "]"        (* fixed-size array *)
            | "Slice" "[" type_expr "]"         (* non-escaping shared view *)
            | "MutSlice" "[" type_expr "]"      (* non-escaping exclusive view *)
            | "Str"                             (* non-escaping UTF-8 view *)
            | "*" ( "const" | "mut" ) type_expr (* raw pointer; deref is unsafe *)
            | "(" [ type_list ] ")"             (* unit () or tuple *)
            | "fn" "(" [ type_list ] ")" [ "->" type_expr ]
            | "!" ;                             (* never type *)

block       = "{" { stmt } [ expr ] "}" ;       (* MANDATORY braces *)

stmt        = let_stmt | assign_stmt | expr_stmt
            | "return" [ expr ] ";"
            | "break" [ label ] [ expr ] ";"
            | "continue" [ label ] ";"
            | "defer" expr ";" ;                (* DEFERRED *)

let_stmt    = "let" [ "mut" ] pattern [ ":" type_expr ] "=" expr ";" ;
assign_stmt = place_expr assign_op expr ";" ;
assign_op   = "=" | "+=" | "-=" | "*=" | "/=" | "%="
            | "&=" | "|=" | "^=" | "<<=" | ">>=" ;
expr_stmt   = expr [ ";" ] ;

expr        = pratt_expr ;
call_arg    = [ "inout" | "move" ] expr ;       (* call-site mutation/move visibility! *)
primary     = literal
            | "move" place_expr                 (* explicit ownership transfer *)
            | ident [ generic_args ] [ struct_lit ]
            | "(" [ expr_list ] ")"
            | "[" [ expr_list ] "]"
            | if_expr | match_expr | while_expr | for_expr | loop_expr
            | unsafe_expr | block ;

cond_expr   = expr | "(" expr ")" ;             (* optional parens; ADR-007 *)
(* Disambiguation rule: because `{` is MANDATORY after `cond_expr`, parsing
   disallows bare struct literals directly in top-level condition position
   unless parenthesized: `if (Point { x: 1 }.x == 1) { ... }`. *)

if_expr     = "if" cond_expr block
              { "elif" cond_expr block }
              [ "else" block ] ;
while_expr  = "while" cond_expr block ;
for_expr    = "for" pattern "in" expr block ;
loop_expr   = "loop" block ;
match_expr  = "match" cond_expr "{" { pattern [ "if" expr ] "=>" ( expr "," | block ) } "}" ;
unsafe_expr = "unsafe" block ;
```

**Why `::[T]` in expressions (`ACCEPTED`, ADR-007):** Eliminates every ambiguity between `a[i]` (indexing), `a < b > c` (comparison), and `foo::[T](x)` (explicit generic arguments), with zero parser backtracking!

---

## 5. Primitive & Compound Types (`ACCEPTED` / `PROPOSED`)

Full representation, compatibility, and layout rules live in [TYPE_SYSTEM.md](TYPE_SYSTEM.md) and [ABI.md](ABI.md):

- **Integers:** `i8`, `i16`, `i32` (**default unconstrained integer literal type**, ADR-007), `i64`, `i128` (`DEFERRED`), `isize`, `u8`, `u16`, `u32`, `u64`, `u128` (`DEFERRED`), `usize`. Two's complement.
- **Floats:** `f32`, `f64` (default unconstrained float literal `PROPOSED`; IEEE 754).
- **Boolean:** `bool` (`true`, `false`; 1 byte, `0`/`1`). Replaces v0.1's `1`/`0` ints.
- **Char:** `char` (Unicode scalar value, 32-bit, `0..=0x10FFFF` excluding surrogates).
- **Unit & Never:** `()` (zero-sized), `!` (uninhabited / diverging).
- **Non-escaping views (`ADR-006` Option B):** `Str` (UTF-8 byte view `{ ptr, len }`), `Slice[T]`, `MutSlice[T]`. May appear as function parameters, local bindings, or conservatively scoped return views — **cannot** be stored in structs, enums, or heap containers! Owned UTF-8 text is `String` in `alloc` ([STDLIB.md](STDLIB.md)).
- **Compound:** tuples `(T1, T2)`, fixed arrays `[T; N]`, `struct`, tagged union `enum`, raw pointers `*const T` / `*mut T`, function pointers `fn(...) -> R`.
- **No safe stored reference types (`&T`, `&mut T`, `&'a T`):** Removed per `ADR-006` Option B.
- **SIMD vectors (`PROPOSED`, post-Dec 29):** `simd[T; N]`.

---

## 6. Variables, Mutability, Explicit Moves & Shadowing (`IMPLEMENTED`, ADR-006 / ADR-017)

- Declarations are **type-first and mutable by default**: `int x = 10` (explicit width override: `int h:i16 = 100`), or immutable with `const int MAX = 4096` / `const MAX = 4096`.
- **Explicit moves (`ACCEPTED`, ADR-006):**
  - `Copy` types (trivial POD scalars and opted-in POD structs/arrays) copy bitwise implicitly.
  - Non-`Copy` types (`Box[T]`, `Vec[T]`, `str`, owning structs/collections) **never implicitly deep-copy** (note: `str` is reference-counted and non-`Send`).
  - Rvalues/temporaries (e.g., `Vec::[i32].new()`) move directly into their destination.
  - **Lvalues of non-`Copy` type require explicit `move x`** when transferred into a `sink` parameter, reassigned, stored in a struct/enum/container, or rebound (`Vec[i32] b = move a`). Using `a` after `move a` is a compile error (`E0401`). Returning a local non-`Copy` binding uses `return move x`.
- **Call-site `inout`:** Parameters declared `inout` mutate the caller's binding directly without repeating `inout` at the call site (`player.gain_xp(reward)`).
- Lexical block scoping; reading uninitialized bindings is rejected statically.
- **Assignment is a statement, not an expression.**

---

## 7. Functions, Expressions & Evaluation Order (`ACCEPTED` / `PROPOSED`)

- Explicit parameter (with `let`/`inout`/`sink`, default `let`) and return types (no global signature inference).
- Trailing block expression without `;` is the block's value; `return expr;` exits early.
- **Explicit Evaluation Order (`ACCEPTED`):**
  1. Function arguments: left-to-right before the call.
  2. Binary expressions `a op b`: `a` before `b` (`&&` and `||` short-circuit left-to-right).
  3. Struct/tuple/array literals: source order.
  4. Assignment `lhs = rhs` (and compound assignment): **evaluate `rhs` first, then `lhs` place** (`PROPOSED`) to preserve exclusivity on patterns like `arr[i] = arr.len()`.
  5. Method calls `recv.f(a, b)`: `recv`, then `a`, then `b`.

### Operator Precedence (Highest to Lowest, `IMPLEMENTED`)

| Level | Operators | Associativity |
|---|---|---|
| 1 | Path `::[T]`, field `.f`, call `()`, index `[]` | Left |
| 2 | Cast `as` | Left |
| 3 | Unary `-`, `!`, `not`, `move`, `*` (deref, `unsafe`) | Right |
| 4 | `*`, `/`, `%` (integers only for `%`) | Left |
| 5 | `+`, `-` | Left |
| 6 | `<<`, `>>` | Left |
| 7 | `&` (bitwise) | Left |
| 8 | `^` (bitwise) | Left |
| 9 | `|` (bitwise) | Left |
| 10 | `==`, `!=`, `<`, `<=`, `>`, `>=` (scalars, raw pointers; `==`/`!=` on unit-only enums) | Left (type-checked; no Python-style chaining) |
| 11 | `&&`, `and` | Left (short-circuit) |
| 12 | `||`, `or` | Left (short-circuit) |

**Notes:**
- `not` and `!` share unary precedence (Level 3), tighter than `==` — write `not (a == b)` rather than `not a == b` (which parses as `(not a) == b`). On integers, `not` / `!` performs bitwise NOT (`!5 == -6`).
- `as` binds tighter than unary `-` (`-x as f64` parses as `-(x as f64)`); write `(-1) as u32` when casting a negative literal to an unsigned type.
- Signed integer division/remainder `MIN / -1` and `MIN % -1` trap cleanly in `Dev` mode and produce wrapping `MIN` / `0` in release modes (zero UB/SIGFPE).
- Compound indexed assignments (`a[expr] += v`, `a[expr]++`) evaluate `expr` once before reading and writing.

**Integer arithmetic semantics (`IMPLEMENTED`):**
- Div/rem by zero: checked trap in safe code (elided when divisor proven non-zero).
- Overflow: checked trap in debug (`Dev`) builds; two's complement wrapping in release builds (`Lean`/`o2`/`o3`, matching Rust; explicit `wrapping_add`/`wrapping_sub`/`wrapping_mul`/`wrapping_shl`/`wrapping_shr` methods on integers). Never UB.
- Signed `MIN / -1` and `MIN % -1`: trap in `Dev`; `MIN` and `0` in release. Never UB/SIGFPE.
- Shift count `>= width`: trap in `Dev`; masked in release. Never LLVM `poison`/UB.

---

## 8. Control Flow (`IMPLEMENTED`, ADR-017)

- `if(cond): ... elif(cond): ... else: ...` — colon opens an indented block; conditions must be `bool`. Fixes the v0.1 independent-statement bug.
- `while(cond): ...`, `loop: ...`, `for i in (n): ...`, `for i in (start, end, step): ...`, and `for item in (collection): ...` (with `continue` always executing the step update).
- `break` and `continue` outside loops are compile errors.
- `match(expr):` requires **exhaustive** coverage over enums, bools, and integers (`case ...:` / `default:`), and can be used as a value-producing expression.

---

## 9. Structs, Enums, Pattern Matching & Generics (`IMPLEMENTED` core; interfaces `DEFERRED`)

- `struct`: named value fields, deterministic layout ([ABI.md](ABI.md)), inline or `impl` methods, `#[repr(C)]`/`#[repr(artha)]`/`#[unsafe_send]`, **no safe stored projections/references**, no inheritance.
- `enum`: tagged unions; unit-only enums act as C-compatible discriminants.
- Generics: `[T]` declarations, `::[T]` explicit call-site args, **demand-driven canonical-deduplicated monomorphization** (`ADR-012`), plus `size_of::[T]()`, `align_of::[T]()`, `needs_drop::[T]()`, `is_copy::[T]()`, and `is_send::[T]()`.
- `interface` and `implements`: `DEFERRED`.

---

## 10. Modules & Visibility (`IMPLEMENTED`)

- One file maps to one module (`foo.artha` or `dir/mod.artha`), with module-scoped symbol tables.
- Private by default; `pub` exports. Circular imports are deduplicated; ambiguous unqualified imports are rejected statically.
- Import forms: `import artha.fs`, `import artha.toml as tmod`, and selective `import artha.math (sin, cos as cosine)`.

---

## 11. Error Handling (`IMPLEMENTED`, ADR-014 / Phase D)

- **Default:** **`panic=abort`** — unrecoverable errors (bounds trap, div-by-zero, debug overflow, failed OOM) call the panic handler and abort (`nounwind` on LLVM functions).
- **Recoverable errors:** `Result[T, E]` / `Option[T]` with prefix `try expr` propagation (drops live locals in reverse scope order on early return).
- **Reserved:** Optional hosted unwinding (`UnwindMode::Unwind`) is `DEFERRED`.

---

## 12. Compile-Time Evaluation (`DEFERRED`, ADR-013)

- **Dec 29 prototype:** Primitive `const` literal/arithmetic/boolean folding only.
- **Post-Jan 20:** `comptime` interpreter over verified `AIR`.

---

## 13. Undefined Behavior (`ACCEPTED`)

**Safe Artha MUST have zero undefined behavior.**

| Condition | Safe Artha Behavior |
|---|---|
| Out-of-bounds slice/array index | Compile-time rejection (constant) or runtime trap |
| Integer div/rem by zero | Runtime trap (elided if proven non-zero) |
| Integer overflow | Debug trap / release wrapping (never UB) |
| Shift `>= width` | Debug trap / release mask (never UB) |
| Use-after-move / double-free | Rejected statically (`E0401`) |
| Escaping projection / stored view | Rejected statically (`ADR-006`) |
| Aliasing conflict with `inout` | Rejected statically (Law of Exclusivity) |
| Null dereference | Safe values/views non-null; raw pointers require `unsafe` |
| Data race | Prevented statically (`Send`/`Sync`, post-prototype) |
| Uninitialized read | Rejected statically (definite assignment) |

Inside `unsafe { ... }`, the **programmer** is responsible for valid/aligned/non-null raw pointer dereferences, aliasing invariants, valid `bool`/`char`/`enum` bit patterns, `extern "C"` ABI matching, and `Send`/`Sync` invariants.

---

## 14. Representative Artha Code Example (`IMPLEMENTED`, v0.3.0)

```artha
import artha.core.option
import artha.fs

#[repr(C)]
struct Point:
    int x
    int y

    fn move_by(inout self, int dx, int dy):
        self.x += dx
        self.y += dy

fn Result[str, IoError] load_backup(str path):
    str content = try read(path)
    try write("backup.txt", content)
    return Result::[str, IoError].Ok(move content)

fn int main():
    int total = 0
    for i in (1, 11, i++):
        total += i

    Point pt = Point(x: 1, y: 2)
    pt.move_by(4, 8)

    if(pt.x == 5 and pt.y == 10 and total == 55):
        str msg = "hello from artha: {pt.x}, {pt.y}"
        output(msg)
        return 0
    return 1
```
