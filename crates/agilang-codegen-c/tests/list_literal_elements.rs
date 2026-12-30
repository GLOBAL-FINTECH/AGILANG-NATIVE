use agilang_source::SourceFile;

fn generate(text: &str) -> String {
    let source = SourceFile::new("list_literal_elements.agi", text);
    let hir = agilang_compiler::hir(&source).expect("source must type-check");
    agilang_codegen_c::generate(&hir)
}

#[test]
fn list_literals_accept_elements_read_from_other_lists() {
    let code = generate(
        "fn wrap(xs: array) -> array:\n    return [1.0, xs[0], xs[1]]\n\nfn main() -> i32:\n    let ys: array = wrap([2.0, 3.0])\n    print(ys[2])\n    return 0\n",
    );
    assert!(!code.contains("unsupported list literal"), "{code}");
    assert!(code.contains("(double)(agi_list_get_f64(xs_v, (int64_t)(0)))"));
}

#[test]
fn list_literals_accept_numeric_struct_fields() {
    let code = generate(
        "struct Point:\n    x: f64\n    y: f64\n\nfn main() -> i32:\n    let p: Point = {x: 1.0, y: 2.0}\n    let xs: array = [p.x, p.y]\n    print(xs[1])\n    return 0\n",
    );
    assert!(!code.contains("unsupported list literal"), "{code}");
}

#[test]
fn emv_example_has_no_unsupported_constructs() {
    let code = generate(include_str!("../../../examples/native/emv_pos.agi"));
    assert!(!code.contains("#error"));
}
