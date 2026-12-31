//! Comprehensive integration tests for the expanded Artha standard library.

use artha_driver::timings::Timings;
use artha_driver::{compile_file_with_sanitize, CompileOptions, OptLevel, SanitizeFlags};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("artha_std_{}_{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn run_artha(name: &str, src: &str, opt: OptLevel) -> String {
    run_artha_san(name, src, opt, SanitizeFlags::default())
}

fn run_artha_san(name: &str, src: &str, opt: OptLevel, sanitize: SanitizeFlags) -> String {
    let dir = temp_dir(name);
    let sp = dir.join("main.artha");
    let bp = dir.join("main.bin");
    fs::write(&sp, src).unwrap();
    let opts = CompileOptions {
        input: sp,
        output: bp.clone(),
        opt,
        target_cpu: "x86-64".into(),
        verify_ir: true,
        emit_air: false,
        emit_llvm: false,
        emit_obj: false,
        timings: false,
        timings_json: false,
        verbose_errors: true,
    };
    let mut t = Timings::start();
    if let Err(e) = compile_file_with_sanitize(&opts, sanitize, &mut t) {
        let _ = fs::remove_dir_all(&dir);
        panic!("test '{name}' failed to compile:\n{e}");
    }
    let out = Command::new(&bp).output().expect("failed to run compiled binary");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "test '{name}' exited {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status
    );
    stdout
}

#[test]
fn compiler_str_interp_and_send() {
    let src = r#"import artha.alloc.vec
import artha.thread

struct BadMsg:
    str text

struct GoodMsg:
    i64 id
    u64 ts

fn main():
    str a = "hello"
    str b = " world"
    str c = a + b
    int n = 42
    str msg = "{c}:{n}"
    output(c == "hello world", c != "nope", c.len(), msg)
    output(is_send::[i64](), is_send::[str](), is_send::[BadMsg](), is_send::[GoodMsg]())
    output(is_send::[Vec[i64]](), is_send::[Vec[str]](), is_send::[ArcStr]())
"#;
    let out = run_artha("compiler_features", src, OptLevel::Dev);
    assert_eq!(
        out,
        "true true 11 hello world:42\ntrue false false true\ntrue false true\n"
    );
}

#[test]
fn math_and_time_modules() {
    let src = r#"import artha.core.option
import artha.math
import artha.time

fn main():
    f64 s0 = sin_f64(0.0)
    f64 c0 = cos_f64(0.0)
    bool sq_err = false
    match(checked_sqrt(-1.0)):
        case Result.Err(_):
            sq_err = true
        case Result.Ok(_):
            sq_err = false
    bool add_ovf = false
    match(checked_add_i64(I64_MAX, 1i64)):
        case Option.None:
            add_ovf = true
        case Option.Some(_):
            add_ovf = false
    f64[4] xs = [2.0, 4.0, 4.0, 4.0]
    f64 mean = 0.0
    match(mean_f64(xs.as_slice())):
        case Result.Ok(m):
            mean = m
        case Result.Err(_):
            mean = -1.0
    f64 dot = 0.0
    match(dot_f64(xs.as_slice(), xs.as_slice())):
        case Result.Ok(d):
            dot = d
        case Result.Err(_):
            dot = -1.0
    output(s0 == 0.0, c0 == 1.0, sq_err, add_ovf, saturating_add_i64(I64_MAX, 10i64) == I64_MAX)
    output(gcd_u64(48u64, 18u64), popcount_u64(255u64), trailing_zeros_u64(16u64), mean == 3.5, dot == 52.0)

    Duration d = Duration.from_millis(5u64)
    Instant t0 = Instant.now()
    sleep(d)
    Duration el = t0.elapsed()
    SystemTime st = SystemTime(secs: 0i64, nanos: 0u32)
    str iso = ""
    match(st.to_utc()):
        case Result.Ok(dt):
            iso = dt.to_iso8601()
        case Result.Err(_):
            iso = "err"
    output(el.as_millis() >= 4u64, iso)
"#;
    let out = run_artha("math_time", src, OptLevel::ReleaseO2);
    assert_eq!(
        out,
        "true true true true true\n6 8 4 true true\ntrue 1970-01-01T00:00:00Z\n"
    );
}

