//! The standard modules, written in AGILANG and part of the compiler, so
//! `import std.string` works in every installation. They follow standard C:
//! same names, same arguments, same results.

/// Source text of a module such as `std.string`.
pub(crate) fn module(path: &str) -> Option<&'static str> {
    Some(match path {
        "std.ctype" => include_str!("std/ctype.agi"),
        "std.decimal" => include_str!("std/decimal.agi"),
        "std.math" => include_str!("std/math.agi"),
        "std.stdio" => include_str!("std/stdio.agi"),
        "std.stdlib" => include_str!("std/stdlib.agi"),
        "std.string" => include_str!("std/string.agi"),
        "std.time" => include_str!("std/time.agi"),
        _ => return None,
    })
}
