use agilang_source::SourceFile;

fn generate(text: &str) -> String {
    let source = SourceFile::new("hardware.agi", text);
    let hir = agilang_compiler::hir(&source).expect("source must type-check");
    agilang_codegen_c::generate(&hir)
}

#[test]
fn hardware_builtins_pass_function_addresses_and_skip_scope_guards() {
    let code = generate(
        "fn worker(n: i64) -> i64:\n    return n\n\nfn poke(a: i64) -> void:\n    hw_write8(a, hw_in8(0x60))\n\nfn main() -> i32:\n    poke(hw_fn_addr(worker))\n    return 0\n",
    );
    assert!(code.contains("agi_io_hw_fn_addr(worker_agi)"));
    assert!(code.contains("agi_io_hw_write8(a_v, agi_io_hw_in8(96))"));
    // Interrupt handlers must not touch the thread-local allocation scopes.
    assert!(!code.contains("agi_body_poke"));
}

#[test]
fn programs_without_hardware_builtins_do_not_embed_them() {
    let code = generate("fn main() -> i32:\n    sleep_ms(0)\n    return 0\n");
    assert!(!code.contains("agi_io_hw_"));
}