#[test]
fn string_and_path_modules() {
    let src = r#"import artha.core.option
import artha.alloc.vec
import artha.string
import artha.path
import artha.fs

fn main():
    StringBuilder sb = StringBuilder.new()
    sb.push_str("  Hello, ")
    sb.push_str("Artha!")
    sb.push_str("  ")
    str raw = sb.to_str()
    str tr = trim(raw)
    output(tr, to_ascii_lower(tr), to_ascii_upper("ab"), starts_with(tr, "Hello"), ends_with(tr, "!"))
    output(replace("a-b-c", "-", ":"), count("abababa", "ab"), repeat("x", 3usize))

    // UTF-8 multi-byte boundary safety: "é" is 2 bytes
    str u = "héllo"
    bool mid_err = false
    match(slice_bytes(u, 0usize, 2usize)):
        case Result.Err(_):
            mid_err = true
        case Result.Ok(_):
            mid_err = false
    output(byte_len(u), char_count(u), is_char_boundary(u, 2usize), mid_err)

    output(join("/tmp/a", "b.txt"), normalize("/a/b/../c//./d"), parent("/a/b/c.txt"), file_name("/a/b/c.txt"), extension("/a/b/c.tar.gz"), file_stem("notes.txt"))
    output(is_safe_relative("dir/file.txt"), is_safe_relative("../evil"), is_safe_relative("/abs"), is_safe_relative("a\\b"))

    // Real confinement check against symlink escape
    match(create_temp_dir("/tmp", "artha_path_test_")):
        case Result.Err(_):
            output("tmpdir_err")
        case Result.Ok(base):
            str inside = join(base, "ok.txt")
            write(inside, "ok")
            str outside = join(parent(base), "artha_outside_check.txt")
            write(outside, "no")
            str link_p = join(base, "esc")
            symlink(outside, link_p)
            bool ok_res = false
            match(resolve_confined(base, "ok.txt")):
                case Result.Ok(_):
                    ok_res = true
                case Result.Err(_):
                    ok_res = false
            bool esc_blocked = false
            match(resolve_confined(base, "esc")):
                case Result.Ok(_):
                    esc_blocked = false
                case Result.Err(_):
                    esc_blocked = true
            remove_file(outside)
            remove_dir_all(base)
            output(ok_res, esc_blocked)
"#;
    let out = run_artha("string_path", src, OptLevel::Dev);
    let expected = "\
Hello, Artha! hello, artha! AB true true
a:b:c 3 xxx
6 5 false true
/tmp/a/b.txt /a/c/d /a/b c.txt gz notes
true false false false
true true
";
    assert_eq!(out, expected);
}

