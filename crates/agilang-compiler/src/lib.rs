//! Orchestrates the native AGILANG frontend stages, including multi-file module resolution.
pub use agilang_ast::Program;
pub use agilang_diagnostics::Diagnostic;
pub use agilang_lexer::{Token, TokenKind};
pub use agilang_source::SourceFile;

use agilang_ast::{EnumDecl, Function, ImportDecl, ModuleDecl, StructDecl, TypeAliasDecl};
use agilang_source::Span;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub fn tokenize(source: &SourceFile) -> Result<Vec<Token>, Vec<Diagnostic>> {
    agilang_lexer::lex(source)
}

pub fn parse(source: &SourceFile) -> Result<Program, Vec<Diagnostic>> {
    let graph = build_module_graph(source)?;
    let mut program = graph.program;
    add_used_modules(&mut program)?;
    Ok(program)
}

/// Standard modules that a program gets when it calls their functions,
/// without importing them: `agidb_*` comes from std.agidb.
fn add_used_modules(program: &mut Program) -> Result<(), Vec<Diagnostic>> {
    let defines = |program: &Program, name: &str| program.functions.iter().any(|f| f.name == name);
    if defines(program, "agidb_open") {
        return Ok(());
    }
    let mut uses = false;
    let mut look = |expr: &mut agilang_ast::Expr| {
        if let agilang_ast::Expr::Call { callee, .. } = expr {
            uses |= matches!(callee.as_ref(), agilang_ast::Expr::Identifier(name, _) if name.starts_with("agidb_"));
        }
    };
    for function in &mut program.functions {
        agilang_ast::visit::visit_block(&mut function.body, &mut look, &mut |_| {});
    }
    agilang_ast::visit::visit_block(&mut program.globals, &mut look, &mut |_| {});
    if !uses {
        return Ok(());
    }
    let module = SourceFile::new("agidb.agi", "import std.agidb\n").registered();
    let module = build_module_graph(&module)?.program;
    program.structs.extend(module.structs);
    program.enums.extend(module.enums);
    program.aliases.extend(module.aliases);
    program.globals.extend(module.globals);
    program.functions.extend(module.functions);
    Ok(())
}

pub fn check(source: &SourceFile) -> Result<Program, Vec<Diagnostic>> {
    let ast = parse(source)?;
    let analyser = agilang_semantic::Analyser::new().with_prelude(standard::prelude());
    let _ = analyser.analyse(&ast)?;
    Ok(ast)
}

pub fn symbols(source: &SourceFile) -> Result<Vec<agilang_symbols::SymbolTable>, Vec<Diagnostic>> {
    let ast = parse(source)?;
    let analyser = agilang_semantic::Analyser::new().with_prelude(standard::prelude());
    let (_, scopes) = analyser.analyse(&ast)?;
    Ok(scopes)
}

pub fn hir(source: &SourceFile) -> Result<agilang_ir::HirProgram, Vec<Diagnostic>> {
    let ast = parse(source)?;
    let analyser = agilang_semantic::Analyser::new().with_prelude(standard::prelude());
    let (hir_prog, _) = analyser.analyse(&ast)?;
    Ok(hir_prog)
}

/// The program for the native backend: `http.get` and the like are functions
/// of `std.http`, written in AGILANG. `None` if the program needs no change.
pub fn hir_with_web(source: &SourceFile) -> Option<agilang_ir::HirProgram> {
    let mut ast = parse(source).ok()?;
    let mut uses_web = false;
    let mut look = |expr: &mut agilang_ast::Expr| {
        if let agilang_ast::Expr::MemberAccess { object, .. } = expr {
            uses_web |=
                matches!(object.as_ref(), agilang_ast::Expr::Identifier(name, _) if name == "http");
        }
        // The builtin http_download is `std_http_download`, written in
        // AGILANG in std.http.
        if let agilang_ast::Expr::Call { callee, .. } = expr {
            if let agilang_ast::Expr::Identifier(name, _) = callee.as_mut() {
                if name == "http_download" {
                    *name = "std_http_download".to_string();
                    uses_web = true;
                }
            }
        }
    };
    let defines = ast.functions.iter().any(|f| f.name == "http_download");
    let before = ast.clone();
    for function in &mut ast.functions {
        agilang_ast::visit::visit_block(&mut function.body, &mut look, &mut |_| {});
    }
    agilang_ast::visit::visit_block(&mut ast.globals, &mut look, &mut |_| {});
    // A program with its own http_download keeps calling it.
    if defines {
        ast = before;
    }
    if !uses_web {
        return None;
    }
    let mut prelude = standard::prelude();
    if !ast.imports.iter().any(|import| import.path == "std.http") {
        let web = SourceFile::new("web.agi", "import std.http\n");
        let web = parse(&web).ok()?;
        prelude.structs.extend(web.structs);
        prelude.enums.extend(web.enums);
        prelude.globals.extend(web.globals);
        prelude.functions.extend(web.functions);
    }
    let analyser = agilang_semantic::Analyser::new().with_prelude(prelude);
    let (hir, _) = analyser.analyse(&ast).ok()?;
    Some(hir)
}

