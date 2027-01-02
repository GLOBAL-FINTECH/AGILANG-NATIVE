use agilang_source::SourceFile;

#[test]
fn emv_pos_example_generates_native_c() {
    let source = SourceFile::new(
        "emv_pos.agi",
        include_str!("../../../examples/native/emv_pos.agi"),
    );
    let hir = agilang_compiler::hir(&source).expect("EMV example must type-check");
    let code = agilang_codegen_c::generate(&hir);
    assert!(!code.contains("#error"), "unsupported EMV code generation");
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

#[test]
fn bank_client_generates_native_c() {
    let client = include_str!("../../../examples/bank-sdk/bank.agi");
    let source = SourceFile::new("bank.agi", client);
    let hir = agilang_compiler::hir(&source).expect("bank client must type-check");
    let code = agilang_codegen_c::generate(&hir);
    assert!(!code.contains("#error"), "unsupported bank code generation");
    assert!(code.contains("bank_hold_agi("));
    assert!(code.contains("bank_capture_agi("));
    assert!(code.contains("bank_release_agi("));
}