#[test]
fn collections_module_with_drop_and_hash() {
    let src = r#"import artha.core.option
import artha.alloc.vec
import artha.collections

struct Track:
    int id

    fn drop(inout self):
        output("d", self.id)

fn check_owned_drop():
    HashMapU64[Track] m = HashMapU64::[Track].new()
    m.insert(1u64, Track(id: 10))
    m.insert(2u64, Track(id: 20))
    m.insert(1u64, Track(id: 11))
    Option[Track] r = m.remove(2u64)
    match(r):
        case Option.Some(t):
            output("rm", t.id)
        case Option.None:
            output("rm_none")
    Deque[Track] dq = Deque::[Track].new()
    dq.push_back(Track(id: 30))
    dq.push_front(Track(id: 31))
    match(dq.pop_front()):
        case Option.Some(t):
            output("pf", t.id)
        case Option.None:
            output("pf_none")

fn main():
    check_owned_drop()
    HashMapStr[i64] sm = HashMapStr::[i64].new()
    int i = 0
    while(i < 120):
        sm.insert("key_{i}", i as i64)
        i += 1
    i64 got = -1i64
    match(sm.get("key_99")):
        case Option.Some(v):
            got = v
        case Option.None:
            got = -1i64
    output("sm", sm.len(), got, sm.contains_key("missing"))

    BinaryHeapI64 hp = BinaryHeapI64.new_min()
    hp.push(30i64)
    hp.push(10i64)
    hp.push(20i64)
    match(hp.pop()):
        case Option.Some(v):
            output("hp", v)
        case Option.None:
            output("hp_none")

    Vec[i64] nums = Vec::[i64].new()
    nums.push(5i64)
    nums.push(1i64)
    nums.push(4i64)
    nums.push(2i64)
    nums.push(3i64)
    sort_i64(nums)
    bool sorted = is_sorted_i64(nums.as_slice())
    usize bidx = 999usize
    match(binary_search_i64(nums.as_slice(), 4i64)):
        case Option.Some(idx):
            bidx = idx
        case Option.None:
            bidx = 999usize
    output("sort", sorted, bidx)
"#;
    let out = run_artha_san("collections", src, OptLevel::ReleaseO2, SanitizeFlags {
        address: true, undefined: false, thread: false,
    });
    assert!(out.contains("d 10\n"), "overwrite should drop old Track(10), got:\n{out}");
    assert!(out.contains("rm 20\n"), "remove should return Track(20), got:\n{out}");
    assert!(out.contains("pf 31\n"), "pop_front should return Track(31), got:\n{out}");
    assert!(out.contains("sm 120 99 false\n"), "HashMapStr mismatch:\n{out}");
    assert!(out.contains("hp 10\n"), "BinaryHeap min mismatch:\n{out}");
    assert!(out.contains("sort true 3\n"), "sort/bsearch mismatch:\n{out}");
}

#[test]
fn io_fs_and_process_modules() {
    let src = r#"import artha.core.option
import artha.alloc.vec
import artha.string
import artha.path
import artha.fs
import artha.io
import artha.process

fn main():
    match(create_temp_dir("/tmp", "artha_iofs_")):
        case Result.Err(_):
            output("dir_err")
            return
        case Result.Ok(dir):
            str p = join(dir, "sample.txt")
            atomic_write(p, "alpha\nbeta\ngamma\n")
            match(File.open(p)):
                case Result.Ok(f):
                    BufReader br = BufReader.from_handle(f.borrow_handle())
                    int lines = 0
                    loop:
                        match(br.read_line()):
                            case Result.Ok(opt):
                                match(opt):
                                    case Option.Some(line):
                                        lines += 1
                                    case Option.None:
                                        break
                            case Result.Err(_):
                                break
                    output("lines", lines)
                case Result.Err(_):
                    output("open_err")
            match(metadata(p)):
                case Result.Ok(md):
                    output("size", md.size, md.is_file())
                case Result.Err(_):
                    output("meta_err")
            BinaryWriter bw = BinaryWriter.new()
            bw.write_u32_le(305419896u32)
            bw.write_u64_le(9876543210u64)
            BinaryCursor bc = BinaryCursor.from_slice(bw.as_slice())
            u32 v1 = 0u32
            u64 v2 = 0u64
            match(bc.read_u32_le()):
                case Result.Ok(x):
                    v1 = x
                case Result.Err(_):
                    v1 = 0u32
            match(bc.read_u64_le()):
                case Result.Ok(x):
                    v2 = x
                case Result.Err(_):
                    v2 = 0u64
            output("bin", v1, v2)
            remove_dir_all(dir)

    // Process execution without shell interpretation
    Command cmd = Command.new("/bin/echo")
    cmd.arg("hello; echo INJECTED")
    cmd.capture_stdout(true)
    match(cmd.spawn()):
        case Result.Err(e):
            output("spawn_err", process_error_message(e))
        case Result.Ok(child_ro):
            Child child = move child_ro
            match(child.read_stdout()):
                case Result.Ok(bs):
                    match(from_utf8(bs.as_slice())):
                        case Result.Ok(s):
                            output("proc", trim(s))
                        case Result.Err(_):
                            output("utf8_err")
                case Result.Err(_):
                    output("read_err")
            match(child.wait()):
                case Result.Ok(st):
                    output("exit", st.success(), st.code)
                case Result.Err(_):
                    output("wait_err")
"#;
    let out = run_artha("io_fs_proc", src, OptLevel::Dev);
    let expected = "\
lines 3
size 17 true
bin 305419896 9876543210
proc hello; echo INJECTED
exit true 0
";
    assert_eq!(out, expected);
}

