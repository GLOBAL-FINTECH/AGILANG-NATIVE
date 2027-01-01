//! Region safety (AGMEM-016): programs that keep region memory past
//! region_free must be refused, also when the address is carried as a
//! uintptr or an i64, stored by a function the region calls, or stored
//! through a struct copy (a copy shares what its fields lead to); programs
//! that copy what they keep, or whose copies have memory of their own, must
//! pass. Runs the full (strict) check.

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

const REFUSED: &[(&str, &str, &str)] = &[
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
    (
        "reject_shallow_copy.agi",
        include_str!("regions/reject_shallow_copy.agi"),
        "argument `b`",
    ),
    (
        "reject_try_copy.agi",
        include_str!("regions/reject_try_copy.agi"),
        "argument `b`",
    ),
    (
        "reject_loop_element.agi",
        include_str!("regions/reject_loop_element.agi"),
        "argument `bags`",
    ),
    (
        "reject_copy_return.agi",
        include_str!("regions/reject_copy_return.agi"),
        "after region_free",
    ),
];

const ACCEPTED: &[(&str, &str)] = &[
    (
        "accept_copies.agi",
        include_str!("regions/accept_copies.agi"),
    ),
    (
        "accept_replaced_copy.agi",
        include_str!("regions/accept_replaced_copy.agi"),
    ),
];

#[test]
fn region_programs_are_checked() {
    // One test, so that the setting is in place for every program.
    std::env::set_var("AGILANG_REGION_STRICT", "1");
    for (name, text, expected) in REFUSED {
        let errors = region_errors(name, text);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("E2301") && e.contains(expected)),
            "{name} should be refused ({expected}), got {errors:?}"
        );
    }
    for (name, text) in ACCEPTED {
        let errors = region_errors(name, text);
        assert!(errors.is_empty(), "{name} should pass, got {errors:?}");
    }
}
