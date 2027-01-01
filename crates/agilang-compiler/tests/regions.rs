//! Region safety (AGMEM-016): programs that keep region memory past
//! region_free must be refused, also when the address is carried as a
//! uintptr or an i64, or stored by a function the region calls; programs
//! that copy what they keep must pass. Runs the full (strict) check.

use agilang_compiler::{hir, SourceFile};

fn region_errors(name: &str, text: &str) -> Vec<String> {
    match hir(&SourceFile::new(name, text)) {
        Ok(_) => Vec::new(),
        Err(errors) => errors
            .iter()
            .map(|e| e.render(&SourceFile::new(name, text)))
            .collect(),
    }
}

#[test]
fn region_programs_are_checked() {
    // One test, so that the setting is in place for every program.
    std::env::set_var("AGILANG_REGION_STRICT", "1");
    let refused = [
        (
            "reject_global.agi",
            include_str!("regions/reject_global.agi"),
            "globals",
        ),
        (
            "reject_argument.agi",
            include_str!("regions/reject_argument.agi"),
            "argument `b`",
        ),
        (
            "reject_uintptr_field.agi",
            include_str!("regions/reject_uintptr_field.agi"),
            "argument `h`",
        ),
        (
            "reject_i64_field.agi",
            include_str!("regions/reject_i64_field.agi"),
            "argument `h`",
        ),
        (
            "reject_callee_global.agi",
            include_str!("regions/reject_callee_global.agi"),
            "globals",
        ),
        (
            "reject_use_after_free.agi",
            include_str!("regions/reject_use_after_free.agi"),
            "after region_free",
        ),
        (
            "reject_address_after_free.agi",
            include_str!("regions/reject_address_after_free.agi"),
            "after region_free",
        ),
    ];
    for (name, text, expected) in refused {
        let errors = region_errors(name, text);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("E2301") && e.contains(expected)),
            "{name} should be refused ({expected}), got {errors:?}"
        );
    }
    let accepted = region_errors(
        "accept_copies.agi",
        include_str!("regions/accept_copies.agi"),
    );
    assert!(
        accepted.is_empty(),
        "accept_copies.agi should pass, got {accepted:?}"
    );
}