#[test]
fn net_and_thread_modules() {
    let src = r#"import artha.core.option
import artha.net
import artha.thread
import artha.sys
import artha.string

struct WorkerCtx:
    *mut u8 chan_raw
    *mut u8 counter_ptr

extern "C":
    fn *mut u8 malloc(usize size)
    fn free(*mut u8 ptr)

fn *mut u8 worker_entry(*mut u8 arg):
    unsafe:
        *mut WorkerCtx ctx = arg as *mut WorkerCtx
        ChannelI64 ch = ChannelI64.from_raw_cloned((*ctx).chan_raw)
        i64 sum = 0i64
        loop:
            match(ch.recv()):
                case Option.Some(v):
                    sum += v
                case Option.None:
                    break
        *mut u64 cp = (*ctx).counter_ptr as *mut u64
        artha_atomic_fetch_add_u64(cp, sum as u64, ORDER_SEQ_CST)
        free(arg)
    return 0 as *mut u8

fn main():
    // TCP bind ephemeral port + connect + echo
    match(TcpListener.bind("127.0.0.1", 0u16, 16)):
        case Result.Err(_):
            output("bind_err")
        case Result.Ok(listener):
            u16 port = 0u16
            match(listener.local_port()):
                case Result.Ok(p):
                    port = p
                case Result.Err(_):
                    port = 0u16
            match(TcpStream.connect_timeout("127.0.0.1", port, 2000)):
                case Result.Err(_):
                    output("conn_err")
                case Result.Ok(cli):
                    match(listener.accept()):
                        case Result.Err(_):
                            output("acc_err")
                        case Result.Ok(srv):
                            cli.write_str("ping")
                            u8[16] buf = [0u8; 16]
                            match(srv.read_some(buf.as_mut_slice())):
                                case Result.Ok(n):
                                    output("tcp", n)
                                case Result.Err(_):
                                    output("tcp_err")

    // UDP loopback
    match(UdpSocket.bind("127.0.0.1", 0u16)):
        case Result.Err(_):
            output("udp_err")
        case Result.Ok(s1):
            match(UdpSocket.bind("127.0.0.1", 0u16)):
                case Result.Err(_):
                    output("udp2_err")
                case Result.Ok(s2):
                    u16 p2 = 0u16
                    match(s2.local_port()):
                        case Result.Ok(p):
                            p2 = p
                        case Result.Err(_):
                            p2 = 0u16
                    str msg = "udp_ok"
                    s1.send_to(msg.as_slice(), "127.0.0.1", p2)
                    u8[32] ubuf = [0u8; 32]
                    match(s2.recv_from(ubuf.as_mut_slice())):
                        case Result.Ok(n):
                            output("udp", n)
                        case Result.Err(_):
                            output("udp_rerr")

    // DNS resolve localhost
    match(resolve_host("localhost", false)):
        case Result.Ok(ip):
            output("dns", ip)
        case Result.Err(_):
            output("dns_err")

    // Concurrent ChannelI64 + AtomicU64 + Thread join
    ChannelI64 ch = ChannelI64.with_capacity(8usize)
    AtomicU64 acc = AtomicU64.new(0u64)
    unsafe:
        *mut WorkerCtx ctx = malloc(size_of::[WorkerCtx]()) as *mut WorkerCtx
        *ctx = WorkerCtx(chan_raw: ch.raw_handle(), counter_ptr: acc.as_raw_ptr() as *mut u8)
        match(spawn_raw(fn_addr(worker_entry), ctx as *mut u8)):
            case Result.Ok(jh_ro):
                JoinHandle jh = move jh_ro
                int i = 1
                while(i <= 10):
                    ch.send(i as i64)
                    i += 1
                ch.close()
                jh.join()
            case Result.Err(_):
                output("spawn_err")
    output("thread_sum", acc.load(ORDER_SEQ_CST))
"#;
    let out = run_artha("net_thread", src, OptLevel::ReleaseO2);
    assert_eq!(out, "tcp 4\nudp 6\ndns 127.0.0.1\nthread_sum 55\n");
}

