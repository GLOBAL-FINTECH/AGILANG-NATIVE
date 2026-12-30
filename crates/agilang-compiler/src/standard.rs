//! The standard modules, written in AGILANG and part of the compiler, so
//! `import std.string` works in every installation. They follow standard C:
//! same names, same arguments, same results.

/// Source text of a module such as `std.string`.
pub(crate) fn module(path: &str) -> Option<&'static str> {
    Some(match path {
        "std.scan" => include_str!("std/scan.agi"),
        "std.buffer" => include_str!("std/buffer.agi"),
        "std.verify" => include_str!("std/verify.agi"),
        "std.collections" => include_str!("std/collections.agi"),
        "std.list" => include_str!("std/list.agi"),
        "std.map" => include_str!("std/map.agi"),
        "std.memory" => include_str!("std/memory.agi"),
        "std.queue" => include_str!("std/queue.agi"),
        "std.set" => include_str!("std/set.agi"),
        "std.stringlist" => include_str!("std/stringlist.agi"),
        "std.vector" => include_str!("std/vector.agi"),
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
