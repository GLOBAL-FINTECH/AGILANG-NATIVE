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