mod standard;

struct ModuleGraph {
    program: Program,
}

fn build_module_graph(entry: &SourceFile) -> Result<ModuleGraph, Vec<Diagnostic>> {
    let root = find_project_root(entry.path()).unwrap_or_else(|| {
        entry
            .path()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    });
    let mut diagnostics = vec![];
    let mut visited = HashSet::new();
    let mut visiting = HashSet::new();
    let mut functions = vec![];
    let mut structs = vec![];
    let mut enums = vec![];
    let mut aliases = vec![];
    let mut globals = vec![];
    let mut externs = vec![];
    let mut imports = vec![];
    let mut module_name = None;
    let mut module_order = HashMap::<PathBuf, usize>::new();

    load_module_recursive(
        entry,
        &root,
        true,
        &mut visited,
        &mut visiting,
        &mut module_order,
        &mut module_name,
        &mut imports,
        &mut structs,
        &mut enums,
        &mut aliases,
        &mut globals,
        &mut externs,
        &mut functions,
        &mut diagnostics,
    );

    if diagnostics.is_empty() {
        Ok(ModuleGraph {
            program: Program {
                module_name,
                imports,
                structs,
                enums,
                aliases,
                globals,
                externs,
                functions,
            },
        })
    } else {
        Err(diagnostics)
    }
}

