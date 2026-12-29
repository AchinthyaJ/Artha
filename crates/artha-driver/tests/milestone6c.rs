use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("artha_m6c_{}_{}", std::process::id(), name))
}

fn compile_and_run_timed(
    name: &str,
    src: &str,
    opt: OptLevel,
) -> Result<(std::process::Output, Timings), String> {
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
            target_triple: None,
            verify_ir: true,
            emit_air: false,
            emit_llvm: false,
            emit_obj: false,
            timings: false,
            timings_json: false,
            verbose_errors: true,
        },
        &mut t,
    );
    let _ = fs::remove_file(&sp);
    res?;
    let out = Command::new(&bp).output().unwrap();
    let _ = fs::remove_file(&bp);
    Ok((out, t))
}

#[test]
fn generic_box_vec_option_and_dedup() {
    let src = r#"extern "C":
    fn *mut u8 malloc(usize size)
    fn *mut u8 realloc(*mut u8 ptr, usize size)
    fn free(*mut u8 ptr)

struct Point:
    int x
    int y

struct Pair[A, B]:
    A first
    B second

impl[A, B] Pair[A, B]:
    fn Self make(A a, B b):
        return Self(first: a, second: b)

enum Option[T]:
    None
    Some(T)

struct Box[T]:
    *mut T ptr

impl[T] Box[T]:
    fn Self new(T val):
        sz = size_of::[T]()
        unsafe:
            p = malloc(sz) as *mut T
            *p = val
            return Self(ptr: p)

    fn T get(self):
        unsafe:
            return *(self.ptr)

    fn drop(inout self):
        unsafe:
            free(self.ptr as *mut u8)

struct Vec[T]:
    *mut T ptr
    usize len
    usize cap

impl[T] Vec[T]:
    fn Self new():
        return Self(ptr: 0 as *mut T, len: 0usize, cap: 0usize)

    fn push(inout self, T val):
        if(self.len == self.cap):
            new_cap = 4usize
            if(self.cap > 0usize):
                new_cap = self.cap * 2usize
            bytes = new_cap * size_of::[T]()
            unsafe:
                self.ptr = realloc(self.ptr as *mut u8, bytes) as *mut T
            self.cap = new_cap
        unsafe:
            dst = self.ptr.add(self.len)
            *dst = val
        self.len += 1usize

    fn Option[T] get(self, usize idx):
        if(idx >= self.len):
            return Option::[T].None
        unsafe:
            return Option::[T].Some(*(self.ptr.add(idx)))

    fn drop(inout self):
        if(!self.ptr.is_null()):
            unsafe:
                free(self.ptr as *mut u8)

fn T identity[T](T x):
    return x

fn int unwrap_or_i32(Option[i32] opt, int fallback):
    match(opt):
        case Option.Some(v):
            return v
        case Option.None:
            return fallback
    return fallback

fn int main():
    b1 = Box::[i32].new(42)
    b2 = Box::[i32].new(100)
    b3 = Box::[Point].new(Point(x: 3, y: 4))
    p = Pair::[i32, f64].make(identity::[i32](7), 2.5)
    Vec[i32] v = Vec::[i32].new()
    v.push(10)
    v.push(20)
    v.push(30)
    v.push(40)
    v.push(50)
    x0 = unwrap_or_i32(v.get(0usize), -1)
    x4 = unwrap_or_i32(v.get(4usize), -1)
    x9 = unwrap_or_i32(v.get(9usize), -1)
    pt = b3.get()
    sz_b = size_of::[Box[i32]]()
    output("gen", b1.get(), b2.get(), pt.x + pt.y, p.first, x0, x4, x9, sz_b, v.len)
    if(b1.get() == 42 and b2.get() == 100 and pt.x + pt.y == 7 and p.first == 7 and x0 == 10 and x4 == 50 and x9 == -1 and sz_b == 8usize and v.len == 5usize):
        return 0
    return 1
"#;
    for opt in [OptLevel::Dev, OptLevel::ReleaseO2] {
        let (out, t) = compile_and_run_timed("gen_box_vec", src, opt).expect("generic compile failed");
        assert!(out.status.success(), "opt={opt:?} stderr={}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "gen 42 100 7 7 10 50 -1 8 5\n",
            "opt={opt:?}"
        );
        assert!(
            t.counters.mono_instantiations_raw > t.counters.mono_instantiations_dedup,
            "expected dedup ({} raw vs {} unique)",
            t.counters.mono_instantiations_raw,
            t.counters.mono_instantiations_dedup
        );
    }
}

#[test]
fn generic_negative_diagnostics_and_recursion_limit() {
    // E0275: infinite polymorphic recursion stops at MAX_MONO_DEPTH = 128
    let inf = r#"struct Wrap[T]:
    int x

struct Inf[T]:
    Inf[Wrap[T]] next

fn int main():
    Inf[i32] a = Inf::[i32](next: Inf::[i32](next: Inf::[i32](next: Inf::[i32])))
    return 0
"#;
    let err_inf = compile_and_run_timed("gen_inf", inf, OptLevel::Dev).unwrap_err();
    assert!(err_inf.contains("E0275"), "expected E0275, got: {err_inf}");

    // E0107: wrong generic arity
    let arity = r#"struct Pair[A, B]:
    A a
    B b

fn int main():
    Pair[i32] p = Pair::[i32](a: 1, b: 2)
    return 0
"#;
    let err_arity = compile_and_run_timed("gen_arity", arity, OptLevel::Dev).unwrap_err();
    assert!(err_arity.contains("E0107"), "expected E0107, got: {err_arity}");

    // E0410: instantiating generic struct with non-escaping Slice[i32] rejected!
    let esc = r#"struct Holder[T]:
    T val

fn int main():
    a = [1, 2, 3]
    h = Holder::[Slice[i32]](val: a.as_slice())
    return 0
"#;
    let err_esc = compile_and_run_timed("gen_esc", esc, OptLevel::Dev).unwrap_err();
    assert!(err_esc.contains("E0410"), "expected E0410, got: {err_esc}");
}
