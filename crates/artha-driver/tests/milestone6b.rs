use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("artha_m6b_{}_{}", std::process::id(), name))
}

fn compile_and_run(name: &str, src: &str, opt: OptLevel) -> Result<std::process::Output, String> {
    let sp = temp_path(&format!("{name}.artha"));
    let bp = temp_path(&format!("{name}.bin"));
    fs::write(&sp, src).unwrap();
    let mut t = Timings::start();
    let res = compile_file(
        &CompileOptions {
            input: sp.clone(),
            output: bp.clone(),
            opt,
            target_cpu: "x86-64".into(),
            verify_ir: true,
            emit_air: false,
            emit_llvm: false,
            emit_obj: false,
            timings: false,
            timings_json: false,
        },
        &mut t,
    );
    let _ = fs::remove_file(&sp);
    res?;
    let out = Command::new(&bp).output().unwrap();
    let _ = fs::remove_file(&bp);
    Ok(out)
}

#[test]
fn impl_methods_associated_calls_and_enum_methods() {
    let src = r#"struct Counter:
    val: i32

impl Counter:
    fn new(v: i32) -> Self:
        return Self(val: v)

    fn get(self) -> i32:
        return self.val

    fn add(inout self, delta: i32):
        self.val += delta

enum Mode:
    Fast
    Safe

impl Mode:
    fn code(self) -> i32:
        match self:
            Mode.Fast:
                return 10
            Mode.Safe:
                return 20
        return 0

fn main() -> i32:
    c = Counter.new(5)
    c.add(7)
    m = Mode.Safe
    println("impl", c.get(), m.code())
    if c.get() == 12 and m.code() == 20:
        return 0
    return 1
"#;
    let out = compile_and_run("impl_ok", src, OptLevel::ReleaseO2).expect("impl compile failed");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "impl 12 20\n");
}

#[test]
fn deterministic_drop_order_nested_moves_and_branches() {
    let src = r#"struct Track:
    id: i32

impl Track:
    fn new(id: i32) -> Self:
        println("new", id)
        return Self(id: id)

    fn drop(inout self):
        println("drop", self.id)

struct Outer:
    tag: i32
    inner: Track

impl Outer:
    fn drop(inout self):
        println("outer", self.tag)

fn take(sink t: Track):
    println("take", t.id)

fn make_and_return(id: i32) -> Track:
    t = Track.new(id)
    return move t

fn cond_move(flag: bool):
    t = Track.new(40)
    if flag:
        take(move t)
    println("after", flag)

fn loop_drops():
    i = 0
    while i < 3:
        t = Track.new(100 + i)
        i += 1
        if i == 2:
            continue
        if i == 3:
            break
        println("body", t.id)

fn main() -> i32:
    a = Track.new(1)
    b = Track.new(2)
    c = move a
    d = make_and_return(3)
    o = Outer(tag: 9, inner: Track.new(4))
    cond_move(true)
    cond_move(false)
    loop_drops()
    c = move c
    println("end")
    return 0
"#;
    for opt in [OptLevel::Dev, OptLevel::ReleaseO2] {
        let out = compile_and_run("drop_all", src, opt).expect("drop compile failed");
        assert!(out.status.success(), "opt={opt:?} stderr={}", String::from_utf8_lossy(&out.stderr));
        let expected = "\
new 1
new 2
new 3
new 4
new 40
take 40
drop 40
after true
new 40
after false
drop 40
new 100
body 100
drop 100
new 101
drop 101
new 102
drop 102
end
outer 9
drop 4
drop 3
drop 1
drop 2
";
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "opt={opt:?}");
    }
}

#[test]
fn move_and_drop_negative_diagnostics() {
    let base = "struct Res:\n    id: i32\nimpl Res:\n    fn drop(inout self):\n        println(self.id)\n";

    // E0401: implicit copy in binding
    let e_bind = compile_and_run(
        "m_bind",
        &format!("{base}fn main() -> i32:\n    a = Res(id: 1)\n    b = a\n    return 0\n"),
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_bind.contains("E0401"), "expected E0401, got: {e_bind}");

    // E0401: implicit copy in sink call
    let e_sink = compile_and_run(
        "m_sink",
        &format!("{base}fn eat(sink r: Res):\n    println(r.id)\nfn main() -> i32:\n    a = Res(id: 1)\n    eat(a)\n    return 0\n"),
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_sink.contains("E0401"), "expected E0401, got: {e_sink}");

    // E0401: use after move
    let e_uam = compile_and_run(
        "m_uam",
        &format!("{base}fn main() -> i32:\n    a = Res(id: 1)\n    b = move a\n    println(a.id)\n    return 0\n"),
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_uam.contains("E0401"), "expected E0401, got: {e_uam}");

    // E0040: explicit drop() forbidden
    let e_drop = compile_and_run(
        "m_drop_call",
        &format!("{base}fn main() -> i32:\n    a = Res(id: 1)\n    a.drop()\n    return 0\n"),
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_drop.contains("E0040"), "expected E0040, got: {e_drop}");

    // E0185: wrong drop signature
    let e_sig = compile_and_run(
        "m_drop_sig",
        "struct Bad:\n    x: i32\nimpl Bad:\n    fn drop(self):\n        println(self.x)\nfn main() -> i32:\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_sig.contains("E0185"), "expected E0185, got: {e_sig}");

    // E0384: inout self on const local
    let e_const = compile_and_run(
        "m_const_self",
        "struct C:\n    v: i32\nimpl C:\n    fn inc(inout self):\n        self.v += 1\nfn main() -> i32:\n    const c = C(v: 0)\n    c.inc()\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_const.contains("E0384"), "expected E0384, got: {e_const}");

    // E0412: overlapping inout self and inout arg
    let e_alias = compile_and_run(
        "m_alias_self",
        "struct C:\n    v: i32\nimpl C:\n    fn swap(inout self, inout other: C):\n        t = self.v\n        self.v = other.v\n        other.v = t\nfn main() -> i32:\n    c = C(v: 1)\n    c.swap(c)\n    return 0\n",
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_alias.contains("E0412"), "expected E0412, got: {e_alias}");

    // E0099: Drop field inside enum without custom drop rejected
    let e_enum = compile_and_run(
        "m_enum_drop",
        &format!("{base}enum Wrap:\n    Empty\n    Hold(Res)\nfn main() -> i32:\n    return 0\n"),
        OptLevel::Dev,
    )
    .unwrap_err();
    assert!(e_enum.contains("E0099"), "expected E0099, got: {e_enum}");
}