#[allow(clippy::too_many_arguments)]
fn load_module_recursive(
    source: &SourceFile,
    project_root: &Path,
    is_entry: bool,
    visited: &mut HashSet<PathBuf>,
    visiting: &mut HashSet<PathBuf>,
    module_order: &mut HashMap<PathBuf, usize>,
    entry_module_name: &mut Option<ModuleDecl>,
    collected_imports: &mut Vec<ImportDecl>,
    collected_structs: &mut Vec<StructDecl>,
    collected_enums: &mut Vec<EnumDecl>,
    collected_aliases: &mut Vec<TypeAliasDecl>,
    collected_globals: &mut Vec<agilang_ast::Stmt>,
    collected_externs: &mut Vec<agilang_ast::ExternDecl>,
    collected_functions: &mut Vec<Function>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let canonical_path = source
        .path()
        .canonicalize()
        .unwrap_or_else(|_| source.path().to_path_buf());
    if visited.contains(&canonical_path) {
        return;
    }
    if visiting.contains(&canonical_path) {
        diagnostics.push(Diagnostic::error(
            "E3002",
            format!("circular import detected at {}", canonical_path.display()),
            Span::empty(0),
        ));
        return;
    }

    let tokens = match tokenize(source) {
        Ok(tokens) => tokens,
        Err(mut errs) => {
            diagnostics.append(&mut errs);
            return;
        }
    };
    let program = match agilang_parser::parse(&tokens) {
        Ok(program) => program,
        Err(mut errs) => {
            diagnostics.append(&mut errs);
            return;
        }
    };

    visiting.insert(canonical_path.clone());

    if let Some(module_decl) = &program.module_name {
        if let Some(expected_module) = module_name_for_path(project_root, &canonical_path) {
            if module_decl.path != expected_module {
                diagnostics.push(Diagnostic::error(
                    "E3007",
                    format!(
                        "module declaration `{}` does not match source path `{}`",
                        module_decl.path, expected_module
                    ),
                    module_decl.span,
                ));
            }
        }
        if is_entry {
            *entry_module_name = Some(module_decl.clone());
        }
    }

    for import in &program.imports {
        let resolved_path = match resolve_import_path(project_root, &import.path) {
            Some(path) => path,
            // The compiler carries the standard modules, which are written in
            // AGILANG. A file of the project with the same name wins.
            None if standard::module(&import.path).is_some() => {
                let text = standard::module(&import.path).unwrap();
                let name = format!("{}.agi", import.path.replace('.', "/"));
                let source = SourceFile::new(name, text).registered();
                load_module_recursive(
                    &source,
                    project_root,
                    false,
                    visited,
                    visiting,
                    module_order,
                    entry_module_name,
                    collected_imports,
                    collected_structs,
                    collected_enums,
                    collected_aliases,
                    collected_globals,
                    collected_externs,
                    collected_functions,
                    diagnostics,
                );
                continue;
            }
            None => {
                diagnostics.push(Diagnostic::error(
                    "E3001",
                    format!("module not found: {}", import.path),
                    import.span,
                ));
                continue;
            }
        };
        let imported_source = match SourceFile::load(&resolved_path) {
            Ok(source) => source.registered(),
            Err(_) => {
                diagnostics.push(Diagnostic::error(
                    "E3001",
                    format!("module not found: {}", import.path),
                    import.span,
                ));
                continue;
            }
        };
        load_module_recursive(
            &imported_source,
            project_root,
            false,
            visited,
            visiting,
            module_order,
            entry_module_name,
            collected_imports,
            collected_structs,
            collected_enums,
            collected_aliases,
            collected_globals,
            collected_externs,
            collected_functions,
            diagnostics,
        );
    }

    visiting.remove(&canonical_path);
    visited.insert(canonical_path.clone());
    module_order.insert(canonical_path, module_order.len());

    if is_entry {
        collected_imports.extend(program.imports.clone());
    }
    collected_structs.extend(program.structs);
    collected_enums.extend(program.enums);
    collected_aliases.extend(program.aliases);
    collected_globals.extend(program.globals);
    collected_externs.extend(program.externs);
    collected_functions.extend(program.functions);
}

