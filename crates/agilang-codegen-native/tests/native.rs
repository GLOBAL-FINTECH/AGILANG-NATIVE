//! Builds programs with the native backend and runs them. No C compiler or
//! linker takes part.

use agilang_codegen_native::{compile, compile_with, Target};
use agilang_source::SourceFile;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn build(name: &str, text: &str, target: Target) -> Result<Vec<u8>, String> {
    let source = SourceFile::new(name, text);
    let render = |errors: Vec<agilang_diagnostics::Diagnostic>| {
        let lines: Vec<String> = errors.iter().map(|e| e.render(&source)).collect();
        lines.join("\n")
    };
    let hir = agilang_compiler::hir(&source).map_err(render)?;
    compile(&hir, target).map_err(render)
}

struct Program {
    folder: PathBuf,
    path: PathBuf,
}

impl Program {
    /// None on systems the backend does not support yet.
    fn new(name: &str, text: &str) -> Option<Self> {
        // macOS programs are checked by their own probes in CI until
        // threads and sockets are there.
        let target = Target::host().filter(|t| t.to_string() != "aarch64-macos")?;
        let bytes = build(name, text, target).unwrap_or_else(|e| panic!("{e}"));
        let folder = std::env::temp_dir().join(format!("agi-native-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("program{}", target.executable_suffix()));
        std::fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Some(Self { folder, path })
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        // Tests run in parallel: a child that another test starts while
        // this file is still open for writing inherits that descriptor, and
        // Linux then refuses to run the file ("text file busy") until the
        // child has started its own program. Try again shortly.
        let mut tries = 0;
        let mut child = loop {
            let started = Command::new(&self.path)
                .args(args)
                .current_dir(&self.folder)
                .env("AGI_TEST_NUMBER", "-42")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            match started {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                other => break other.unwrap(),
            }
        };
        child.stdin.take().unwrap().write_all(input.as_bytes()).ok();
        child.wait_with_output().unwrap()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.folder).ok();
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[track_caller]
fn expect(name: &str, source: &str, output: &str) {
    if let Some(program) = Program::new(name, source) {
        let result = program.run(&[], "");
        assert_eq!(text(&result.stderr), "");
        assert_eq!(text(&result.stdout), output);
        assert!(result.status.success(), "{:?}", result.status);
    }
}

#[track_caller]
fn expect_failure(name: &str, source: &str, message: &str) {
    if let Some(program) = Program::new(name, source) {
        let result = program.run(&[], "");
        assert_eq!(text(&result.stderr), message);
        assert_eq!(result.status.code(), Some(2));
    }
}

/// These examples check their own results and return non-zero on a mistake.
#[test]
fn self_checking_examples_pass() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native");
    for name in [
        "ami_regression",
        "arrays",
        "bootstrap-features",
        "bootstrap-tests",
        "buffer_probe",
        "c_files_probe",
        "classes_probe",
        "collections_probe",
        "emv_pos",
        "errors_probe",
        "generators_probe",
        "http_probe",
        "cpu_probe",
        "crypto_probe",
        "tls_probe",
        "security_probe",
        "language_probe",
        "modules_probe",
        "objects_probe",
        "tasks_async_probe",
        "hello",
        "hello-native",
        "list_lifetime",
        "native_io",
        "net_probe",
        "pointers_probe",
        "ranged_io_probe",
        "runtime_lifetime",
        "scan_probe",
        "scanf_probe",
        "sdk_names",
        "sleep_probe",
        "small_numbers_probe",
        "special_math_probe",
        "tasks_probe",
        "text_owned",
        "tokenizer_numbers",
        "types_probe",
        "unary-and-loops",
        "verify_probe",
    ] {
        let source = std::fs::read_to_string(examples.join(format!("{name}.agi"))).unwrap();
        if let Some(program) = Program::new(name, &source) {
            let result = program.run(&["scratch.bin"], "");
            assert!(
                result.status.success(),
                "{name}: {:?}\n{}{}",
                result.status,
                text(&result.stdout),
                text(&result.stderr)
            );
        }
    }
}

#[test]
fn every_target_builds_and_has_its_file_format() {
    let source = "fn main() -> i32:\n    print(\"hi\", sin(1.0), arg_count(), env(\"A\", \"b\"))\n    sleep_ms(1)\n    return 0\n";
    for (target, magic, machine) in [
        ("x86_64-linux", &b"\x7FELF"[..], (18, 62)),
        ("aarch64-linux", &b"\x7FELF"[..], (18, 183)),
        ("x86_64-windows", &b"MZ"[..], (0x44, 0x64)),
    ] {
        let bytes = build("target", source, target.parse().unwrap()).unwrap();
        assert!(bytes.starts_with(magic), "{target}");
        assert_eq!(bytes[machine.0], machine.1, "{target}");
        assert!(bytes.len() < 512 * 1024, "{target}: {} bytes", bytes.len());
    }
}

#[test]
fn decimals_print_with_17_significant_digits() {
    expect(
        "decimals",
        "fn main() -> i32:\n    print(0.1 + 0.2, 1.0 / 3.0, 100.0, 1e16, 1e17, 1e-5, 0.0001, 5e-324, 1.7976931348623157e308, 123456789.125)\n    let big: f64 = 1e300\n    print(big * big, -9223372036854775807 - 1, 9223372036854775807)\n    return 0\n",
        "0.30000000000000004\n0.33333333333333331\n100\n10000000000000000\n1e+17\n1.0000000000000001e-05\n0.0001\n4.9406564584124654e-324\n1.7976931348623157e+308\n123456789.125\ninf\n-9223372036854775808\n9223372036854775807\n",
    );
}

#[test]
fn structs_and_lists_have_value_semantics() {
    expect(
        "values",
        "struct Box:\n    n: i64\n    xs: array\n    name: string\n\nfn change(b: Box) -> i64:\n    b.n = 9\n    append(b.xs, 5.0)\n    return len(b.xs)\n\nfn make(n: i64) -> Box:\n    return {n: n, xs: [1.0, 2.0], name: \"box \" + n.to_string()}\n\nfn main() -> i32:\n    let a: Box = make(3)\n    let b: Box = a\n    b.n = 4\n    print(change(a), a.n, len(a.xs), b.n, a.name)\n    let m = [[1.0], [2.0, 3.0]]\n    for i, row in m:\n        print(i, sum(row), len(row))\n    return 0\n",
        "3\n3\n2\n4\nbox 3\n0\n1\n1\n1\n5\n2\n",
    );
}

#[test]
fn large_text_and_many_temporaries_are_released() {
    expect(
        "memory",
        "fn piece(i: i64) -> i64:\n    let s: string = \"\"\n    let k: i64 = 0\n    while k < 50:\n        s = s + \"0123456789\" + i.to_string()\n        k += 1\n    let xs: array = list_new(200000, 1.0)\n    return str_len_bytes(s) + len(xs)\n\nfn main() -> i32:\n    let i: i64 = 0\n    let total: i64 = 0\n    while i < 3000:\n        total += piece(i % 10)\n        i += 1\n    print(total)\n    return 0\n",
        "601650000\n",
    );
}

#[test]
fn mathematics_agrees_with_reference_values() {
    let Some(program) = Program::new(
        "math",
        "fn show(x: f64, y: f64) -> void:\n    print(exp(x), ln(abs(x)), log2(abs(x)), log10(abs(x)), sin(x), cos(x), tan(x), atan(x), cbrt(x), pow(abs(x), y), atan2(y, x), hypot(x, y))\n\nfn main() -> i32:\n    for x in [0.3, -0.7, 1.0, 2.5, -13.75, 100.0, 650.5, 0.000001, 1000000.0, 31415926.5, 1e22]:\n        show(x, 1.7)\n        show(x, -3.1)\n    return 0\n",
    ) else {
        return;
    };
    let result = program.run(&[], "");
    let mut lines = text(&result.stdout).lines();
    for x in [
        0.3, -0.7, 1.0, 2.5, -13.75, 100.0, 650.5, 0.000001, 1000000.0, 31415926.5, 1e22f64,
    ] {
        for y in [1.7, -3.1f64] {
            let size = x.abs();
            for (name, wanted) in [
                ("exp", x.exp()),
                ("ln", size.ln()),
                ("log2", size.log2()),
                ("log10", size.log10()),
                ("sin", x.sin()),
                ("cos", x.cos()),
                ("tan", x.tan()),
                ("atan", x.atan()),
                ("cbrt", x.cbrt()),
                ("pow", size.powf(y)),
                ("atan2", y.atan2(x)),
                ("hypot", x.hypot(y)),
            ] {
                let got: f64 = lines.next().unwrap().parse().unwrap();
                let close = got == wanted || ((got - wanted) / wanted).abs() < 1e-15;
                assert!(close, "{name}({x}, {y}) gave {got:e}, not {wanted:e}");
            }
        }
    }
}

#[test]
fn mistakes_stop_the_program_with_a_message() {
    let cases = [
        (
            "index",
            "let a = [1.0]\n    print(a[z])",
            "array index out of bounds",
        ),
        (
            "negative",
            "let a = [1.0]\n    a[-z] = 2.0",
            "array index out of bounds",
        ),
        ("divide", "print(5 / (z - 1))", "division by zero"),
        ("remainder", "print(5 % (z - 1))", "remainder by zero"),
        (
            "shift",
            "print(5 << (z + 63))",
            "shift count 64 outside 0..63",
        ),
        (
            "range",
            "print(to_i64(1e30 * to_f64(z)))",
            "to_i64: value outside i64 range",
        ),
    ];
    for (name, body, message) in cases {
        expect_failure(
            name,
            &format!("fn main() -> i32:\n    let z: i64 = arg_count()\n    {body}\n    return 0\n"),
            &format!("AGILANG native error: {message}\n"),
        );
    }
}

#[test]
fn arguments_environment_and_input_reach_the_program() {
    let Some(program) = Program::new(
        "input",
        "fn main() -> i32:\n    print(arg_count(), arg(1), arg(2), arg(3), env_int(\"AGI_TEST_NUMBER\", 1), env(\"AGI_TEST_MISSING\", \"none\"))\n    while true:\n        let line: string = read_line()\n        if stdin_eof():\n            break\n        print(\"<\" + line + \">\")\n    return 7\n",
    ) else {
        return;
    };
    let result = program.run(&["a b", "q\"x\\", "é🙂"], "one\r\n\nlast é");
    assert_eq!(
        text(&result.stdout),
        "4\na b\nq\"x\\\né🙂\n-42\nnone\n<one>\n<>\n<last é>\n"
    );
    assert_eq!(result.status.code(), Some(7));
}

#[test]
fn unsupported_features_are_all_reported_by_name() {
    let error = build(
        "unsupported",
        "fn main() -> i32:\n    let h: string = json_encode(\"x\")\n    print(h)\n    print(hw_read8(4096))\n    return 0\n",
        "x86_64-linux".parse().unwrap(),
    )
    .unwrap_err();
    assert!(
        error.contains("does not support `json_encode` yet"),
        "{error}"
    );
    assert!(
        error.contains("`hw_read8` works only in kernels"),
        "{error}"
    );
}

const KERNEL: &str = "fn kernel_main() -> void:\n    print(\"started\")\n    hw_stop()\n\nfn kernel_interrupt(frame: i64) -> i64:\n    hw_out8(0x20, 0x20)\n    return frame\n\nfn kernel_task_exit(code: i64) -> void:\n    hw_stop()\n\nfn kernel_print(text: i64) -> void:\n    let at: i64 = text\n    while hw_read8(at) != 0:\n        hw_out8(0x3F8, hw_read8(at))\n        at += 1\n\nfn kernel_abort(code: i64) -> void:\n    hw_stop()\n\nfn kernel_sleep(ms: i64) -> void:\n    hw_wait()\n\nfn kernel_uptime_ms() -> i64:\n    return hw_read64(0x200100)\n";

fn word(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

#[test]
fn a_kernel_is_a_multiboot_image_with_its_programs_inside() {
    let program = build(
        "hello",
        "fn main() -> i32:\n    print(\"from a program\", floor(2.5))\n    return 0\n",
        "x86_64-agi".parse().unwrap(),
    )
    .unwrap();
    assert!(program.starts_with(b"AGIAPP1\0"));
    let source = SourceFile::new("kernel", KERNEL);
    let hir = agilang_compiler::hir(&source).unwrap();
    let target = "x86_64-kernel".parse().unwrap();
    let kernel = compile_with(&hir, target, &[("hello".into(), program.clone())]).unwrap();
    // The loader looks for the header in the first 8 KiB, at a word boundary.
    let header = (0..8192)
        .step_by(4)
        .find(|&at| word(&kernel, at) == 0x1BAD_B002)
        .expect("no Multiboot header");
    let sum = word(&kernel, header) + word(&kernel, header + 4) + word(&kernel, header + 8);
    assert_eq!(sum as u32, 0);
    let contains = |part: &[u8]| kernel.windows(part.len()).any(|w| w == part);
    assert!(contains(&program));
    assert!(contains(b"hello\0\0\0\0\0\0\0\0\0\0\0"));
    // No segment is both writable and executable.
    for i in 0..usize::from(kernel[44]) {
        assert_ne!(word(&kernel, 52 + 32 * i + 24) & 3, 3);
    }
}

#[test]
fn kernels_must_define_their_entry_points_and_keep_interrupts_simple() {
    let target: Target = "x86_64-kernel".parse().unwrap();
    let error = build("empty", "fn main() -> i32:\n    return 0\n", target)
        .map(|b| b.len())
        .unwrap_err();
    assert!(
        error.contains("a kernel needs `fn kernel_interrupt(value: i64) -> i64`"),
        "{error}"
    );
    let busy = KERNEL.replace(
        "    hw_out8(0x20, 0x20)\n",
        "    kernel_print(hw_str_addr(\"tick \" + frame.to_string()))\n",
    );
    let error = build("busy", &busy, target).map(|b| b.len()).unwrap_err();
    assert!(error.contains("must not create text or lists"), "{error}");
    let files = KERNEL.replace("print(\"started\")", "file_size(\"x\")");
    let error = build("files", &files, target).map(|b| b.len()).unwrap_err();
    assert!(error.contains("needs an operating system"), "{error}");
}

/// Sixteen threads at a time create text and lists, compute, and report through
/// a small channel. Then many short tasks reuse the same slots.
#[test]
fn tasks_run_at_the_same_time_without_disturbing_each_other() {
    expect(
        "tasks",
        "fn work(q: i64) -> i64:\n    let n: i64 = atomic_add(q, 1)\n    let i: i64 = 0\n    let good: i64 = 0\n    while i < 3000:\n        let s: string = \"w\" + n.to_string() + \":\" + to_f64(i * n).to_string()\n        let xs: array = str_bytes(s)\n        append(xs, 33.0)\n        if str_from_bytes(xs) == s + \"!\" and str_len_bytes(s) + 1 == len(xs):\n            good += 1\n        i += 1\n    let m: array = [to_f64(n), sin(to_f64(n)), ln(to_f64(n) + 1.0)]\n    while chan_try_send(q, m) == false:\n        sleep_ms(1)\n    return good\n\nfn round_of(q: i64) -> i64:\n    let ids: array = list_new(16, 0.0)\n    let i: i64 = 0\n    while i < 16:\n        ids[i] = to_f64(task_spawn(work, q))\n        i += 1\n    let got: i64 = 0\n    let sum: f64 = 0.0\n    let m: array = [0.0, 0.0, 0.0]\n    while got < 16:\n        if chan_try_recv(q, m):\n            got += 1\n            if abs(m[1] - sin(m[0])) > 0.0 or abs(m[2] - ln(m[0] + 1.0)) > 0.0:\n                print(\"WRONG\")\n            sum += m[0]\n        else:\n            sleep_ms(1)\n    let total: i64 = 0\n    for id in ids:\n        total += task_join(to_i64(id))\n    if task_join(to_i64(ids[0])) != -1:\n        print(\"double join\")\n    return total\n\nfn main() -> i32:\n    let r: i64 = 0\n    let q: i64 = chan_new(4, 3)\n    let total: i64 = 0\n    while r < 3:\n        total += round_of(q)\n        r += 1\n    print(total, atomic_load(q))\n    let i: i64 = 0\n    while i < 200:\n        if task_join(task_spawn(work_small, i)) != i * 2:\n            print(\"bad join\")\n        i += 1\n    print(chan_close(q), chan_try_send(q, [1.0]), atomic_add(q, 1))\n    return 0\n\nfn work_small(n: i64) -> i64:\n    let xs: array = list_new(1000, 1.0)\n    return n * 2 + len(xs) - to_i64(sum(xs))\n",
        "144000\n48\ntrue\nfalse\n-1\n",
    );
}

#[test]
fn a_server_serves_several_clients_at_once() {
    expect("server", "fn serve(conn: i64) -> i64:\n    let total: i64 = 0\n    while true:\n        let text: string = net_recv(conn, 1000)\n        if net_status(conn) != 0:\n            break\n        total += net_send(conn, text)\n    net_close(conn)\n    return total\n\nfn client(port: i64) -> i64:\n    let c: i64 = net_connect(\"127.0.0.1\", port)\n    let i: i64 = 0\n    let bad: i64 = 0\n    while i < 200:\n        let msg: string = \"héllo 🙂 \" + i.to_string()\n        net_send(c, msg)\n        let back: string = \"\"\n        while str_len_bytes(back) < str_len_bytes(msg):\n            back = back + net_recv(c, 7)\n        if back != msg:\n            bad += 1\n        i += 1\n    net_close(c)\n    return bad\n\nfn main() -> i32:\n    let server: i64 = net_listen(\"127.0.0.1\", 0)\n    let port: i64 = net_port(server)\n    let clients: array = []\n    let workers: array = []\n    let i: i64 = 0\n    while i < 10:\n        append(clients, to_f64(task_spawn(client, port)))\n        i += 1\n    i = 0\n    while i < 10:\n        append(workers, to_f64(task_spawn(serve, net_accept(server))))\n        i += 1\n    let bad: i64 = 0\n    let bytes: i64 = 0\n    for c in clients:\n        bad += task_join(to_i64(c))\n    for w in workers:\n        bytes += task_join(to_i64(w))\n    print(bad, bytes)\n    return 0\n", "0\n28900\n");
}

#[test]
fn objects_without_a_struct_type_become_json() {
    expect(
        "json",
        "fn name() -> string:\n    return \"q\\\"uote\\n\"\n\nfn main() -> i32:\n    let s: string = \"héllo\\t\\\\\"\n    let n: i64 = 42\n    let x: f64 = 0.1\n    let o = {name: \"a\", s: s, n: n, m: -7, x: x, y: 1.5, t: true, inner: {k: \"v\", l: [1, 2], z: [\"p\", \"q\"]}, e: [], call: name(), query: \"raw\", headers: \"{}\"}\n    print(o)\n    print({})\n    return 0\n",
        "{\"name\":\"a\",\"s\":\"héllo\\t\\\\\",\"n\":42,\"m\":-7,\"x\":0.10000000000000001,\"y\":1.5,\"t\":true,\"inner\":{\"k\":\"v\",\"l\":[1,2],\"z\":[\"p\",\"q\"]},\"e\":[],\"call\":\"q\\\"uote\\n\",\"query\":raw,\"headers\":{}}\n{}\n",
    );
}

#[test]
fn native_integer_control_flow_regression() {
    expect(
        "integer_control_flow",
        "fn square(n: i64) -> i64:\n    return n * n\n\nfn main() -> i32:\n    let n: i64 = 1\n    let total: i64 = 0\n    while n <= 5:\n        if n % 2 == 1:\n            total += square(n)\n        n += 1\n    print(total)\n    return 0\n",
        "35\n",
    );
}

#[test]
fn native_bytes_and_files() {
    let program = concat!(
        include_str!("stdlib_bytes.agi"),
        "\n",
        include_str!("stdlib_files.agi")
    );
    expect("stdlib_files", program, "");
}

#[test]
fn exp_one_rounding() {
    expect(
        "exp_one",
        "fn main() -> i32:\n    print(exp(1.0))\n    return 0\n",
        "2.7182818284590451\n",
    );
}

/// Values taken from a C library.
#[test]
fn standard_modules_give_the_results_of_c() {
    let source = r#"
import std.ctype
import std.math
import std.stdio
import std.stdlib
import std.string
import std.time

fn order(a: ptr, b: ptr) -> i32:
    let x: ptr<i32> = a
    let y: ptr<i32> = b
    return x[0] - y[0]

fn main() -> void:
    printf("[%5d|%-5d|%05d|%+d|%.3d|%x|%#o|%u]\n", 42, 42, 42, 42, 7, 255, 8, 7)
    let minus: i32 = -1
    printf("%x %llx %u\n", minus, -1, minus)
    printf("%.0f %.0f %.2f %e %g %g %G\n", 0.5, 2.5, 1.005, 12345.678, 0.0001, 1e20, 1e-10)
    printf("%.20f %.17g\n", 0.1, 5e-324)
    printf("%*d|%-*s|%.2s|%c%%\n", 5, 3, 4, "ab", "abcdef", 65)
    let end: ptr<u8> = null
    printf("%lld ", strtol("  -0x1Fz", &end, 0))
    printf("%s %.17g %.17g\n", end, strtod("1.7976931348623158e308", null), strtod("2.2250738585072011e-308", null))
    let s = strdup("a,b;;c")
    let t = strtok(s, ",;")
    while t != null:
        fputs(t, stdout())
        t = strtok(null, ",;")
    puts("")
    let v: ptr<i32> = malloc(20)
    v[0] = 5
    v[1] = 3
    v[2] = 9
    v[3] = 1
    v[4] = 7
    qsort(v, 5, 4, order)
    printf("%d%d%d%d%d\n", v[0], v[1], v[2], v[3], v[4])
    printf("%g %g %g\n", fmod(5.5, 2.0), remainder(5.5, 2.0), ldexp(0.75, 4))
    let at: i64 = 951782400
    let out: ptr<u8> = malloc(100)
    strftime(out, 100, "%Y-%m-%d %H:%M:%S %a %j %V", gmtime(&at))
    puts(out)
    print(timegm(gmtime(&at)) == at and isxdigit(102) and toupper(113) == 81)
"#;
    if let Some(program) = Program::new("c_library", source) {
        let result = program.run(&[], "");
        assert_eq!(
            text(&result.stdout),
            "[   42|42   |00042|+42|007|ff|010|7]\n\
             ffffffff ffffffffffffffff 4294967295\n\
             0 2 1.00 1.234568e+04 0.0001 1e+20 1E-10\n\
             0.10000000000000000555 4.9406564584124654e-324\n\
             \x20   3|ab  |ab|A%\n\
             -31 z 1.7976931348623157e+308 2.2250738585072009e-308\n\
             abc\n13579\n1.5 -0.5 12\n2000-02-29 00:00:00 Tue 060 09\ntrue\n"
        );
    }
}

/// Linux programs name their functions in a symbol table that profilers and
/// debuggers read; it is not loaded and changes nothing the program does.
#[test]
fn linux_programs_name_their_functions() {
    // A loop keeps `twice` a function of its own.
    let source = "fn twice(x: i64) -> i64:\n    let s: i64 = 0\n    let i: i64 = 0\n    while i < 2:\n        s += x\n        i += 1\n    return s\n\nfn main() -> i32:\n    print(twice(21))\n    return 0\n";
    for target in ["x86_64-linux", "aarch64-linux"] {
        let bytes = build("names", source, target.parse().unwrap()).unwrap();
        let shoff = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
        let count = u16::from_le_bytes(bytes[60..62].try_into().unwrap()) as usize;
        assert_eq!(count, 5, "{target}");
        let header = |i: usize| &bytes[shoff + 64 * i..shoff + 64 * (i + 1)];
        let field =
            |h: &[u8], at: usize| u64::from_le_bytes(h[at..at + 8].try_into().unwrap()) as usize;
        let strtab = header(3);
        let names = &bytes[field(strtab, 24)..field(strtab, 24) + field(strtab, 32)];
        let names = String::from_utf8_lossy(names);
        for wanted in ["_start", "main", "twice", "rt_start"] {
            assert!(
                names.split('\0').any(|n| n == wanted),
                "{target}: {wanted} in {names}"
            );
        }
    }
    expect("names", source, "42\n");
}

/// Small helper functions are placed in their callers (one expression, a
/// `let` then `return`, void writes, or branches without loops) and give the
/// same results as calls.
#[test]
fn small_functions_placed_in_callers_keep_their_meaning() {
    let source = r#"
fn pick(v: array, i: i64) -> f64:
    let x: f64 = v[i]
    return x

fn clamp(x: i64, low: i64, high: i64) -> i64:
    if x < low:
        return low
    if x > high:
        return high
    return x

fn sign(x: f64) -> f64:
    if x < 0.0:
        return -1.0
    elif x > 0.0:
        return 1.0
    return 0.0

fn store(p: ptr<f64>, i: i64, x: f64) -> void:
    p[i] = x * 3.0

fn main() -> i32:
    let v: array = [1.5, 2.5, 4.0]
    let p: ptr<f64> = mem_alloc(32)
    mem_fill(p, 0, 32)
    let total: f64 = 0.0
    let i: i64 = -3
    while i < 6:
        total += pick(v, clamp(i, 0, 2)) * sign(to_f64(i))
        i += 1
    store(p, 1, total)
    let back: array = [0.0, 0.0, 0.0, 0.0]
    vec_axpy(list_ptr(back), p, 0, p + 1, 1, 4)
    print(total, p[1], sign(0.0), back[1])
    mem_free(p)
    return 0
"#;
    expect("placed", source, "14\n42\n0\n1764\n");
}
