//! The standard modules, written in AGILANG and part of the compiler, so
//! `import std.string` works in every installation. They follow standard C:
//! same names, same arguments, same results.

use agilang_ast::Program;
use agilang_source::SourceFile;

/// Source text of a module such as `std.string`.
pub(crate) fn module(path: &str) -> Option<&'static str> {
    Some(match path {
        "std.crypto" => include_str!("std/crypto.agi"),
        "std.curves" => include_str!("std/curves.agi"),
        "std.csv" => include_str!("std/csv.agi"),
        "std.dates" => include_str!("std/dates.agi"),
        "std.files" => include_str!("std/files.agi"),
        "std.hash" => include_str!("std/hash.agi"),
        "std.random" => include_str!("std/random.agi"),
        "std.regex" => include_str!("std/regex.agi"),
        "std.roots" => include_str!("std/roots.agi"),
        "std.scan" => include_str!("std/scan.agi"),
        "std.buffer" => include_str!("std/buffer.agi"),
        "std.verify" => include_str!("std/verify.agi"),
        "std.collections" => include_str!("std/collections.agi"),
        "std.list" => include_str!("std/list.agi"),
        "std.map" => include_str!("std/map.agi"),
        "std.memory" => include_str!("std/memory.agi"),
        "std.queue" => include_str!("std/queue.agi"),
        "std.security" => include_str!("std/security.agi"),
        "std.cpu" => include_str!("std/cpu.agi"),
        "std.diag" => include_str!("std/diag.agi"),
        "std.agidb" => include_str!("std/agidb.agi"),
        "std.postgres" => include_str!("std/postgres.agi"),
        "std.mysql" => include_str!("std/mysql.agi"),
        "std.sql" => include_str!("std/sql.agi"),
        "std.pool" => include_str!("std/pool.agi"),
        "std.set" => include_str!("std/set.agi"),
        "std.stringlist" => include_str!("std/stringlist.agi"),
        "std.vector" => include_str!("std/vector.agi"),
        "std.ctype" => include_str!("std/ctype.agi"),
        "std.decimal" => include_str!("std/decimal.agi"),
        "std.http" => include_str!("std/http.agi"),
        "std.math" => include_str!("std/math.agi"),
        "std.stdio" => include_str!("std/stdio.agi"),
        "std.stdlib" => include_str!("std/stdlib.agi"),
        "std.string" => include_str!("std/string.agi"),
        "std.tls" => include_str!("std/tls.agi"),
        "std.x509" => include_str!("std/x509.agi"),
        "std.time" => include_str!("std/time.agi"),
        _ => return None,
    })
}

/// What programs can use without importing it. Only the parts that a program
/// reaches are checked and compiled with it.
pub(crate) fn prelude() -> Program {
    const FILES: [(&str, &str); 9] = [
        (
            "std/prelude/collections.agi",
            include_str!("std/prelude/collections.agi"),
        ),
        ("std/values.agi", include_str!("std/prelude/values.agi")),
        ("std/text.agi", include_str!("std/prelude/text.agi")),
        ("std/tasks.agi", include_str!("std/prelude/tasks.agi")),
        ("std/json.agi", include_str!("std/prelude/json.agi")),
        ("std/compress.agi", include_str!("std/compress.agi")),
        // Used by the files above.
        ("std/ctype.agi", include_str!("std/ctype.agi")),
        ("std/decimal.agi", include_str!("std/decimal.agi")),
        ("std/stdlib.agi", include_str!("std/stdlib.agi")),
    ];
    let mut whole: Option<Program> = None;
    for (name, text) in FILES {
        let source = SourceFile::new(name, text).registered();
        let program = agilang_lexer::lex(&source)
            .and_then(|tokens| agilang_parser::parse(&tokens))
            .unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
        match &mut whole {
            None => whole = Some(program),
            Some(all) => {
                all.structs.extend(program.structs);
                all.enums.extend(program.enums);
                all.globals.extend(program.globals);
                all.functions.extend(program.functions);
            }
        }
    }
    whole.expect("the prelude has files")
}
