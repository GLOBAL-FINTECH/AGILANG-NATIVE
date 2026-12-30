//! Builds programs with the native backend and runs them. No C compiler or
//! linker takes part.

use agilang_codegen_native::{compile, Target};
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
        let target = Target::host()?;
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
        let mut child = Command::new(&self.path)
            .args(args)
            .current_dir(&self.folder)
            .env("AGI_TEST_NUMBER", "-42")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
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
        "emv_pos",
        "hello",
        "hello-native",
        "list_lifetime",
        "native_io",
        "ranged_io_probe",
        "runtime_lifetime",
        "sdk_names",
        "sleep_probe",
        "text_owned",
        "tokenizer_numbers",
        "unary-and-loops",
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
        "fn main() -> i32:\n    let h: i64 = net_listen(\"127.0.0.1\", 0)\n    print(h)\n    print(hw_read8(4096))\n    return 0\n",
        "x86_64-linux".parse().unwrap(),
    )
    .unwrap_err();
    assert!(
        error.contains("does not support `net_listen` yet"),
        "{error}"
    );
    assert!(
        error.contains("`hw_read8` works only in kernels"),
        "{error}"
    );
}
