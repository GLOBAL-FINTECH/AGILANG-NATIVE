use agilang_source::SourceFile;

#[test]
fn emv_pos_example_generates_native_c() {
    let source = SourceFile::new(
        "emv_pos.agi",
        include_str!("../../../examples/native/emv_pos.agi"),
    );
    let hir = agilang_compiler::hir(&source).expect("EMV example must type-check");
    let code = agilang_codegen_c::generate(&hir);
    for name in [
        "emv_program",
        "emv_exchange",
        "emv_next",
        "issuer_personalize",
        "personalized_card",
        "issuer_authorize",
        "payment_kernel",
        "issuer_issue_intent",
        "issuer_hold_intent",
        "payment_lab",
        "main",
    ] {
        assert!(code.contains(&format!("{name}_agi(")), "missing {name}");
    }
}
