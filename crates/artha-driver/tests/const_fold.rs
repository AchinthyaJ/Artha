//! Regression tests for the `AIR` optimizer (`artha-ir/src/opt.rs`): constant
//! folding, constant/value propagation, common subexpression elimination, and
//! dead code elimination, run to a bounded fixpoint for every non-`Dev`
//! `OptLevel`.

use artha_driver::timings::Timings;
use artha_driver::{compile_file, CompileOptions, OptLevel};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn temp_path(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("artha_test_{}_{}", std::process::id(), name));
    p
}

fn compile_src(name: &str, src: &str, opt: OptLevel, emit_air: bool) -> Result<(PathBuf, Option<String>), String> {
    let src_path = temp_path(&format!("{name}.artha"));
    let bin_path = temp_path(&format!("{name}.bin"));
    fs::write(&src_path, src).unwrap();
    let opts = CompileOptions {
        input: src_path.clone(),
        output: bin_path.clone(),
        opt,
        target_cpu: "x86-64".to_owned(),
        target_triple: None,
        verify_ir: true,
        emit_air,
        emit_llvm: false,
        emit_obj: false,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut t = Timings::start();
    let res = compile_file(&opts, &mut t);
    let _ = fs::remove_file(&src_path);
    match res {
        Ok(r) => Ok((r.binary_path, r.air_text)),
        Err(e) => {
            let _ = fs::remove_file(&bin_path);
            Err(e)
        }
    }
}

const SRC: &str = "\
fn main():
    int a = 2 + 3 * 4
    int b = (10 - 3) << 2
    bool c = (5 > 3) and (2 == 2)
    float d = 1.5 + 2.25
    output(\"{a} {b} {c} {d}\")
";

const EXPECTED_STDOUT: &str = "14 28 true 3.75\n";

#[test]
fn folds_literal_arithmetic_at_every_non_dev_opt_level_and_preserves_output() {
    let (dev_bin, dev_air) = compile_src("cf_dev", SRC, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text for dev");
    assert!(dev_air.contains("Add("), "Dev build (no optimizer) should still show the raw Add instruction");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), EXPECTED_STDOUT);

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("cf_{tag}"), SRC, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");

        // All of 2+3*4, (10-3)<<2, 5>3, 2==2, the `and`, and 1.5+2.25 are
        // literal-only, so no Add/Sub/Mul/Shl/ICmp/FAdd instruction should
        // survive constant folding at any non-Dev opt level.
        for op in ["Add(", "Sub(", "Mul(", "Shl(", "ICmp(", "FAdd("] {
            assert!(!air.contains(op), "opt={tag}: unexpected unfolded `{op}` in AIR:\n{air}");
        }
        assert!(air.contains("ConstInt(14)"), "opt={tag}: expected folded `a = 14` in AIR:\n{air}");
        assert!(air.contains("ConstInt(28)"), "opt={tag}: expected folded `b = 28` in AIR:\n{air}");

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED_STDOUT, "opt={tag}: output must match the unoptimized build");
    }
}

#[test]
fn does_not_fold_across_runtime_dependent_operands() {
    // `input_len` takes a non-constant-at-lowering-time branch, so it has
    // more than one basic block and is never a function-inlining candidate
    // (see `opt::inline_calls`'s single-block requirement) — its result
    // genuinely cannot be folded or propagated away, unlike a trivial
    // single-block helper (which inlining, followed by folding, now *does*
    // legitimately reduce to a constant).
    let src = "\
fn main():
    int x = input_len(1)
    int y = x + 1
    output(\"{y}\")

fn int input_len(int flag):
    if(flag == 1):
        return 5
    return 0
";
    let (bin, air) = compile_src("cf_runtime", src, OptLevel::ReleaseO3, true).expect("compile failed");
    let air = air.expect("expected AIR text");
    assert!(air.contains("Add("), "runtime-dependent `x + 1` must not be folded away:\n{air}");
    let out = Command::new(&bin).output().unwrap();
    let _ = fs::remove_file(&bin);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "6\n");
}

