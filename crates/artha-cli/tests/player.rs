use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(case: &str, source: &str, opt: &str, input: &[u8]) -> Output {
    let dir = std::env::temp_dir().join(format!("artha_player_{}_{case}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("test.artha"), source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_arthac"))
        .current_dir(&dir)
        .args([
            "test.artha",
            "--run",
            "--verbose-errors",
            "--verify-ir",
            opt,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let result = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    result
}

fn expect_success(result: Output, expected: &str) {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8(result.stdout).unwrap(), expected);
}

#[test]
fn player_matches_rust_in_dev_and_release() {
    let source = include_str!("../../../tests/run/player.artha");
    for (opt, name) in [
        ("--opt=dev", "Ada 🎮 %s".repeat(50)),
        ("--opt=o3", "A\0B".into()),
    ] {
        let mut expected = String::from("Enter player name: ");
        let (mut level, mut xp) = (1, 0);
        for reward in [25, 50, 75, 100] {
            xp += reward;
            while xp >= 100 {
                xp -= 100;
                level += 1;
                expected += &format!("Level up! Level {level}\n");
            }
        }
        expected += &format!(
            "----- Player Stats -----\nName: {name}\nLevel: {level}\nHealth: 100\nXP: {xp}/100\n"
        );
        expect_success(
            run("player", source, opt, format!("{name}\r\n").as_bytes()),
            &expected,
        );
    }
}

#[test]
fn shared_string_survives_rebinding_and_interpolation_evaluates_once() {
    let source = r#"struct Label:
    str text

fn int next(inout int n):
    n++
    return n

fn main():
    str text = input()
    Label label = Label(text: text)
    text = input("Next: ")
    int n = 0
    output("{{{label.text}}}:{next(n)}{next(n)}", text, n)
    output(input())
"#;
    expect_success(
        run("strings", source, "--opt=o3", b"one\ntwo"),
        "Next: {one}:12 two 2\n\n",
    );
}

#[test]
fn growable_int_array_reallocates_and_iteration_borrows() {
    let source = r#"fn main():
    int[] xs = []
    for i in (10):
        xs.add(i)
    int total = 0
    for x in (xs):
        if(x == 5):
            continue
        total += x
    output("{xs.length} {xs[9]} {xs.contains(3)} {total}")
    xs.clear()
    output(xs.length)
"#;
    expect_success(run("growth", source, "--opt=o3", b""), "10 9 true 40\n0\n");
}

#[test]
fn invalid_programs_have_source_diagnostics() {
    for (statement, code, loc) in [
        ("int[] xs = [1, true]", "E0308", "2:20"),
        ("str wrong = input(5)", "E0308", "2:23"),
        ("output(\"bad {  absent }\")", "E0425", "2:20"),
        ("output(\"{1 2}\")", "E0009", "2:16"),
        ("input(1, 2)", "E0061", "2:5"),
        ("str name = \"\\xff\"", "E0009", "2:16"),
        (
            "int[] xs = [1]\n    for x in (xs):\n        xs.add(x)",
            "E0384",
            "4:9",
        ),
        ("int[] xs = [1]\n    int[] ys = xs", "E0401", "3:16"),
        ("str x = input()\n    output(x.__bytes)", "E0609", "3:14"),
    ] {
        let result = run(
            "negative",
            &format!("fn main():\n    {statement}\n"),
            "--opt=dev",
            b"",
        );
        let err = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(1), "{err}");
        assert!(
            err.contains(&format!("[{code}]")) && err.contains(&format!("test.artha:{loc}\n")),
            "{statement}: {err}"
        );
        assert!(!err.contains("panicked"), "{err}");
    }
}

#[test]
fn bounds_and_utf8_are_checked_in_release() {
    for (case, source, input) in [
        (
            "bounds",
            "fn main():\n    int[] xs = [1]\n    output(xs[1])\n",
            &b""[..],
        ),
        (
            "utf8",
            "fn main():\n    output(input())\n",
            &b"\xed\xa0\x80\n"[..],
        ),
    ] {
        let result = run(case, source, "--opt=o3", input);
        // The CLI returns 1 when the native child aborts. No compiler error.
        assert_eq!(result.status.code(), Some(1));
        assert!(
            result.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn owned_replacements_release_previous_values_before_scope_exit() {
    let source = r#"struct Item:
    int n
    fn drop(inout self):
        output("drop", self.n)

struct Holder:
    Item item
    fn replace(inout self):
        self.item = Item(n: 2)

fn replace(inout Item item):
    item = Item(n: 4)

fn main():
    Holder holder = Holder(item: Item(n: 1))
    holder.replace()
    Item other = Item(n: 3)
    replace(other)
    output("done")
"#;
    expect_success(
        run("replace", source, "--opt=o3", b""),
        "drop 1\ndrop 3\ndone\ndrop 4\ndrop 2\n",
    );
}

#[test]
fn cannot_move_from_a_borrowed_parameter_or_out_of_an_owned_field() {
    let source = r#"struct Tag:
    str text
fn str wrong(Tag tag):
    return move tag.text
fn str borrowed(str x):
    return move x
fn main():
    output("test")
"#;
    let result = run("move", source, "--opt=dev", b"");
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert_eq!(stderr.matches("[E0401]").count(), 2, "{stderr}");
    assert!(
        stderr.contains("test.artha:4:21") && stderr.contains("test.artha:6:17"),
        "{stderr}"
    );
}