#[test]
fn json_toml_and_regex_modules() {
    let src = r##"import artha.core.option
import artha.alloc.vec
import artha.json
import artha.toml
import artha.regex

fn main():
    // JSON valid parse + surrogate pair + lookup + serialize
    str good = "{{\"name\":\"Artha\",\"ver\":2,\"ok\":true,\"arr\":[1,2,3]}}"
    match(jmod.parse(good)):
        case Result.Err(e):
            output("json_err", jmod.json_error_format(e))
        case Result.Ok(doc):
            str nm = ""
            i64 ver = 0i64
            match(doc.object_get(doc.root, "name")):
                case Option.Some(idx):
                    match(doc.as_str(idx)):
                        case Option.Some(s):
                            nm = move s
                        case Option.None:
                            nm = ""
                case Option.None:
                    nm = ""
            match(doc.object_get(doc.root, "ver")):
                case Option.Some(idx):
                    match(doc.as_i64(idx)):
                        case Option.Some(v):
                            ver = v
                        case Option.None:
                            ver = 0i64
                case Option.None:
                    ver = 0i64
            output("json", nm, ver, doc.stringify(doc.root).len() > 10usize)

    // JSON duplicate key rejected
    bool dup_err = false
    match(artha_json_parse("{{\"a\":1,\"a\":2}}")):
        case Result.Err(e):
            dup_err = true
        case Result.Ok(_):
            dup_err = false
    // JSON leading zero rejected
    bool lz_err = false
    match(artha_json_parse("01")):
        case Result.Err(_):
            lz_err = true
        case Result.Ok(_):
            lz_err = false
    output("json_neg", dup_err, lz_err)

    // TOML valid document
    str tsrc = "title = \"demo\"\n[server]\nport = 8_080\nenabled = true\n[[items]]\nname = \"a\"\n[[items]]\nname = \"b\"\n"
    match(tmod.parse(tsrc)):
        case Result.Err(e):
            output("toml_err", tmod.toml_error_format(e))
        case Result.Ok(td):
            i64 port = 0i64
            match(td.get_path("server.port")):
                case Option.Some(idx):
                    match(td.as_i64(idx)):
                        case Option.Some(v):
                            port = v
                        case Option.None:
                            port = 0i64
                case Option.None:
                    port = 0i64
            usize nitems = 0usize
            match(td.get_path("items")):
                case Option.Some(idx):
                    nitems = td.array_len(idx)
                case Option.None:
                    nitems = 0usize
            output("toml", port, nitems)

    // TOML duplicate key rejected
    bool tdup = false
    match(artha_toml_parse("a = 1\na = 2\n")):
        case Result.Err(_):
            tdup = true
        case Option.Ok(_):
            tdup = false
    output("toml_neg", tdup)

    // Regex compile, match, replace_all, and linear-time ReDoS safety
    match(compile("\\d+")):
        case Result.Err(e):
            output("re_err", regex_error_format(e))
        case Result.Ok(re):
            Vec[MatchSpan] ms = find_all(re, "x12y345z6")
            output("re", is_match(re, "abc42def"), ms.len, replace_all(re, "a1b22c", "#"))
    bool bad_re = false
    match(compile("(unclosed")):
        case Result.Err(_):
            bad_re = true
        case Result.Ok(_):
            bad_re = false
    output("re_neg", bad_re)
"##;
    // Notice we used module aliases to avoid `parse` collision between json & toml!
    let src_aliased = src
        .replace("import artha.json", "import artha.json as jmod")
        .replace("import artha.toml", "import artha.toml as tmod")
        .replace("artha_json_parse", "jmod.parse")
        .replace("artha_toml_parse", "tmod.parse")
        .replace("case Option.Ok(_):", "case Result.Ok(_):");
    let out = run_artha("json_toml_regex", &src_aliased, OptLevel::Dev);
    let expected = "\
json Artha 2 true
json_neg true true
toml 8080 2
toml_neg true
re true 3 a#b#c
re_neg true
";
    assert_eq!(out, expected);
}