fn find_project_root(path: &Path) -> Option<PathBuf> {
    let mut dir = path.parent()?.to_path_buf();
    loop {
        if dir.join("agilang.toml").exists() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn resolve_import_path(project_root: &Path, module_path: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = module_path.split('.').collect();
    if parts.is_empty() {
        return None;
    }

    let mut candidates = vec![];
    if parts[0] == "App" {
        let mut path = project_root.join("app");
        for segment in &parts[1..parts.len().saturating_sub(1)] {
            path = path.join(segment);
        }
        path = path.join(format!("{}.agi", parts.last()?));
        candidates.push(path);
    }

    let mut direct = project_root.to_path_buf();
    for segment in &parts[..parts.len().saturating_sub(1)] {
        direct = direct.join(segment);
    }
    direct = direct.join(format!("{}.agi", parts.last()?));
    candidates.push(direct);

    candidates.into_iter().find(|candidate| candidate.exists())
}

fn module_name_for_path(project_root: &Path, source_path: &Path) -> Option<String> {
    let relative = source_path.strip_prefix(project_root).ok()?;
    let mut parts: Vec<String> = relative
        .iter()
        .map(|segment| segment.to_string_lossy().into_owned())
        .collect();
    if let Some(last) = parts.last_mut() {
        if let Some(stem) = Path::new(last).file_stem() {
            *last = stem.to_string_lossy().into_owned();
        }
    }
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("app"))
    {
        parts[0] = "App".to_string();
    }
    Some(parts.join("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("agilang-compiler-{name}-{stamp}"))
    }

    #[test]
    fn parses_single_file_without_modules() {
        let source = SourceFile::new("main.agi", "fn main() -> i32:\n    return 0\n");
        let program = parse(&source).unwrap();
        assert!(program.module_name.is_none());
        assert!(program.imports.is_empty());
        assert!(program.structs.is_empty());
        assert!(program.enums.is_empty());
        assert!(program.aliases.is_empty());
        assert_eq!(program.functions.len(), 1);
    }

    #[test]
    fn resolves_imported_functions_across_files() {
        let root = unique_temp_dir("imports");
        fs::create_dir_all(root.join("app").join("Services")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Services.MathService\n\nfn main() -> i32:\n    return multiply(6, 7)\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Services").join("MathService.agi"),
            "module App.Services.MathService\n\nfn multiply(a: i32, b: i32) -> i32:\n    return a * b\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let hir = hir(&source).unwrap();
        assert_eq!(hir.functions.len(), 2);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn resolves_imported_structs_across_files() {
        let root = unique_temp_dir("structs");
        fs::create_dir_all(root.join("app").join("Models")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Models.Point\n\nfn main() -> i32:\n    let point: Point = {x: 2, y: 5}\n    return point.x + point.y\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Models").join("Point.agi"),
            "module App.Models.Point\n\nstruct Point:\n    x: i32\n    y: i32\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let hir = hir(&source).unwrap();
        assert_eq!(hir.structs.len(), 1);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn resolves_imported_enums_across_files() {
        let root = unique_temp_dir("enums");
        fs::create_dir_all(root.join("app").join("Models")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Models.Status\n\nfn main() -> bool:\n    let status: Status = Status.Active\n    return status == Status.Active\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Models").join("Status.agi"),
            "module App.Models.Status\n\nenum Status:\n    Pending\n    Active\n    Suspended\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let hir = hir(&source).unwrap();
        assert_eq!(hir.enums.len(), 1);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn resolves_imported_type_aliases_across_files() {
        let root = unique_temp_dir("aliases");
        fs::create_dir_all(root.join("app").join("Models")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Models.UserId\n\nfn main() -> i32:\n    let id: UserId = 7\n    return id\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Models").join("UserId.agi"),
            "module App.Models.UserId\n\ntype UserId = i32\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let hir = hir(&source).unwrap();
        assert_eq!(hir.aliases.len(), 1);
        assert_eq!(hir.functions.len(), 1);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn missing_import_returns_diagnostic() {
        let root = unique_temp_dir("missing-import");
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Services.Missing\n\nfn main() -> i32:\n    return 0\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let errs = parse(&source).unwrap_err();
        assert!(errs.iter().any(|err| err.code == "E3001"));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn diagnostics_in_imported_module_render_against_that_module() {
        let root = unique_temp_dir("imported-diagnostic");
        fs::create_dir_all(root.join("app").join("Services")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Services.Greeter\n\nfn main() -> i32:\n    return 0\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Services").join("Greeter.agi"),
            "module App.Services.Greeter\nimport App.Services.DoesNotExist\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let errs = parse(&source).unwrap_err();
        let missing = errs
            .iter()
            .find(|err| err.code == "E3001")
            .expect("missing-module diagnostic");
        let rendered = missing.render(&source);
        assert!(
            rendered.contains("Greeter.agi:2:1"),
            "diagnostic should point at the importing module, got:\n{rendered}"
        );
        assert!(rendered.contains("import App.Services.DoesNotExist"));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn cyclic_import_returns_diagnostic() {
        let root = unique_temp_dir("cyclic-import");
        fs::create_dir_all(root.join("app").join("Services")).unwrap();
        fs::write(
            root.join("agilang.toml"),
            "[project]\nname='demo'\nversion='0.1.0'\n\n[application]\nentry='app/Main.agi'\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Main.agi"),
            "module App.Main\nimport App.Services.A\n\nfn main() -> i32:\n    return helper()\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Services").join("A.agi"),
            "module App.Services.A\nimport App.Services.B\n\nfn helper() -> i32:\n    return helper_b()\n",
        )
        .unwrap();
        fs::write(
            root.join("app").join("Services").join("B.agi"),
            "module App.Services.B\nimport App.Services.A\n\nfn helper_b() -> i32:\n    return 1\n",
        )
        .unwrap();

        let source = SourceFile::load(root.join("app").join("Main.agi")).unwrap();
        let errs = parse(&source).unwrap_err();
        assert!(errs.iter().any(|err| err.code == "E3002"));
        fs::remove_dir_all(root).ok();
    }

    fn error_codes(source: &str) -> Vec<String> {
        hir(&SourceFile::new("test.agi", source))
            .err()
            .unwrap_or_default()
            .iter()
            .map(|e| e.code.to_string())
            .collect()
    }

    #[test]
    fn mistakes_in_classes_are_reported() {
        let main = "fn main() -> void:\n";
        let point = "class Point:\n    x: i64\n    fn up(n: i64) -> void:\n        self.x += n\n";
        let with_main =
            |body: &str| error_codes(&format!("{point}{main}    let p = Point(1)\n{body}"));
        assert!(with_main("    p.up(2)\n").is_empty());
        assert_eq!(with_main("    p.down(2)\n"), ["E2015"]);
        assert_eq!(with_main("    p.up()\n"), ["E2002"]);
        assert_eq!(with_main("    p.up(\"a\")\n"), ["E2003"]);
        for (class, code) in [
            ("class A extends B:\n    x: i64\n", "E180"),
            ("class A extends A:\n    x: i64\n", "E181"),
            ("class A:\n    x: i64\n    x: i64\n", "E182"),
            (
                "class A:\n    x: i64\n    fn f() -> void:\n        super.f()\n",
                "E183",
            ),
            (
                "enum K:\n    One\nclass A:\n    k: K\n    fn init():\n        return\n",
                "E184",
            ),
            ("class A:\n    x: i64\n    y = 2\n", "E185"),
            ("class A:\n    a: A\n", "E186"),
        ] {
            let found = error_codes(&format!("{class}{main}    print(1)\n"));
            assert!(found.contains(&code.to_string()), "{class}: {found:?}");
        }
    }

    #[test]
    fn small_number_literals_must_fit() {
        let let_value = |ty: &str, value: &str| {
            error_codes(&format!("fn main() -> void:\n    let x: {ty} = {value}\n"))
        };
        for (ty, low, high) in [
            ("i8", -128, 127),
            ("u8", 0, 255),
            ("i16", -32768, 32767),
            ("u16", 0, 65535),
        ] {
            assert!(let_value(ty, &low.to_string()).is_empty());
            assert!(let_value(ty, &high.to_string()).is_empty());
            assert_eq!(let_value(ty, &(low - 1).to_string()), ["E2016"]);
            assert_eq!(let_value(ty, &(high + 1).to_string()), ["E2016"]);
        }
    }

    #[test]
    fn mistakes_with_generic_types_are_reported() {
        let first = |body: &str| {
            error_codes(&format!("fn main() -> void:\n{body}"))
                .first()
                .cloned()
        };
        for (body, code) in [
            ("    let xs = List()\n", "E2022"),
            ("    let xs: List = []\n", "E1004"),
            ("    let xs: List<Foo> = []\n", "E1004"),
            ("    let xs: List<i64> = [\"a\"]\n", "E2001"),
            ("    [\"a\"].push(3)\n", "E2003"),
            ("    [\"a\"].nothing()\n", "E2015"),
            ("    let f = fn(x) => x\n", "E2023"),
            ("    throw 5\n", "E2024"),
            ("    for i in range():\n        print(1)\n", "E2025"),
            ("    print([fn(x: i64) => x])\n", "E2026"),
            ("    let m = Map<bool, i64>()\n    m[1.5] = 2\n", "E2003"),
        ] {
            assert_eq!(first(body).as_deref(), Some(code), "{body}");
        }
        for (source, code) in [
            (
                "fn main() -> void:\n    try:\n        print(1)\n    print(2)\n",
                "E187",
            ),
            ("fn main() -> void:\n    let f = fn(x: i64) x\n", "E188"),
            ("fn main() -> void:\n    print(f\"{1 +}\")\n", "E189"),
        ] {
            assert_eq!(error_codes(source)[0], code, "{source}");
        }
    }

    #[test]
    fn own_classes_replace_the_standard_ones() {
        let source =
            "class List:\n    x: i64\nfn main() -> void:\n    let l = List(4)\n    print(l.x)\n";
        assert!(error_codes(source).is_empty());
    }

    #[test]
    fn standard_code_costs_nothing_until_it_is_used() {
        let source = SourceFile::new("test.agi", "fn main() -> void:\n    print(1)\n");
        let program = hir(&source).unwrap();
        assert_eq!(program.functions.len(), 1);
        assert!(program.structs.is_empty() && program.globals.is_empty());
    }
}