/// Constant *propagation*: `y`/`z` are each stored exactly once from a
/// value that is itself a literal (`x`) or folds to one, so `simplify_fn`
/// should rewrite each `LoadLocal` to reference the producing instruction
/// directly, and the next `fold_constants` round should then collapse the
/// resulting `Add`/`Mul` chain to a single `ConstInt` — this only happens
/// because `optimize_module` alternates the two passes to a fixpoint
/// instead of running each exactly once.
#[test]
fn propagates_single_assignment_locals_through_a_chain_and_folds_the_result() {
    let src = "\
fn main():
    int x = 5
    int y = x + 1
    int z = y * 2
    output(\"{z}\")
";
    let (dev_bin, dev_air) = compile_src("cf_chain_dev", src, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text");
    assert!(dev_air.contains("Add("), "Dev build (no optimizer) should still show the raw Add instruction");
    assert!(dev_air.contains("Mul("), "Dev build (no optimizer) should still show the raw Mul instruction");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "12\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("cf_chain_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(!air.contains("Add("), "opt={tag}: `x + 1` should have been propagated and folded away:\n{air}");
        assert!(!air.contains("Mul("), "opt={tag}: `y * 2` should have been propagated and folded away:\n{air}");
        assert!(!air.contains("LoadLocal("), "opt={tag}: single-assignment locals should have been propagated away:\n{air}");
        assert!(air.contains("ConstInt(12)"), "opt={tag}: expected the whole chain folded to `z = 12` in AIR:\n{air}");

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "12\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// `n` comes from a call to a multi-block (hence never-inlined, see
/// `opt::inline_calls`) function, so it is never constant-folded or
/// constant-propagated to a literal; `a` and `b` each independently compute
/// `n * 2 + 1` from source, so only CSE (not folding, propagation, or
/// inlining) can recognize they're the same expression and merge them.
#[test]
fn common_subexpression_elimination_merges_duplicate_pure_expressions() {
    let src = "\
fn main():
    int n = seven(1)
    int a = n * 2 + 1
    int b = n * 2 + 1
    output(\"{a} {b}\")

fn int seven(int flag):
    if(flag == 1):
        return 7
    return 0
";
    let (dev_bin, _) = compile_src("cse_dev", src, OptLevel::Dev, false).expect("dev compile failed");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "15 15\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("cse_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert_eq!(air.matches("Mul(").count(), 1, "opt={tag}: expected the duplicate `n * 2` merged by CSE to a single Mul:\n{air}");
        assert_eq!(air.matches("Add(").count(), 1, "opt={tag}: expected the duplicate `... + 1` merged by CSE to a single Add:\n{air}");

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "15 15\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// `unused` is assigned once, from a pure literal expression, and never read
/// and never address-taken anywhere in the function. `simplify_fn` alone
/// cannot remove it: with no `LoadLocal` anywhere to substitute, its
/// substitution map stays entirely empty and it bails out before reaching
/// its own dead-code retain step. `dce_fn` closes that gap, and also removes
/// the now-unused folded `3 + 4` producer transitively once the dead store
/// is gone.
#[test]
fn dead_code_elimination_removes_unread_locals_and_their_producers() {
    let src = "\
fn main():
    int unused = 3 + 4
    output(\"done\")
";
    let (dev_bin, dev_air) = compile_src("dce_dev", src, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text");
    assert!(dev_air.contains("StoreLocal("), "Dev build (no optimizer) should still store to `unused`");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "done\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("dce_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(!air.contains("StoreLocal("), "opt={tag}: dead store to `unused` should have been eliminated:\n{air}");
        assert!(!air.contains("ConstInt(7)"), "opt={tag}: the now-unused folded `3 + 4` producer should have been eliminated:\n{air}");

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "done\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// Bounds-check elimination for a compile-time-constant index: `idx >= len`
/// is a plain `ICmp` once `fold_constants` also folds the `SExt`/`ZExt`
/// widening cast `LoadLocalElem`'s lowering inserts ahead of it (both `idx`
/// and the array's static `len` are then `ConstInt`), and `simplify_branches`
/// turns the now-`ConstBool` guard `Branch` into a `Jump`, pruning the trap
/// block it used to guard.
#[test]
fn bounds_check_elimination_removes_the_guard_for_a_constant_index() {
    let src = "\
fn main():
    int[5] arr = [10, 20, 30, 40, 50]
    output(\"{arr[2]}\")
";
    let (dev_bin, dev_air) = compile_src("bce_dev", src, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text");
    assert!(dev_air.contains("Trap"), "Dev build (no optimizer) should still have the bounds-check trap block");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "30\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("bce_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(!air.contains("ICmp("), "opt={tag}: the constant bounds check should have folded away:\n{air}");
        assert!(!air.contains("Branch {"), "opt={tag}: the guard branch should have collapsed to a Jump:\n{air}");
        assert_eq!(air.matches("Trap").count(), 0, "opt={tag}: the dead trap block should be pruned to Unreachable:\n{air}");

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "30\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// `double` is a single-block, `Let`-param, trivially small function called
/// from exactly one site: `opt::inline_calls`'s cost model inlines it there
/// unconditionally, and the subsequent fold/propagate fixpoint then
/// collapses the spliced-in `x * 2` to a literal, since the argument itself
/// was a literal.
#[test]
fn function_inlining_removes_single_call_site_overhead_and_enables_folding() {
    let src = "\
fn int double(int x):
    return x * 2

fn main():
    output(\"{double(5)}\")
";
    let (dev_bin, dev_air) = compile_src("inline_dev", src, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text");
    assert!(dev_air.contains("Call("), "Dev build (no optimizer) should still call `double`");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "10\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("inline_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(!air.contains("Call("), "opt={tag}: the single call site to `double` should have been inlined away:\n{air}");
        assert!(air.contains("ConstInt(10)"), "opt={tag}: the inlined `x * 2` should have folded to a literal:\n{air}");

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "10\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// Exercises both halves of the inlining cost model in one program: `inc`
/// (4 instructions, well under `INLINE_ALWAYS_MAX_INSTS`) is inlined at
/// *both* of its call sites regardless of call count, while `big` (25
/// instructions — a real candidate, under `INLINE_MAX_CALLEE_INSTS`, but
/// over the "always inline" threshold — with two call sites, so the
/// "exactly one call site" exemption doesn't apply either) is left as a
/// real `Call` at every opt level: duplicating a function that size twice
/// would cost more compile time and executable size than this module has
/// evidence to justify (AGENTS.md §9). `inc`'s own definition is still
/// present in the `AIR` text afterward (this pass never shrinks
/// `module.fns` — see `opt::inline_calls`'s doc comment for why that would
/// be unsafe); what must actually disappear is every *call* to it.
#[test]
fn function_inlining_cost_model_inlines_trivial_but_not_large_multi_call_functions() {
    let src = "\
fn int inc(int x):
    return x + 1

fn int big(int a, int b):
    int t1 = a + b
    int t2 = t1 * 2
    int t3 = t2 - a
    int t4 = t3 + b
    int t5 = t4 * 3
    return t5

fn main():
    output(\"{inc(1)} {inc(2)} {big(1, 2)} {big(3, 4)}\")
";
    let (dev_bin, _) = compile_src("cost_dev", src, OptLevel::Dev, false).expect("dev compile failed");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "2 3 21 45\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("cost_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert_eq!(
            air.matches("Call(").count(),
            2,
            "opt={tag}: expected only `big`'s two (too large, multiply-called) call sites left as real Calls — \
             `inc`'s two call sites should both have been inlined away:\n{air}"
        );

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "2 3 21 45\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// `a`/`b` come from calls (`get_a`/`get_b` each branch on a parameter, so
/// neither is single-block — never an `inline_calls` candidate — and the
/// returned value is genuinely not foldable), so `a * b` inside the loop can
/// only leave the loop body via real loop-invariant code motion
/// (`opt::licm_fn`), not constant folding or propagation.
#[test]
fn loop_invariant_code_motion_hoists_an_invariant_expression_out_of_the_loop() {
    let src = "\
fn int get_a(int flag):
    if(flag == 1):
        return 3
    return 0

fn int get_b(int flag):
    if(flag == 1):
        return 4
    return 0

fn main():
    int a = get_a(1)
    int b = get_b(1)
    int sum = 0
    int i = 0
    while(i < 5):
        int invariant = a * b
        sum = sum + invariant
        i = i + 1
    output(\"{sum}\")
";
    let (dev_bin, _) = compile_src("licm_dev", src, OptLevel::Dev, false).expect("dev compile failed");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "60\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("licm_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert_eq!(
            air.matches("Mul(").count(),
            1,
            "opt={tag}: expected exactly one `Mul` (the hoisted `a * b`, computed once, not once per iteration):\n{air}"
        );
        let main_fn = air.split("fn @main").nth(1).expect("expected an @main function");
        let preheader = main_fn.split("bb1:").next().expect("expected a bb0 preheader section");
        assert!(
            preheader.contains("Mul("),
            "opt={tag}: the invariant `a * b` should have been hoisted into the loop's preheader (bb0), not left in the loop body:\n{air}"
        );

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "60\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// A `while(i < 4)` loop with a literal bound, literal init, and a plain
/// `i = i + 1` step is exactly the shape `opt::unroll_fn` proves a trip
/// count for (here, 4): the back edge should disappear entirely, replaced
/// by four straight-line copies of the body chained with `Jump`.
#[test]
fn loop_unrolling_replaces_a_small_constant_trip_count_loop_with_straight_line_copies() {
    let src = "\
fn main():
    int sum = 0
    int i = 0
    while(i < 4):
        sum = sum + i
        i = i + 1
    output(\"{sum}\")
";
    let (dev_bin, dev_air) = compile_src("unroll_dev", src, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text");
    assert!(dev_air.contains("Branch {"), "Dev build (no optimizer) should still have the loop's condition branch");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "6\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("unroll_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(
            !air.contains("Branch {"),
            "opt={tag}: the loop's condition branch should be gone — the trip count (4) is provably constant:\n{air}"
        );
        assert_eq!(
            air.matches("Add(").count(),
            8,
            "opt={tag}: expected 4 unrolled copies of the body, each with its own `sum` and `i` Add:\n{air}"
        );

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "6\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// A loop that indexes an array with the (non-constant, pre-unroll) loop
/// counter lowers its own internal bounds-check `Branch` into the loop
/// body, which disqualifies `opt::unroll_fn`'s "straight-line body" shape —
/// this must be left as a real loop, not silently miscompiled or skipped.
#[test]
fn loop_unrolling_declines_a_body_with_its_own_internal_branch() {
    let src = "\
fn main():
    int[5] arr = [10, 20, 30, 40, 50]
    int sum = 0
    int i = 0
    while(i < 5):
        sum = sum + arr[i]
        i = i + 1
    output(\"{sum}\")
";
    for (tag, opt) in [("dev", OptLevel::Dev), ("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("unroll_decline_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(
            air.matches("Branch {").count() >= 1,
            "opt={tag}: a loop with its own internal (bounds-check) branch should stay a real loop (at least one live Branch), not be unrolled away:\n{air}"
        );
        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "150\n", "opt={tag}: output must be correct regardless of whether unrolling fires");
    }
}

/// Auto-vectorization is not a new `AIR` pass: `docs/CODEGEN.md` and
/// `artha-cg-llvm`'s pass-pipeline strings document that `ReleaseO2`/
/// `ReleaseO3` already run LLVM's `default<O2>`/`default<O3>` pipelines
/// (`loop-vectorize`, `slp-vectorizer` included), while `Lean`'s
/// hand-curated string (`function(mem2reg,instcombine,simplifycfg,gvn,dce)`)
/// deliberately omits them. This test confirms that claim empirically
/// rather than taking the pass-string comment on faith: it sums 16
/// genuinely runtime-unpredictable values (read one per line from stdin, so
/// no constant-folding or closed-form scalar-evolution reduction can
/// collapse the loop away, the way it does for literal or simple
/// arithmetic-sequence inputs) and inspects the emitted object code with
/// `objdump` for packed-integer SIMD instructions (`paddd`/`movdqa`, the
/// signature of a vectorized `i32` reduction loop). Skips (does not fail)
/// if `objdump` isn't on `PATH`, since this is an evidence-gathering check
/// of the LLVM backend's own behavior, not a portability requirement of
/// the compiler itself.
#[test]
fn auto_vectorization_is_present_at_o2_o3_and_absent_at_lean() {
    if Command::new("objdump").arg("--version").output().is_err() {
        eprintln!("skipping: objdump not found on PATH");
        return;
    }

    let src = "\
import artha.parse

fn int sum_array(int[16] arr):
    int sum = 0
    int i = 0
    while(i < 16):
        sum = sum + arr[i]
        i = i + 1
    return sum

fn main():
    int[16] arr = [0;16]
    int i = 0
    while(i < 16):
        str line = input(\"\")
        match(parse_i32(line)):
            case Result.Ok(v):
                arr[i] = v
            case Result.Err(_):
                arr[i] = 0
        i = i + 1
    output(\"{sum_array(arr)}\")
";
    let stdin_data: String = (1..=16).map(|n| format!("{n}\n")).collect();
    let expected_sum: i64 = (1..=16).sum();

    let has_packed_add = |bin: &PathBuf| -> bool {
        let out = Command::new("objdump").arg("-d").arg("--no-show-raw-insn").arg(bin).output().expect("objdump failed to run");
        let text = String::from_utf8_lossy(&out.stdout);
        text.contains("paddd") || text.contains("movdqa") || text.contains("movdqu")
    };

    for (tag, opt, expect_simd) in [
        ("lean", OptLevel::Lean, false),
        ("o2", OptLevel::ReleaseO2, true),
        ("o3", OptLevel::ReleaseO3, true),
    ] {
        let (bin, _) = compile_src(&format!("vectorize_{tag}"), src, opt, false).expect("compile failed");
        let mut child = Command::new(&bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("spawn failed");
        child.stdin.take().unwrap().write_all(stdin_data.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{expected_sum}\n"), "opt={tag}: output must be correct");

        let simd = has_packed_add(&bin);
        let _ = fs::remove_file(&bin);
        assert_eq!(
            simd, expect_simd,
            "opt={tag}: expected packed-SIMD instructions present={expect_simd}, found={simd}"
        );
    }
}

/// `opt::trace_nonescaping_write_only` (`dce_fn`'s escape analysis): a raw
/// pointer taken to a local, written through, but never read back and never
/// passed anywhere else, is provably write-only and non-escaping — nothing
/// could ever observe the write, so the whole chain (the `addr_of_mut`, the
/// writes through it, and the now-unread backing local) is dead code.
#[test]
fn escape_analysis_removes_a_write_only_non_escaping_raw_pointer() {
    let src = "\
fn int main():
    x = 10
    *mut i32 p = addr_of_mut(x)
    unsafe:
        *p = 99
    output(\"done\")
    return 0
";
    let (dev_bin, dev_air) = compile_src("escape_dev", src, OptLevel::Dev, true).expect("dev compile failed");
    let dev_air = dev_air.expect("expected AIR text");
    assert!(dev_air.contains("StorePtr("), "Dev build (no optimizer) should still have the raw-pointer write");
    let dev_out = Command::new(&dev_bin).output().unwrap();
    let _ = fs::remove_file(&dev_bin);
    assert!(dev_out.status.success());
    assert_eq!(String::from_utf8_lossy(&dev_out.stdout), "done\n");

    for (tag, opt) in [("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("escape_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        assert!(
            !air.contains("StorePtr(") && !air.contains("LocalAddr("),
            "opt={tag}: the write-only, non-escaping pointer and its backing local should be fully eliminated:\n{air}"
        );

        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "done\n", "opt={tag}: output must match the unoptimized build");
    }
}

/// The same shape, but the write is read back afterward (through the
/// pointer, and again through the plain local, which the compiler must
/// know is the same storage): this must **not** be touched by the escape
/// analysis above, since the read is a genuine observer of the write.
#[test]
fn escape_analysis_declines_when_the_write_is_read_back() {
    let src = "\
fn int main():
    x = 10
    *mut i32 p = addr_of_mut(x)
    unsafe:
        *p = 42
        *p += 8
    output(\"{x}\")
    return 0
";
    for (tag, opt) in [("dev", OptLevel::Dev), ("lean", OptLevel::Lean), ("o2", OptLevel::ReleaseO2), ("o3", OptLevel::ReleaseO3)] {
        let (bin, air) = compile_src(&format!("escape_decline_{tag}"), src, opt, true).expect("compile failed");
        let air = air.expect("expected AIR text");
        if !matches!(opt, OptLevel::Dev) {
            assert!(
                air.contains("LoadPtr("),
                "opt={tag}: the pointer is read back, so it must not be eliminated as write-only:\n{air}"
            );
        }
        let out = Command::new(&bin).output().unwrap();
        let _ = fs::remove_file(&bin);
        assert!(out.status.success(), "opt={tag} failed: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "50\n", "opt={tag}: output must be correct (42 + 8)");
    }
}