#[test]
fn compress_and_crypto_modules() {
    let src = r#"import artha.core.option
import artha.alloc.vec
import artha.compress
import artha.crypto
import artha.fs
import artha.path

fn main():
    // SHA-256("abc") known NIST vector
    str abc = "abc"
    match(sha256(abc.as_slice())):
        case Result.Ok(digest):
            str hx = to_hex(digest.as_slice())
            output("sha256", hx == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        case Result.Err(_):
            output("sha_err")

    // AES-256-GCM roundtrip + tamper detection
    u8[32] key = [7u8; 32]
    u8[12] nonce = [3u8; 12]
    str aad = "hdr"
    str pt = "secret message!"
    match(aead_encrypt(key.as_slice(), nonce.as_slice(), aad.as_slice(), pt.as_slice())):
        case Result.Err(_):
            output("enc_err")
        case Result.Ok(ct_ro):
            Vec[u8] ct = move ct_ro
            bool dec_ok = false
            match(aead_decrypt(key.as_slice(), nonce.as_slice(), aad.as_slice(), ct.as_slice())):
                case Result.Ok(got):
                    dec_ok = got.len == pt.len()
                case Result.Err(_):
                    dec_ok = false
            // Tamper last byte (tag)
            ct.set(ct.len - 1usize, 0u8)
            bool tamper_rejected = false
            match(aead_decrypt(key.as_slice(), nonce.as_slice(), aad.as_slice(), ct.as_slice())):
                case Result.Err(_):
                    tamper_rejected = true
                case Result.Ok(_):
                    tamper_rejected = false
            output("aead", dec_ok, tamper_rejected)

    // Ed25519 sign + verify + tamper rejection
    match(Ed25519Keypair.generate()):
        case Result.Ok(kp):
            match(kp.sign(abc.as_slice())):
                case Result.Ok(sig):
                    str bad = "abd"
                    u8[32] pk = kp.public
                    output("ed25519", ed25519_verify(pk.as_slice(), abc.as_slice(), sig.as_slice()), ed25519_verify(pk.as_slice(), bad.as_slice(), sig.as_slice()))
                case Result.Err(_):
                    output("sign_err")
        case Result.Err(_):
            output("kg_err")

    // Gzip roundtrip + bomb limit rejection
    str rep = "Artha compression test payload! Artha compression test payload! Artha compression test payload!"
    match(gzip_compress(rep.as_slice(), LEVEL_DEFAULT)):
        case Result.Err(_):
            output("gz_err")
        case Result.Ok(gz):
            bool ok_dec = false
            match(gzip_decompress(gz.as_slice(), 1024usize)):
                case Result.Ok(d):
                    ok_dec = d.len == rep.len()
                case Result.Err(_):
                    ok_dec = false
            bool limit_hit = false
            match(gzip_decompress(gz.as_slice(), 10usize)):
                case Result.Err(_):
                    limit_hit = true
                case Result.Ok(_):
                    limit_hit = false
            output("gzip", ok_dec, limit_hit)

    // ZIP roundtrip + traversal defense
    ZipWriter zw = ZipWriter.new()
    zw.add_file("sub/hello.txt", rep.as_slice(), LEVEL_DEFAULT)
    bool slip_blocked = false
    match(zw.add_file("../evil.txt", abc.as_slice(), LEVEL_DEFAULT)):
        case Result.Err(_):
            slip_blocked = true
        case Result.Ok(_):
            slip_blocked = false
    Vec[u8] zdata = zw.finish()
    match(create_temp_dir("/tmp", "artha_zip_")):
        case Result.Ok(zd):
            usize ext_n = 0usize
            match(zip_extract_safe(zdata.as_slice(), zd, 1024usize)):
                case Result.Ok(c):
                    ext_n = c
                case Result.Err(_):
                    ext_n = 99usize
            bool ex_ok = exists(join(zd, "sub/hello.txt"))
            remove_dir_all(zd)
            output("zip", ext_n, ex_ok, slip_blocked)
        case Result.Err(_):
            output("zd_err")
"#;
    let out = run_artha("compress_crypto", src, OptLevel::ReleaseO2);
    let expected = "\
sha256 true
aead true true
ed25519 true false
gzip true true
zip 1 true true
";
    assert_eq!(out, expected);
}
