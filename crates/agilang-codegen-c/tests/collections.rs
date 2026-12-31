use agilang_source::SourceFile;

#[test]
fn collections_example_generates_c() {
    let source = SourceFile::new(
        "collections_probe.agi",
        include_str!("../../../examples/native/collections_probe.agi"),
    );
    let hir = agilang_compiler::hir(&source).expect("collections must type-check");
    let code = agilang_codegen_c::generate(&hir);
    assert!(
        !code.contains("#error"),
        "unsupported collection code generation"
    );
}

#[test]
fn buffer_and_verification_generate_c() {
    for (name, text) in [
        (
            "buffer_probe.agi",
            include_str!("../../../examples/native/buffer_probe.agi"),
        ),
        (
            "verify_probe.agi",
            include_str!("../../../examples/native/verify_probe.agi"),
        ),
    ] {
        let source = SourceFile::new(name, text);
        let hir = agilang_compiler::hir(&source).expect("probe must type-check");
        let code = agilang_codegen_c::generate(&hir);
        assert!(
            !code.contains("#error"),
            "{name}: unsupported code generation"
        );
    }
}

#[test]
fn scanning_and_special_math_generate_c() {
    for (name, text) in [
        (
            "scan_probe.agi",
            include_str!("../../../examples/native/scan_probe.agi"),
        ),
        (
            "special_math_probe.agi",
            include_str!("../../../examples/native/special_math_probe.agi"),
        ),
    ] {
        let source = SourceFile::new(name, text);
        let hir = agilang_compiler::hir(&source).expect("probe must type-check");
        let code = agilang_codegen_c::generate(&hir);
        assert!(
            !code.contains("#error"),
            "{name}: unsupported code generation"
        );
    }
}
