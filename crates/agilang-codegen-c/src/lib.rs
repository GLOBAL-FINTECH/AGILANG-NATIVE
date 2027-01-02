use agilang_ir::{HirBinaryOp, HirExpr, HirProgram, HirStmt};
use agilang_types::Type;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

thread_local! {
    /// Functions whose first parameter is the address of an object.
    static METHODS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Calls of function values and the cells of functions used as values.
    static VALUES: RefCell<Vec<(String, String)>> = const { RefCell::new(vec![]) };
    /// Variables outside functions.
    static SHARED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Declarations of the variables that keep operands in order.
    static TEMPORARIES: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    static IN_METHOD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Numeric-list locals of the function being generated that `return` may hand
    /// back without a copy (see `fresh_list_locals`).
    static FRESH_LISTS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn is_numeric_list(ty: &Type) -> bool {
    matches!(ty, Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown)
}

/// Numeric-list locals that cannot alias anything but themselves: bound exactly
/// once by `let` to a call or list literal (a new list), never reassigned, never
/// copied into another binding, assignment, object literal or list literal, and
/// not shadowing a parameter. Returning one needs no copy: the function's scope
/// wrapper keeps the returned block (`agi_num_leave(mark, result.data)`).
/// Every other returned identifier is still cloned.
pub fn fresh_list_locals(params: &[String], body: &[HirStmt]) -> HashSet<String> {
    fn note_expr(e: &HirExpr, escaped: &mut HashSet<String>) {
        match e {
            HirExpr::ListLiteral(items, _, _) => {
                for item in items {
                    if let HirExpr::Identifier(name, _, _) = item {
                        escaped.insert(name.clone());
                    }
                    note_expr(item, escaped);
                }
            }
            HirExpr::ObjectLiteral(fields, _, _) => {
                for (_, value) in fields {
                    if let HirExpr::Identifier(name, _, _) = value {
                        escaped.insert(name.clone());
                    }
                    note_expr(value, escaped);
                }
            }
            HirExpr::MemberAccess { object, .. } => note_expr(object, escaped),
            HirExpr::Index { object, index, .. } => {
                note_expr(object, escaped);
                note_expr(index, escaped);
            }
            HirExpr::Call { callee, args, .. } => {
                note_expr(callee, escaped);
                for arg in args {
                    note_expr(arg, escaped);
                }
            }
            HirExpr::Binary { left, right, .. } => {
                note_expr(left, escaped);
                note_expr(right, escaped);
            }
            _ => {}
        }
    }
    fn walk(
        stmts: &[HirStmt],
        lets: &mut HashMap<String, (usize, bool)>,
        escaped: &mut HashSet<String>,
    ) {
        for stmt in stmts {
            match stmt {
                HirStmt::Let {
                    name, ty, value, ..
                } => {
                    let fresh = is_numeric_list(ty)
                        && matches!(value, HirExpr::Call { .. } | HirExpr::ListLiteral(..));
                    let entry = lets.entry(name.clone()).or_insert((0, true));
                    entry.0 += 1;
                    entry.1 &= fresh;
                    if let HirExpr::Identifier(other, _, _) = value {
                        escaped.insert(other.clone());
                    }
                    note_expr(value, escaped);
                }
                HirStmt::Assign { target, value, .. } => {
                    if let HirExpr::Identifier(name, _, _) = target {
                        escaped.insert(name.clone());
                    }
                    if let HirExpr::Identifier(other, _, _) = value {
                        escaped.insert(other.clone());
                    }
                    note_expr(target, escaped);
                    note_expr(value, escaped);
                }
                HirStmt::Return {
                    value: Some(value), ..
                } => note_expr(value, escaped),
                HirStmt::Return { value: None, .. }
                | HirStmt::Break { .. }
                | HirStmt::Continue { .. } => {}
                HirStmt::If {
                    condition,
                    then_body,
                    else_body,
                    ..
                } => {
                    note_expr(condition, escaped);
                    walk(then_body, lets, escaped);
                    walk(else_body, lets, escaped);
                }
                HirStmt::Match { subject, arms, .. } => {
                    note_expr(subject, escaped);
                    for arm in arms {
                        walk(&arm.body, lets, escaped);
                    }
                }
                HirStmt::While {
                    condition, body, ..
                } => {
                    note_expr(condition, escaped);
                    walk(body, lets, escaped);
                }
                HirStmt::ForIn { iterable, body, .. } => {
                    if let HirExpr::Identifier(name, _, _) = iterable {
                        escaped.insert(name.clone());
                    }
                    note_expr(iterable, escaped);
                    walk(body, lets, escaped);
                }
                HirStmt::Expr(e) => note_expr(e, escaped),
            }
        }
    }
    let mut lets = HashMap::new();
    let mut escaped = HashSet::new();
    walk(body, &mut lets, &mut escaped);
    lets.into_iter()
        .filter(|(name, (count, fresh))| {
            *count == 1 && *fresh && !escaped.contains(name) && !params.contains(name)
        })
        .map(|(name, _)| name)
        .collect()
}

pub fn generate(program: &HirProgram) -> String {
    let mut out = String::new();
    out.push_str("#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)\n");
    out.push_str("#define _POSIX_C_SOURCE 200809L\n#endif\n");
    // On macOS _POSIX_C_SOURCE hides BSD types (u_int, u_char) that
    // <sys/sysctl.h> and the Mach headers need; _DARWIN_C_SOURCE keeps them.
    out.push_str("#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)\n");
    out.push_str("#define _DARWIN_C_SOURCE\n#endif\n");
    out.push_str("#include <stdint.h>\n");
    out.push_str("#include <stdio.h>\n");
    out.push_str("#include <stdbool.h>\n\n");
    out.push_str("#include <math.h>\n\n");
    out.push_str("#include <string.h>\n\n");
    out.push_str("#include <stdlib.h>\n\n");

    out.push_str(FAILING);

    out.push_str("typedef struct {\n");
    out.push_str("    double* data;\n");
    out.push_str("    size_t length;\n");
    out.push_str("    size_t capacity;\n");
    out.push_str("    bool owns_data;\n");
    out.push_str("} agi_list_f64;\n\n");

    out.push_str("typedef struct {\n");
    out.push_str("    agi_list_f64* data;\n");
    out.push_str("    size_t length;\n");
    out.push_str("    size_t capacity;\n");
    out.push_str("    bool owns_data;\n");
    out.push_str("} agi_list_list_f64;\n\n");

    for enum_decl in &program.enums {
        out.push_str("typedef enum {\n");
        for (index, variant) in enum_decl.variants.iter().enumerate() {
            let suffix = if index + 1 == enum_decl.variants.len() {
                ""
            } else {
                ","
            };
            out.push_str(&format!(
                "    {}_{}{}\n",
                enum_decl.name, variant.name, suffix
            ));
        }
        out.push_str(&format!("}} {};\n\n", enum_decl.name));
    }

    // Named first, so that a struct can hold pointers to any other.
    for struct_decl in &program.structs {
        let word = if struct_decl.union { "union" } else { "struct" };
        out.push_str(&format!("typedef {word} {0} {0};\n", struct_decl.name));
    }
    for struct_decl in structs_in_order(program) {
        let word = if struct_decl.union { "union" } else { "struct" };
        out.push_str(&format!("{word} {} {{\n", struct_decl.name));
        for field in &struct_decl.fields {
            let size = match field.count {
                0 => String::new(),
                count => format!("[{count}]"),
            };
            let ty = c_type(&field.ty);
            let name = c_field(&field.name);
            out.push_str(&format!("    {ty} {name}{size};\n"));
        }
        out.push_str("};\n\n");
    }

    // Another name inside this file, because its own can be known already.
    if !program.externs.is_empty() {
        out.push_str("#ifdef __APPLE__\n#define AGI_C(name) __asm__(\"_\" name)\n#elif defined(_MSC_VER)\n#define AGI_C(name)\n#else\n#define AGI_C(name) __asm__(name)\n#endif\n");
    }
    for function in &program.externs {
        let name = &function.name;
        let params: Vec<String> = function.params.iter().map(c_type).collect();
        out.push_str(&format!(
            "extern {} {name}_agi({}) AGI_C(\"{name}\");\n",
            c_type(&function.return_type),
            if params.is_empty() {
                "void".into()
            } else {
                params.join(", ")
            }
        ));
        out.push_str(&format!(
            "#ifdef _MSC_VER\n#pragma comment(linker, \"/alternatename:{name}_agi={name}\")\n#pragma comment(linker, \"/include:{name}\")\n#endif\n"
        ));
    }

    // Declare the runtime print function
    out.push_str("// Linked AGILANG runtime ABI\n");
    out.push_str("extern void agi_print(const char* msg);\n");
    out.push_str("extern const char* agi_http_get(const char* url);\n");
    out.push_str("extern const char* agi_http_post(const char* url, const char* body);\n");
    out.push_str("extern const char* agi_http_get_json(const char* url);\n");
    out.push_str("extern const char* agi_http_post_json(const char* url, const char* body);\n");
    out.push_str("extern const char* agi_http_request_json(const char* request_json);\n\n");
    out.push_str(include_str!("string_scope.h"));
    out.push_str(include_str!("integer_remainder.h"));
    out.push_str(include_str!("integer_shift.h"));
    out.push_str("#if defined(__GNUC__) || defined(__clang__)\n#define AGI_ALIAS __attribute__((may_alias))\n#else\n#define AGI_ALIAS\n#endif\n");
    out.push_str("static const char* agi_string_concat(const char* left, const char* right) {\n");
    out.push_str("    if (!left) left = \"\";\n");
    out.push_str("    if (!right) right = \"\";\n");
    out.push_str("    size_t left_len = strlen(left);\n");
    out.push_str("    size_t right_len = strlen(right);\n");
    out.push_str("    if (left_len == SIZE_MAX || right_len > SIZE_MAX - left_len - 1) abort();\n");
    out.push_str("    char* out = agi_str_alloc(left_len + right_len + 1);\n");
    out.push_str("    if (!out) { fputs(\"agilang: out of memory\\n\", stderr); abort(); }\n");
    out.push_str("    memcpy(out, left, left_len);\n");
    out.push_str("    memcpy(out + left_len, right, right_len + 1);\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");
    out.push_str("static int agi_string_compare(const char* left, const char* right) {\n");
    out.push_str("    return strcmp(left ? left : \"\", right ? right : \"\");\n");
    out.push_str("}\n\n");
    out.push_str("static char* agi_json_escape_and_quote(const char* input) {\n");
    out.push_str("    if (!input) input = \"\";\n");
    out.push_str("    size_t len = 2;\n");
    out.push_str("    for (const unsigned char* p = (const unsigned char*)input; *p; ++p) {\n");
    out.push_str("        switch (*p) {\n");
    out.push_str("            case '\\\\': case '\"': case '\\n': case '\\r': case '\\t': len += 2; break;\n");
    out.push_str("            default: len += 1; break;\n");
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("    char* out = agi_str_alloc(len + 1);\n");
    out.push_str("    if (!out) return NULL;\n");
    out.push_str("    size_t i = 0;\n");
    out.push_str("    out[i++] = '\"';\n");
    out.push_str("    for (const unsigned char* p = (const unsigned char*)input; *p; ++p) {\n");
    out.push_str("        switch (*p) {\n");
    out.push_str("            case '\\\\': out[i++]='\\\\'; out[i++]='\\\\'; break;\n");
    out.push_str("            case '\"': out[i++]='\\\\'; out[i++]='\"'; break;\n");
    out.push_str("            case '\\n': out[i++]='\\\\'; out[i++]='n'; break;\n");
    out.push_str("            case '\\r': out[i++]='\\\\'; out[i++]='r'; break;\n");
    out.push_str("            case '\\t': out[i++]='\\\\'; out[i++]='t'; break;\n");
    out.push_str("            default: out[i++]=(char)(*p); break;\n");
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("    out[i++] = '\"';\n");
    out.push_str("    out[i] = '\\0';\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");
    out.push_str(
        "static char* agi_json_object(const char** keys, const char** values, size_t count) {\n",
    );
    out.push_str("    size_t len = 2;\n");
    out.push_str("    for (size_t i = 0; i < count; ++i) {\n");
    out.push_str("        len += strlen(keys[i]) + strlen(values[i]) + 4;\n");
    out.push_str("        if (i + 1 < count) len += 1;\n");
    out.push_str("    }\n");
    out.push_str("    char* out = agi_str_alloc(len + 1);\n");
    out.push_str("    if (!out) return NULL;\n");
    out.push_str("    size_t pos = 0;\n");
    out.push_str("    out[pos++] = '{';\n");
    out.push_str("    for (size_t i = 0; i < count; ++i) {\n");
    out.push_str("        out[pos++] = '\"';\n");
    out.push_str("        size_t key_len = strlen(keys[i]);\n");
    out.push_str("        memcpy(out + pos, keys[i], key_len);\n");
    out.push_str("        pos += key_len;\n");
    out.push_str("        out[pos++] = '\"';\n");
    out.push_str("        out[pos++] = ':';\n");
    out.push_str("        size_t value_len = strlen(values[i]);\n");
    out.push_str("        memcpy(out + pos, values[i], value_len);\n");
    out.push_str("        pos += value_len;\n");
    out.push_str("        if (i + 1 < count) out[pos++] = ',';\n");
    out.push_str("    }\n");
    out.push_str("    out[pos++] = '}';\n");
    out.push_str("    out[pos] = '\\0';\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");
    out.push_str("static char* agi_json_array(const char** values, size_t count) {\n");
    out.push_str("    size_t len = 2;\n");
    out.push_str("    for (size_t i = 0; i < count; ++i) {\n");
    out.push_str("        len += strlen(values[i]);\n");
    out.push_str("        if (i + 1 < count) len += 1;\n");
    out.push_str("    }\n");
    out.push_str("    char* out = agi_str_alloc(len + 1);\n");
    out.push_str("    if (!out) return NULL;\n");
    out.push_str("    size_t pos = 0;\n");
    out.push_str("    out[pos++] = '[';\n");
    out.push_str("    for (size_t i = 0; i < count; ++i) {\n");
    out.push_str("        size_t value_len = strlen(values[i]);\n");
    out.push_str("        memcpy(out + pos, values[i], value_len);\n");
    out.push_str("        pos += value_len;\n");
    out.push_str("        if (i + 1 < count) out[pos++] = ',';\n");
    out.push_str("    }\n");
    out.push_str("    out[pos++] = ']';\n");
    out.push_str("    out[pos] = '\\0';\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");
    out.push_str("static char* agi_json_i64(int64_t value) {\n");
    out.push_str("    char buffer[32];\n");
    out.push_str("    snprintf(buffer, sizeof(buffer), \"%lld\", (long long)value);\n");
    out.push_str("    size_t len = strlen(buffer);\n");
    out.push_str("    char* out = agi_str_alloc(len + 1);\n");
    out.push_str("    if (!out) return NULL;\n");
    out.push_str("    memcpy(out, buffer, len + 1);\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");
    out.push_str("static char* agi_json_f64(double value) {\n");
    out.push_str("    char buffer[64];\n");
    out.push_str("    snprintf(buffer, sizeof(buffer), \"%.17g\", value);\n");
    out.push_str("    size_t len = strlen(buffer);\n");
    out.push_str("    char* out = agi_str_alloc(len + 1);\n");
    out.push_str("    if (!out) return NULL;\n");
    out.push_str("    memcpy(out, buffer, len + 1);\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");
    out.push_str("static void agi_print_i64(int64_t value) {\n");
    out.push_str("    char buffer[32];\n");
    out.push_str("    snprintf(buffer, sizeof(buffer), \"%lld\", (long long)value);\n");
    out.push_str("    agi_print(buffer);\n");
    out.push_str("}\n\n");
    out.push_str("static void agi_print_u64(uint64_t value) {\n");
    out.push_str("    char buffer[32];\n");
    out.push_str("    snprintf(buffer, sizeof(buffer), \"%llu\", (unsigned long long)value);\n");
    out.push_str("    agi_print(buffer);\n");
    out.push_str("}\n\n");
    out.push_str("static void agi_print_f64(double value) {\n");
    out.push_str("    char buffer[32];\n");
    out.push_str("    snprintf(buffer, sizeof(buffer), \"%.17g\", value);\n");
    out.push_str("    agi_print(buffer);\n");
    out.push_str("}\n\n");
    out.push_str("static void agi_print_bool(bool value) {\n");
    out.push_str("    agi_print(value ? \"true\" : \"false\");\n");
    out.push_str("}\n\n");

    out.push_str(include_str!("numeric_strings.h"));

    out.push_str("static int agi_cmp_f64(const void* a, const void* b) {\n");
    out.push_str("    double da = *(const double*)a;\n");
    out.push_str("    double db = *(const double*)b;\n");
    out.push_str("    return (da > db) - (da < db);\n");
    out.push_str("}\n\n");

    out.push_str(include_str!("list_scope.h"));
    out.push_str(include_str!("nested_scope.h"));
    out.push_str(include_str!("numeric_lists.h"));

    out.push_str("static double agi_stats_sum(const double* xs, size_t n) {\n");
    out.push_str("    double acc = 0.0;\n");
    out.push_str("    for (size_t i = 0; i < n; ++i) acc += xs[i];\n");
    out.push_str("    return acc;\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_product(const double* xs, size_t n) {\n");
    out.push_str("    double acc = 1.0;\n");
    out.push_str("    for (size_t i = 0; i < n; ++i) acc *= xs[i];\n");
    out.push_str("    return acc;\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_mean(const double* xs, size_t n) {\n");
    out.push_str("    return n == 0 ? NAN : (agi_stats_sum(xs, n) / (double)n);\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_variance(const double* xs, size_t n) {\n");
    out.push_str("    if (n == 0) return NAN;\n");
    out.push_str("    double m = agi_stats_mean(xs, n);\n");
    out.push_str("    double acc = 0.0;\n");
    out.push_str("    for (size_t i = 0; i < n; ++i) {\n");
    out.push_str("        double d = xs[i] - m;\n");
    out.push_str("        acc += d * d;\n");
    out.push_str("    }\n");
    out.push_str("    return acc / (double)n;\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_stddev(const double* xs, size_t n) {\n");
    out.push_str("    return sqrt(agi_stats_variance(xs, n));\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_median(const double* xs, size_t n) {\n");
    out.push_str("    if (n == 0) return NAN;\n");
    out.push_str("    double* copy = (double*)malloc(sizeof(double) * n);\n");
    out.push_str("    if (!copy) return NAN;\n");
    out.push_str("    for (size_t i = 0; i < n; ++i) copy[i] = xs[i];\n");
    out.push_str("    qsort(copy, n, sizeof(double), agi_cmp_f64);\n");
    out.push_str(
        "    double out = (n % 2 == 1) ? copy[n / 2] : (copy[n / 2 - 1] + copy[n / 2]) / 2.0;\n",
    );
    out.push_str("    free(copy);\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_quantile(const double* xs, size_t n, double q) {\n");
    out.push_str("    if (n == 0) return NAN;\n");
    out.push_str("    if (q < 0.0) q = 0.0;\n");
    out.push_str("    if (q > 1.0) q = 1.0;\n");
    out.push_str("    double* copy = (double*)malloc(sizeof(double) * n);\n");
    out.push_str("    if (!copy) return NAN;\n");
    out.push_str("    for (size_t i = 0; i < n; ++i) copy[i] = xs[i];\n");
    out.push_str("    qsort(copy, n, sizeof(double), agi_cmp_f64);\n");
    out.push_str("    double pos = q * (double)(n - 1);\n");
    out.push_str("    size_t lo = (size_t)floor(pos);\n");
    out.push_str("    size_t hi = (size_t)ceil(pos);\n");
    out.push_str("    double t = pos - (double)lo;\n");
    out.push_str("    double out = copy[lo] + (copy[hi] - copy[lo]) * t;\n");
    out.push_str("    free(copy);\n");
    out.push_str("    return out;\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_percentile(const double* xs, size_t n, double p) {\n");
    out.push_str("    return agi_stats_quantile(xs, n, p / 100.0);\n");
    out.push_str("}\n\n");

    out.push_str("static double agi_stats_mode_or_nan(const double* xs, size_t n) {\n");
    out.push_str("    if (n == 0) return NAN;\n");
    out.push_str("    double* copy = (double*)malloc(sizeof(double) * n);\n");
    out.push_str("    if (!copy) return NAN;\n");
    out.push_str("    for (size_t i = 0; i < n; ++i) copy[i] = xs[i];\n");
    out.push_str("    qsort(copy, n, sizeof(double), agi_cmp_f64);\n");
    out.push_str("    size_t best_count = 1;\n");
    out.push_str("    size_t cur_count = 1;\n");
    out.push_str("    double best_value = copy[0];\n");
    out.push_str("    for (size_t i = 1; i < n; ++i) {\n");
    out.push_str("        if (copy[i] == copy[i - 1]) {\n");
    out.push_str("            cur_count += 1;\n");
    out.push_str("        } else {\n");
    out.push_str("            if (cur_count > best_count) {\n");
    out.push_str("                best_count = cur_count;\n");
    out.push_str("                best_value = copy[i - 1];\n");
    out.push_str("            }\n");
    out.push_str("            cur_count = 1;\n");
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("    if (cur_count > best_count) {\n");
    out.push_str("        best_count = cur_count;\n");
    out.push_str("        best_value = copy[n - 1];\n");
    out.push_str("    }\n");
    out.push_str("    free(copy);\n");
    out.push_str("    return best_count > 1 ? best_value : NAN;\n");
    out.push_str("}\n\n");

    let functions_start = out.len();

    // The semantic pass permits local functions to shadow native builtins.
    // Rebind calls only after the runtime helpers themselves have been defined.
    for func in &program.functions {
        let name = &func.name;
        if is_io_intrinsic(name) {
            out.push_str(&format!("#define agi_io_{name} {name}_agi\n"));
        }
    }

    for global in &program.globals {
        let value = match &global.value {
            HirExpr::Call { .. } => "{0}".into(),
            value => generate_expr(value),
        };
        out.push_str(&format!(
            "static {} {}_v = {value};\n",
            c_type(&global.ty),
            global.name
        ));
    }

    // Forward declarations of custom functions
    for func in &program.functions {
        out.push_str(&format!("{} {}_agi(", c_type(&func.return_type), func.name));
        out.push_str(&c_params(func, |_, name| format!("{name}_v")));
        out.push_str(");\n");
    }
    out.push('\n');

    // A wrapper gives early returns one cleanup path. Composite return
    // values can carry nested pointers, so leave them in the caller's scope.
    // Functions that cannot allocate numeric, text or nested storage skip the
    // wrapper. PR17 measured a 2.3x slowdown from unnecessary thread-local
    // scope bookkeeping in tight numeric loops.
    SHARED.with(|s| *s.borrow_mut() = program.globals.iter().map(|g| g.name.clone()).collect());
    METHODS.with(|m| {
        *m.borrow_mut() = program
            .functions
            .iter()
            .filter(|f| f.is_method())
            .map(|f| f.name.clone())
            .collect();
    });
    let bodies: Vec<String> = program
        .functions
        .iter()
        .map(|func| {
            let params: Vec<String> = func.params.iter().map(|p| p.name.clone()).collect();
            let fresh = fresh_list_locals(&params, &func.body);
            FRESH_LISTS.with(|f| *f.borrow_mut() = fresh);
            IN_METHOD.set(func.is_method());
            let body: String = func
                .body
                .iter()
                .map(|stmt| generate_stmt(stmt, 4))
                .collect();
            FRESH_LISTS.with(|f| f.borrow_mut().clear());
            IN_METHOD.set(false);
            let temporaries = TEMPORARIES.with(|t| t.take().concat());
            temporaries + &body
        })
        .collect();
    if bodies.iter().any(|body| body.contains("agi_arena_")) {
        out.push_str(include_str!("arena.h"));
    }
    let allocating = functions_that_may_allocate(program, &bodies);
    let keeping = program.keeping();
    let mut values = VALUES.with(|v| std::mem::take(&mut *v.borrow_mut()));
    values.sort();
    values.dedup();
    for (_, code) in values {
        out.push_str(&code);
    }
    for (index, func) in program.functions.iter().enumerate() {
        let ret = c_type(&func.return_type);
        let name = &func.name;
        let list = ret == "agi_list_f64";
        let string = func.return_type == Type::String;
        let scoped = allocating[index]
            && !keeping.contains(func.name.as_str())
            && (list
                || string
                || func.return_type.is_numeric()
                || matches!(func.return_type, Type::Void | Type::Bool));
        if scoped {
            out.push_str(&format!("static {ret} agi_body_{name}("));
        } else {
            out.push_str(&format!("{ret} {name}_agi("));
        }
        out.push_str(&c_params(func, |_, name| format!("{name}_v")));
        out.push_str(") {\n");
        out.push_str(&bodies[index]);
        out.push_str("}\n\n");
        if scoped {
            let mut args = Vec::new();
            out.push_str(&format!("{ret} {name}_agi("));
            out.push_str(&c_params(func, |i, _| {
                args.push(format!("agi_arg_{i}"));
                format!("agi_arg_{i}")
            }));
            out.push_str(") {\n    agi_num_block *mark = agi_num_top;\n    agi_str_block *str_mark = agi_str_top;\n    agi_nested_block *nested_mark = agi_nested_top;\n");
            let call = format!("agi_body_{name}({})", args.join(", "));
            if func.return_type == Type::Void {
                out.push_str(&format!("    {call};\n    agi_nested_leave(nested_mark);\n    agi_num_leave(mark, NULL);\n    agi_str_leave(str_mark, NULL);\n"));
            } else {
                let keep = if list { "result.data" } else { "NULL" };
                out.push_str(&format!("    {ret} result = {call};\n"));
                out.push_str("    agi_nested_leave(nested_mark);\n");
                out.push_str(&format!("    agi_num_leave(mark, {keep});\n"));
                let keep_text = if string { "result" } else { "NULL" };
                out.push_str(&format!("    agi_str_leave(str_mark, {keep_text});\n"));
                out.push_str("    return result;\n");
            }
            out.push_str("}\n\n");
        }
    }

    let main_return_type = program
        .functions
        .iter()
        .find(|func| func.name == "main")
        .map(|func| &func.return_type);

    // Generate C main standard entry point
    out.push_str("// Standard C Main Entry Point\n");
    out.push_str("int32_t agilang_main(void) {\n");
    match main_return_type {
        Some(Type::Void) | None => {
            out.push_str("    main_agi();\n");
            out.push_str("    return 0;\n");
        }
        _ => {
            out.push_str("    return (int32_t)main_agi();\n");
        }
    }
    out.push_str("}\n\n");
    if out[functions_start..].contains("agi_io_") {
        if out[functions_start..].contains("agi_io_agidb_") {
            out.insert_str(functions_start, include_str!("agidb_.h"));
        }
        if ["agi_io_task_", "agi_io_chan_", "agi_io_atomic_"]
            .iter()
            .any(|prefix| out[functions_start..].contains(*prefix))
        {
            out.insert_str(functions_start, include_str!("task_.h"));
        }
        if out[functions_start..].contains("agi_io_tensor_") {
            out.insert_str(functions_start, include_str!("tensor_.h"));
        }
        if out[functions_start..].contains("agi_io_ad_") {
            out.insert_str(functions_start, include_str!("autograd.h"));
        }
        if [
            "agi_io_http_download",
            "agi_io_gz_decompress",
            "agi_io_bz2_decompress",
        ]
        .iter()
        .any(|name| out[functions_start..].contains(*name))
        {
            out.insert_str(functions_start, include_str!("fetch_.h"));
        }
        // Only programs that use device tensors reference their ABI symbols.
        if out[functions_start..].contains("agi_io_gpu_tensor_") {
            out.insert_str(functions_start, include_str!("gpu_tensor.h"));
        }
        if out[functions_start..].contains("agi_io_audio_")
            || out[functions_start..].contains("agi_io_voice_")
        {
            out.insert_str(functions_start, include_str!("audio_.h"));
        }
        if out[functions_start..].contains("agi_io_hw_") {
            out.insert_str(functions_start, include_str!("hw_.h"));
        }
        if [
            "_mem_",
            "_text_at",
            "_text_copy",
            "_region_",
            "_float_bits",
            "_stream_",
            "_unix_time",
            "_process_",
            "_file_remove",
            "_random_fill",
        ]
        .iter()
        .any(|part| out[functions_start..].contains(&format!("agi_io{part}")))
            || out[functions_start..].contains("agi_io_bits_float")
        {
            out.insert_str(functions_start, include_str!("system_.h"));
        }
        if out[functions_start..].contains("agi_io_co_") {
            out.insert_str(functions_start, include_str!("co_.h"));
        }
        if out[functions_start..].contains("agi_io_net_") {
            out.insert_str(functions_start, include_str!("net_.h"));
        }
        if ["agi_io_vec_", "agi_io_cpu_count"]
            .iter()
            .any(|name| out[functions_start..].contains(name))
        {
            out.insert_str(functions_start, include_str!("vec_.h"));
        }
        if out[functions_start..].contains("agi_io_sys_memory") {
            out.insert_str(functions_start, include_str!("system_memory.h"));
        }
        out.insert_str(functions_start, include_str!("handle_ids.h"));
        let native_io = include_str!("native_io.h")
            .replace("#include \"file_cache.h\"", include_str!("file_cache.h"));
        out.insert_str(functions_start, &native_io);
        out.push_str("int main(int argc, char **argv) {\n");
        out.push_str("    agi_argc = argc; agi_argv = argv;\n");
    } else {
        out.push_str("int main(void) {\n");
    }
    out.push_str("    int status = (int)agilang_main();\n");
    out.push_str("#ifdef AGI_AUDIO_THREAD_CLEANUP\n    if (!agi_audio_cleanup_thread() && status == 0) status = 2;\n#endif\n");
    out.push_str("#ifdef AGI_TENSOR_THREAD_CLEANUP\n    agi_tensor_cleanup_thread();\n#endif\n");
    out.push_str("#ifdef AGI_FILE_CACHE_THREAD_CLEANUP\n    agi_cache_clear();\n#endif\n");
    out.push_str("    agi_nested_leave(NULL);\n    agi_num_leave(NULL,NULL);\n    agi_str_leave(NULL,NULL);\n    return status;\n");
    out.push_str("}\n");

    // Only programs that call the GPU builtin reference the accelerator ABI,
    // so older runtime libraries keep linking everything else.
    if out[functions_start..].contains("agi_gpu_matmul_f64(") {
        out.insert_str(functions_start, GPU_MATMUL_HELPER);
    }

    // Errors that can be caught, and what tasks need. This changes the text
    // before `functions_start`, so nothing may be inserted there after it.
    let used = |out: &str, names: &[&str]| names.iter().any(|name| out.contains(name));
    let tasks = used(&out[functions_start..], &["agi_io_co_"]);
    if tasks
        || used(
            &out[functions_start..],
            &["agi_try(", "agi_throw(", "agi_error_"],
        )
    {
        out = out.replacen(FAILING, ERRORS, 1);
    }

    out
}

const FAILING: &str = include_str!("failing.h");
const ERRORS: &str = include_str!("errors_.h");
const GPU_MATMUL_HELPER: &str = include_str!("gpu_matmul.h");

/// A field with a name that C, or a header of a C library, uses itself.
fn c_field(name: &str) -> String {
    const TAKEN: &[&str] = &[
        "auto",
        "break",
        "case",
        "char",
        "const",
        "continue",
        "default",
        "do",
        "double",
        "else",
        "enum",
        "extern",
        "float",
        "for",
        "goto",
        "if",
        "inline",
        "int",
        "long",
        "register",
        "restrict",
        "return",
        "short",
        "signed",
        "sizeof",
        "static",
        "struct",
        "switch",
        "typedef",
        "union",
        "unsigned",
        "void",
        "volatile",
        "while",
        "bool",
        "true",
        "false",
        "near",
        "far",
        "small",
        "interface",
        "errno",
        "stdin",
        "stdout",
        "stderr",
        "min",
        "max",
        "unix",
        "linux",
        "assert",
        "complex",
        "I",
    ];
    match TAKEN.contains(&name) {
        true => format!("{name}_"),
        false => name.to_string(),
    }
}

/// C needs a struct before the structs that contain it.
fn structs_in_order(program: &HirProgram) -> Vec<&agilang_ir::HirStruct> {
    fn add<'a>(
        program: &'a HirProgram,
        decl: &'a agilang_ir::HirStruct,
        open: &mut Vec<&'a str>,
        out: &mut Vec<&'a agilang_ir::HirStruct>,
    ) {
        if open.contains(&decl.name.as_str()) {
            return;
        }
        open.push(&decl.name);
        for field in &decl.fields {
            if let Type::Struct(name) = &field.ty {
                if let Some(inner) = program.structs.iter().find(|s| s.name == *name) {
                    add(program, inner, open, out);
                }
            }
        }
        out.push(decl);
    }
    let (mut open, mut out) = (vec![], vec![]);
    for decl in &program.structs {
        add(program, decl, &mut open, &mut out);
    }
    out
}

fn c_type(ty: &Type) -> String {
    match ty {
        Type::I8 => "int8_t".to_string(),
        Type::I16 => "int16_t".to_string(),
        Type::U8 => "uint8_t".to_string(),
        Type::U16 => "uint16_t".to_string(),
        Type::I32 => "int32_t".to_string(),
        Type::I64 => "int64_t".to_string(),
        Type::U32 => "uint32_t".to_string(),
        Type::U64 | Type::UIntPtr | Type::PhysAddr | Type::VirtAddr | Type::Handle(_) => {
            "uint64_t".to_string()
        }
        Type::F32 => "float".to_string(),
        Type::F64 => "double".to_string(),
        Type::Bool => "bool".to_string(),
        Type::String => "const char*".to_string(),
        Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown => {
            "agi_list_f64".to_string()
        }
        Type::List(inner) if matches!(inner.as_ref(), Type::List(n) if n.is_numeric() || n.as_ref() == &Type::Unknown) => {
            "agi_list_list_f64".to_string()
        }
        Type::Optional(inner) => c_type(inner),
        Type::Pointer(inner) if inner.as_ref() != &Type::Unknown => format!("{}*", c_type(inner)),
        Type::Struct(name) => name.clone(),
        Type::Enum(name) => name.clone(),
        Type::Void => "void".to_string(),
        _ => "void*".to_string(),
    }
}

fn generate_stmt(stmt: &HirStmt, indent: usize) -> String {
    let ind = " ".repeat(indent);
    match stmt {
        HirStmt::Let {
            name, ty, value, ..
        } => {
            let name = format!("{name}_v");
            format!(
                "{}{} {} = {};\n",
                ind,
                c_type(ty),
                name,
                generate_expr(value)
            )
        }
        HirStmt::Return { value, .. } => {
            if let Some(val) = value {
                if matches!(val.ty(), Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown)
                {
                    if matches!(val, HirExpr::Call { .. } | HirExpr::ListLiteral(..)) {
                        return format!("{ind}return {};\n", generate_expr(val));
                    }
                    if let HirExpr::Identifier(name, _, _) = val {
                        if FRESH_LISTS.with(|f| f.borrow().contains(name)) {
                            return format!("{ind}return {};\n", generate_expr(val));
                        }
                    }
                    return format!(
                        "{}return agi_list_clone_value_f64({});\n",
                        ind,
                        generate_expr(val)
                    );
                }
                format!("{}return {};\n", ind, generate_expr(val))
            } else {
                format!("{}return;\n", ind)
            }
        }
        HirStmt::Break { .. } => format!("{}break;\n", ind),
        HirStmt::Continue { .. } => format!("{}continue;\n", ind),
        // The value comes first: making it can move what the target names.
        HirStmt::Assign {
            target,
            value,
            span,
        } if !matches!(target, HirExpr::Identifier(..))
            && effects(value).0
            && !matches!(c_type(value.ty()).as_str(), "void" | "void*") =>
        {
            let ty = value.ty().clone();
            let first = format!(
                "{ind}    {} agi_first_v = {};\n",
                c_type(&ty),
                generate_expr(value)
            );
            let rest = HirStmt::Assign {
                target: target.clone(),
                value: HirExpr::Identifier("agi_first".into(), ty, *span),
                span: *span,
            };
            format!(
                "{ind}{{\n{first}{}{ind}}}\n",
                generate_stmt(&rest, indent + 4)
            )
        }
        HirStmt::Assign { target, value, .. } => match target {
            HirExpr::Identifier(..) => {
                format!(
                    "{ind}{} = {};\n",
                    generate_expr(target),
                    generate_expr(value)
                )
            }
            HirExpr::Index { object, index, .. } if matches!(object.ty(), Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown) =>
            {
                format!(
                    "{}if (!agi_list_set_f64({}, (int64_t)({}), (double)({}))) {{ agi_fail(\"array index out of bounds\"); }}\n",
                    ind,
                    generate_expr(object),
                    generate_expr(index),
                    generate_expr(value)
                )
            }
            HirExpr::MemberAccess { object, member, .. } => {
                format!(
                    "{}{}.{} = {};\n",
                    ind,
                    generate_expr(object),
                    c_field(member),
                    generate_expr(value)
                )
            }
            HirExpr::Index { object, .. } if matches!(object.ty(), Type::Pointer(_)) => {
                format!(
                    "{ind}{} = {};\n",
                    generate_expr(target),
                    generate_expr(value)
                )
            }
            _ => format!(
                "{}\n#error \"AGILANG native backend: unsupported assignment target\"\n",
                ind
            ),
        },
        HirStmt::Expr(expr) => {
            format!("{}{};\n", ind, generate_expr(expr))
        }
        HirStmt::If {
            condition,
            then_body,
            else_body,
            ..
        } => {
            let mut out = format!("{}if ({}) {{\n", ind, generate_expr(condition));
            for stmt in then_body {
                out.push_str(&generate_stmt(stmt, indent + 4));
            }
            out.push_str(&format!("{}}}", ind));
            if !else_body.is_empty() {
                out.push_str(" else {\n");
                for stmt in else_body {
                    out.push_str(&generate_stmt(stmt, indent + 4));
                }
                out.push_str(&format!("{}}}", ind));
            }
            out.push('\n');
            out
        }
        HirStmt::Match { subject, arms, .. } => {
            let mut out = format!("{}switch ({}) {{\n", ind, generate_expr(subject));
            for arm in arms {
                match &arm.pattern {
                    agilang_ir::HirMatchPattern::EnumVariant {
                        enum_name, variant, ..
                    } => {
                        out.push_str(&format!("{}    case {}_{}:\n", ind, enum_name, variant));
                    }
                    agilang_ir::HirMatchPattern::Wildcard { .. } => {
                        out.push_str(&format!("{}    default:\n", ind));
                    }
                }
                for stmt in &arm.body {
                    out.push_str(&generate_stmt(stmt, indent + 8));
                }
                out.push_str(&format!("{}        break;\n", ind));
            }
            out.push_str(&format!("{}}}\n", ind));
            out
        }
        HirStmt::While {
            condition, body, ..
        } => {
            let mut out = format!("{}while ({}) {{\n", ind, generate_expr(condition));
            for stmt in body {
                out.push_str(&generate_stmt(stmt, indent + 4));
            }
            out.push_str(&format!("{}}}\n", ind));
            out
        }
        HirStmt::ForIn {
            key_name,
            value_name,
            iterable,
            body,
            span,
        } => generate_for_in(
            key_name,
            value_name.as_deref(),
            iterable,
            body,
            span.start,
            indent,
        ),
    }
}

/// Lowers `for x in xs` / `for i, x in xs` over native lists. Iterables the
/// native backend cannot lower produce a C `#error` so the build fails loudly
/// instead of silently skipping the loop body.
fn generate_for_in(
    key_name: &str,
    value_name: Option<&str>,
    iterable: &HirExpr,
    body: &[HirStmt],
    id: usize,
    indent: usize,
) -> String {
    let ind = " ".repeat(indent);
    let (list_ty, elem_c_ty) = match iterable.ty() {
        Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown => {
            let elem = if inner.as_ref() == &Type::Unknown {
                "double".to_string()
            } else {
                c_type(inner)
            };
            ("agi_list_f64", elem)
        }
        Type::List(inner) if matches!(inner.as_ref(), Type::List(n) if n.is_numeric() || n.as_ref() == &Type::Unknown) => {
            ("agi_list_list_f64", "agi_list_f64".to_string())
        }
        other => {
            return format!(
                "{ind}#error \"AGILANG native backend: for-in over `{other:?}` is not supported\"\n"
            );
        }
    };
    let iter_var = format!("agi_iter_{id}");
    let index_var = format!("agi_index_{id}");
    let mut out = format!("{ind}{{\n");
    out.push_str(&format!(
        "{ind}    {list_ty} {iter_var} = {};\n",
        generate_expr(iterable)
    ));
    out.push_str(&format!(
        "{ind}    for (size_t {index_var} = 0; {index_var} < {iter_var}.length; ++{index_var}) {{\n"
    ));
    let element = format!("({elem_c_ty})({iter_var}.data[{index_var}])");
    match value_name {
        Some(value_name) => {
            out.push_str(&format!(
                "{ind}        int64_t {key_name}_v = (int64_t){index_var};\n"
            ));
            out.push_str(&format!(
                "{ind}        {elem_c_ty} {value_name}_v = {element};\n"
            ));
        }
        None => {
            out.push_str(&format!(
                "{ind}        {elem_c_ty} {key_name}_v = {element};\n"
            ));
        }
    }
    for stmt in body {
        out.push_str(&generate_stmt(stmt, indent + 8));
    }
    out.push_str(&format!("{ind}    }}\n{ind}}}\n"));
    out
}

/// Operations that the compiler adds for pointers and function values.
fn generate_special(name: &str, args: &[HirExpr], ty: &Type) -> String {
    match name {
        "@zero" => {
            return match ty {
                Type::String => "\"\"".into(),
                Type::Struct(_) | Type::List(_) => format!("(({}){{0}})", c_type(ty)),
                _ => format!("(({})0)", c_type(ty)),
            };
        }
        "@error_kind" | "@error_message" => return format!("agi_{}", &name[1..]),
        _ => {}
    }
    let values = || -> Vec<String> { args.iter().map(generate_expr).collect() };
    let first = &args[0];
    match (name, first) {
        ("@function", HirExpr::Identifier(function, _, _)) => {
            let code =
                format!("static void *agi_cell_{function}[1] = {{(void*){function}_agi}};\n");
            VALUES.with(|v| v.borrow_mut().push((function.clone(), code)));
            format!("((void*)agi_cell_{function})")
        }
        ("@closure", HirExpr::Identifier(function, _, _)) => {
            let boxes = values()[1..].join(", ");
            let boxes = match args.len() {
                1 => "NULL".into(),
                _ => format!("(void*[]){{{boxes}}}"),
            };
            format!(
                "agi_closure((void*){function}_agi, {}, {boxes})",
                args.len() - 1
            )
        }
        ("@box", _) => {
            let Type::Pointer(inner) = ty else {
                return String::new();
            };
            let inner = c_type(inner);
            format!(
                "(({inner}*)agi_box(({inner}[]){{{}}}, sizeof({inner})))",
                generate_expr(first)
            )
        }
        ("@array", _) => {
            let inner = c_type(first.ty());
            let inner = match ty {
                Type::Pointer(ty) => c_type(ty),
                _ => inner,
            };
            format!("(({inner}*)({inner}[]){{{}}})", values().join(", "))
        }
        ("@if", _) => {
            let values = values();
            format!("({} ? {} : {})", values[0], values[1], values[2])
        }
        ("@own", _) => format!("agi_own({})", generate_expr(first)),
        ("@try", _) => format!("agi_try({})", generate_expr(first)),
        ("@throw", _) => format!("agi_throw({})", values().join(", ")),
        ("@address", _) => format!("(&{})", generate_expr(first)),
        ("@size", _) => format!("((int64_t)sizeof({}))", c_type(first.ty())),
        // A pointer or number as another one.
        ("@list_data", _) => format!("(({}).data)", generate_expr(first)),
        ("@ptr", _) => match (first.ty().is_integer(), ty.is_integer()) {
            (true, true) => generate_expr(first),
            (true, false) => format!("(({})(intptr_t){})", c_type(ty), generate_expr(first)),
            (false, true) => format!("((int64_t)(intptr_t){})", generate_expr(first)),
            (false, false) => format!("(({}){})", c_type(ty), generate_expr(first)),
        },
        ("@call", _) => {
            let Type::Function(ft) = first.ty() else {
                return "\n#error \"AGILANG: call of a value that is no function\"\n".into();
            };
            let types: Vec<String> = ft.params.iter().map(c_type).collect();
            let ret = c_type(&ft.ret);
            let name = format!("agi_call_{}", signature_name(&ret, &types));
            let mut code = format!("static {ret} {name}(void *f");
            for (i, ty) in types.iter().enumerate() {
                code.push_str(&format!(", {ty} a{i}"));
            }
            let passed: String = (0..types.len()).map(|i| format!("a{i}, ")).collect();
            let mut types = types;
            types.push("void**".into());
            code.push_str(&format!(
                ") {{\n    if (!f) agi_fail(\"this function value is null\");\n    {}(({ret} (*)({}))*(void**)f)({passed}(void**)f);\n}}\n",
                if ret == "void" { "" } else { "return " },
                types.join(", ")
            ));
            VALUES.with(|v| v.borrow_mut().push((name.clone(), code)));
            format!("{name}({})", values().join(", "))
        }
        _ => format!("\n#error \"AGILANG: unknown operation {name}\"\n"),
    }
}

/// A C name for a list of C types.
fn signature_name(ret: &str, params: &[String]) -> String {
    let mut name = format!("{ret}_{}", params.len());
    for param in params {
        name.push('_');
        name.push_str(param);
    }
    name.chars()
        .map(|c| match c {
            '*' => 'p',
            ' ' => '_',
            c => c,
        })
        .collect()
}

fn small_width(ty: &Type) -> Option<u32> {
    match ty {
        Type::I8 | Type::U8 => Some(8),
        Type::I16 | Type::U16 => Some(16),
        _ => None,
    }
}

/// The object a method works on, passed by address.
fn generate_receiver(object: &HirExpr) -> String {
    fn has_address(e: &HirExpr) -> bool {
        match e {
            HirExpr::Identifier(..) => true,
            HirExpr::MemberAccess { object, .. } => has_address(object),
            HirExpr::Index { object, .. } => matches!(object.ty(), Type::Pointer(_)),
            _ => false,
        }
    }
    if has_address(object) {
        format!("&{}", generate_expr(object))
    } else {
        format!("({}[]){{{}}}", c_type(object.ty()), generate_expr(object))
    }
}

/// Parameter list of a function. A method takes the address of its object.
fn c_params(func: &agilang_ir::HirFunction, mut name: impl FnMut(usize, &str) -> String) -> String {
    let method = func.is_method();
    let params: Vec<String> = func
        .params
        .iter()
        .enumerate()
        .map(|(i, param)| {
            let star = if method && i == 0 { "*" } else { "" };
            format!("{} {star}{}", c_type(&param.ty), name(i, &param.name))
        })
        .collect();
    params.join(", ")
}

/// Whether evaluating the expression can change something, or depends on
/// something that a call can change.
fn effects(expr: &HirExpr) -> (bool, bool) {
    let join = |parts: Vec<(bool, bool)>| {
        parts
            .into_iter()
            .fold((false, false), |a, b| (a.0 | b.0, a.1 | b.1))
    };
    match expr {
        HirExpr::Identifier(name, _, _) => {
            let shared = SHARED.with(|s| s.borrow().contains(name));
            (false, shared || name == "self")
        }
        HirExpr::MemberAccess { object, .. } => effects(object),
        HirExpr::Index { object, index, .. } => {
            let (acts, _) = join(vec![effects(object), effects(index)]);
            (acts, true)
        }
        HirExpr::Binary { left, right, .. } => join(vec![effects(left), effects(right)]),
        HirExpr::ListLiteral(items, _, _) => join(items.iter().map(effects).collect()),
        HirExpr::ObjectLiteral(items, _, _) => {
            join(items.iter().map(|(_, e)| effects(e)).collect())
        }
        HirExpr::Call { callee, args, .. } => {
            let name = match callee.as_ref() {
                HirExpr::Identifier(name, _, _) => name.as_str(),
                _ => "",
            };
            let quiet = name.starts_with('@') && !matches!(name, "@call" | "@try" | "@throw")
                || matches!(
                    name,
                    "to_string"
                        | "str_len_bytes"
                        | "len"
                        | "to_f64"
                        | "to_i64"
                        | "floor"
                        | "sqrt"
                        | "abs"
                );
            let (acts, reads) = join(args.iter().map(effects).collect());
            (acts || !quiet, reads)
        }
        _ => (false, false),
    }
}

/// C evaluates operands and arguments in any order; AGILANG goes from left to
/// right. Where that can matter, each part goes into a variable first:
/// `(t1 = f(), t2 = g(), t1 + t2)`.
fn in_order(expr: &HirExpr) -> Option<String> {
    let mut whole = expr.clone();
    let parts: Vec<&mut HirExpr> = match &mut whole {
        HirExpr::Binary {
            op: HirBinaryOp::And | HirBinaryOp::Or,
            ..
        } => {
            return None;
        }
        HirExpr::Binary { left, right, .. } => vec![left, right],
        HirExpr::Index { object, index, .. } if matches!(object.ty(), Type::Pointer(_)) => {
            vec![object, index]
        }
        HirExpr::ObjectLiteral(items, Type::Struct(_), _) => {
            items.iter_mut().map(|(_, e)| e).collect()
        }
        HirExpr::Call { callee, args, .. } => {
            let HirExpr::Identifier(name, _, _) = callee.as_ref() else {
                return None;
            };
            // Places and names must stay what they are.
            let skip = match name.as_str() {
                "@function" | "@address" | "@size" | "@if" => return None,
                "@closure" | "append" => 1,
                name => usize::from(METHODS.with(|m| m.borrow().contains(name))),
            };
            args.iter_mut().skip(skip).collect()
        }
        _ => return None,
    };
    let found: Vec<(bool, bool)> = parts.iter().map(|e| effects(e)).collect();
    let acting = found.iter().filter(|e| e.0).count();
    let reading = found.iter().filter(|e| e.1 && !e.0).count();
    let known = parts.iter().all(|e| {
        !matches!(c_type(e.ty()).as_str(), "void" | "void*")
            || matches!(e.ty(), Type::Pointer(_) | Type::Function(_))
    });
    if !known || acting == 0 || acting + reading < 2 {
        return None;
    }
    let mut code = String::from("(");
    for (part, (acts, reads)) in parts.into_iter().zip(found) {
        if !acts && !reads {
            continue;
        }
        let ty = part.ty().clone();
        let name = TEMPORARIES.with(|t| {
            let mut t = t.borrow_mut();
            let name = format!("agi_t{}", t.len() + 1);
            t.push(format!("    {} {name}_v;\n", c_type(&ty)));
            name
        });
        code.push_str(&format!("{name}_v = {}, ", generate_expr(part)));
        *part = HirExpr::Identifier(name, ty, part.span());
    }
    code.push_str(&generate_expr(&whole));
    code.push(')');
    Some(code)
}

fn generate_expr(expr: &HirExpr) -> String {
    if let Some(code) = in_order(expr) {
        return code;
    }
    match expr {
        HirExpr::Identifier(name, _, _) if name == "self" && IN_METHOD.get() => {
            "(*self_v)".to_string()
        }
        // Keep references in the same C namespace as declarations, distinct
        // from runtime temporaries, source-language functions and SDK macros.
        HirExpr::Identifier(name, _, _) => format!("{name}_v"),
        // A negative literal is `-` applied to a positive C constant, whose
        // type C picks from its size: under C90 rules 2147483648..4294967295 is
        // `unsigned long`, so negating it wrapped (-2147483648 printed
        // 2147483648). Spell it as a 64-bit constant before negating.
        HirExpr::Integer(_, Type::Pointer(_), _) => "((void*)0)".to_string(),
        HirExpr::Integer(val, _, _) if *val == i64::MIN => {
            "(-INT64_C(9223372036854775807) - 1)".to_string()
        }
        HirExpr::Integer(val, _, _) if *val < 0 => format!("(-INT64_C({}))", -val),
        HirExpr::Integer(val, _, _) => val.to_string(),
        // Debug formatting keeps a decimal point or exponent for integral floats.
        HirExpr::Float(val, _, _) => format!("{val:?}"),
        HirExpr::String(val, _, _) => {
            // Encode each non-ASCII byte exactly once, independent of the C code page.
            use std::fmt::Write;
            let mut literal = String::from("\"");
            for byte in val.bytes() {
                match byte {
                    b'"' => literal.push_str("\\\""),
                    // Standard C reads `??(` as `[`, also inside text.
                    b'?' => literal.push_str("\\?"),
                    b'\\' => literal.push_str("\\\\"),
                    32..=126 => literal.push(char::from(byte)),
                    _ => write!(literal, "\\{byte:03o}").unwrap(),
                }
            }
            literal.push('"');
            literal
        }
        HirExpr::Bool(val, _, _) => val.to_string(),
        HirExpr::ListLiteral(_, ty, _) => {
            if let Some(items) = list_literal_numeric_elements(expr) {
                if items.is_empty() {
                    return "((agi_list_f64){0})".to_string();
                }
                return format!(
                    "agi_list_from_array_f64((double[]){{{}}}, {})",
                    items.join(", "),
                    items.len()
                );
            }
            if matches!(ty, Type::List(inner) if matches!(inner.as_ref(), Type::List(n) if n.is_numeric() || n.as_ref() == &Type::Unknown))
            {
                if let Some(rows) = list_literal_nested_numeric_elements(expr) {
                    let row_exprs: Vec<String> = rows
                        .iter()
                        .map(|row| {
                            format!(
                                "agi_list_from_array_f64((double[]){{{}}}, {})",
                                row.join(", "),
                                row.len()
                            )
                        })
                        .collect();
                    return format!(
                        "agi_list_from_array_list_f64((agi_list_f64[]){{{}}}, {})",
                        row_exprs.join(", "),
                        row_exprs.len()
                    );
                }
            }
            "\n#error \"AGILANG native backend: unsupported list literal element type\"\n0"
                .to_string()
        }
        HirExpr::ObjectLiteral(items, ty, _) => match ty {
            Type::Struct(name) => generate_struct_object_expr(items, name),
            _ => generate_json_object_expr(items),
        },
        HirExpr::EnumVariant {
            enum_name, variant, ..
        } => format!("{}_{}", enum_name, variant),
        HirExpr::MemberAccess { object, member, .. } => {
            format!("{}.{}", generate_expr(object), c_field(member))
        }
        HirExpr::Index { object, index, .. } if matches!(object.ty(), Type::Pointer(_)) => {
            format!(
                "(*(({} AGI_ALIAS*)({}) + (int64_t)({})))",
                c_type(expr.ty()),
                generate_expr(object),
                generate_expr(index)
            )
        }
        HirExpr::Index { object, index, .. } => {
            if matches!(object.ty(), Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown)
            {
                format!(
                    "agi_list_get_f64({}, (int64_t)({}))",
                    generate_expr(object),
                    generate_expr(index)
                )
            } else if matches!(object.ty(), Type::List(inner) if matches!(inner.as_ref(), Type::List(n) if n.is_numeric() || n.as_ref() == &Type::Unknown))
            {
                format!(
                    "agi_list_get_list_f64({}, (int64_t)({}))",
                    generate_expr(object),
                    generate_expr(index)
                )
            } else {
                format!(
                    "/* index */ {}[{}]",
                    generate_expr(object),
                    generate_expr(index)
                )
            }
        }
        HirExpr::Call { callee, args, .. } => {
            let callee_name = match &**callee {
                HirExpr::Identifier(name, _, _) => name.clone(),
                _ => "unknown".to_string(),
            };
            if callee_name.starts_with('@') {
                generate_special(&callee_name, args, expr.ty())
            } else if callee_name == "print" {
                if args.is_empty() {
                    "/* print() with no arguments */".to_string()
                } else {
                    let mut out = String::new();
                    for arg in args {
                        let value = generate_expr(arg);
                        // Numeric list elements always lower to `double`, even when
                        // the list was declared as an untyped `array`.
                        let indexes_numeric_list = matches!(arg, HirExpr::Index { object, .. } if matches!(object.ty(), Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown));
                        let call = match arg.ty() {
                            _ if indexes_numeric_list => {
                                format!("agi_print_f64((double)({value}))")
                            }
                            ty if ty.is_small_integer() || matches!(ty, Type::I32 | Type::I64) => {
                                format!("agi_print_i64((int64_t)({value}))")
                            }
                            Type::U32
                            | Type::U64
                            | Type::UIntPtr
                            | Type::PhysAddr
                            | Type::VirtAddr
                            | Type::Handle(_) => {
                                format!("agi_print_u64((uint64_t)({value}))")
                            }
                            Type::F32 | Type::F64 => format!("agi_print_f64((double)({value}))"),
                            Type::Bool => format!("agi_print_bool((bool)({value}))"),
                            _ => format!("agi_print({value})"),
                        };
                        out.push_str(&call);
                        out.push_str(", ");
                    }
                    out.trim_end_matches(", ").to_string()
                }
            } else if let Some(intrinsic_expr) = generate_intrinsic_call(&callee_name, args) {
                intrinsic_expr
            } else {
                let mut arg_strs: Vec<String> = args.iter().map(generate_expr).collect();
                if METHODS.with(|m| m.borrow().contains(&callee_name)) {
                    if let (Some(first), Some(object)) = (arg_strs.first_mut(), args.first()) {
                        *first = generate_receiver(object);
                    }
                }
                format!("{}_agi({})", callee_name, arg_strs.join(", "))
            }
        }
        HirExpr::Binary {
            left,
            op,
            right,
            ty,
            ..
        } => {
            if matches!(left.ty(), Type::Pointer(_)) && matches!(ty, Type::I64) {
                return format!(
                    "((int64_t)({} - {}))",
                    generate_expr(left),
                    generate_expr(right)
                );
            }
            if matches!(left.ty(), Type::String) && matches!(right.ty(), Type::String) {
                let l = generate_expr(left);
                let r = generate_expr(right);
                let cmp = |c_op: &str| format!("(agi_string_compare({l}, {r}) {c_op} 0)");
                match op {
                    HirBinaryOp::Add => return format!("agi_string_concat({l}, {r})"),
                    HirBinaryOp::Equal => return cmp("=="),
                    HirBinaryOp::NotEqual => return cmp("!="),
                    HirBinaryOp::Less => return cmp("<"),
                    HirBinaryOp::LessEqual => return cmp("<="),
                    HirBinaryOp::Greater => return cmp(">"),
                    HirBinaryOp::GreaterEqual => return cmp(">="),
                    _ => {}
                }
            }
            let op_str = match op {
                HirBinaryOp::Add => "+",
                HirBinaryOp::Subtract => "-",
                HirBinaryOp::Multiply => "*",
                // Elements of numeric lists are decimals in C.
                HirBinaryOp::Divide
                    if ty.is_integer()
                        && !matches!(right.as_ref(), HirExpr::Integer(n, _, _) if !matches!(n, 0 | -1))
                        && !matches!(left.as_ref(), HirExpr::Index { object, .. } if object.ty().is_array())
                        && !matches!(right.as_ref(), HirExpr::Index { object, .. } if object.ty().is_array()) =>
                {
                    let helper = match left.ty() {
                        Type::U32
                        | Type::U64
                        | Type::UIntPtr
                        | Type::PhysAddr
                        | Type::VirtAddr
                        | Type::Handle(_) => "agi_div_u64",
                        _ => "agi_div_i64",
                    };
                    let (lhs, rhs) = (generate_expr(left), generate_expr(right));
                    return format!("(({}){helper}({lhs}, {rhs}))", c_type(ty));
                }
                HirBinaryOp::Divide => "/",
                HirBinaryOp::Remainder => {
                    let helper = match left.ty() {
                        Type::U32
                        | Type::U64
                        | Type::UIntPtr
                        | Type::PhysAddr
                        | Type::VirtAddr
                        | Type::Handle(_) => "agi_rem_u64",
                        _ => "agi_rem_i64",
                    };
                    let lhs = generate_expr(left);
                    let rhs = generate_expr(right);
                    return format!("(({}){helper}({lhs}, {rhs}))", c_type(left.ty()));
                }
                HirBinaryOp::BitAnd => "&",
                HirBinaryOp::BitOr => "|",
                HirBinaryOp::BitXor => "^",
                HirBinaryOp::ShiftLeft | HirBinaryOp::ShiftRight => {
                    let dir = if matches!(op, HirBinaryOp::ShiftLeft) {
                        "shl"
                    } else {
                        "shr"
                    };
                    if let Some(width) = small_width(left.ty()) {
                        return format!(
                            "(({})agi_{dir}_small({}, (int64_t)({}), {width}))",
                            c_type(left.ty()),
                            generate_expr(left),
                            generate_expr(right)
                        );
                    }
                    let helper = match left.ty() {
                        Type::U32 => format!("agi_{dir}_u32"),
                        Type::U64
                        | Type::UIntPtr
                        | Type::PhysAddr
                        | Type::VirtAddr
                        | Type::Handle(_) => format!("agi_{dir}_u64"),
                        Type::I32 => format!("agi_{dir}_i32"),
                        _ => format!("agi_{dir}_i64"),
                    };
                    let lhs = generate_expr(left);
                    let rhs = generate_expr(right);
                    return format!("(({}){helper}({lhs}, (int64_t)({rhs})))", c_type(left.ty()));
                }
                HirBinaryOp::Equal => "==",
                HirBinaryOp::NotEqual => "!=",
                HirBinaryOp::Less => "<",
                HirBinaryOp::LessEqual => "<=",
                HirBinaryOp::Greater => ">",
                HirBinaryOp::GreaterEqual => ">=",
                HirBinaryOp::And => "&&",
                HirBinaryOp::Or => "||",
            };
            // Give literal arithmetic its HIR width before C evaluates the
            // expression. Casting the final result would be too late.
            let lhs = match left.as_ref() {
                HirExpr::Integer(value, Type::I64, _) => format!("INT64_C({value})"),
                HirExpr::Integer(
                    value,
                    Type::U64 | Type::UIntPtr | Type::PhysAddr | Type::VirtAddr | Type::Handle(_),
                    _,
                ) => {
                    format!("UINT64_C({value})")
                }
                HirExpr::Integer(value, Type::U32, _) => format!("UINT32_C({value})"),
                _ => generate_expr(left),
            };
            let value = format!("({lhs} {op_str} {})", generate_expr(right));
            // C computes in `int`; the result wraps to its own type.
            if ty.is_small_integer() {
                return format!(
                    "(({})((int64_t){lhs} {op_str} {}))",
                    c_type(ty),
                    generate_expr(right)
                );
            }
            value
        }
    }
}

/// Generated helpers and C library calls that never allocate scoped storage.
/// Anything not listed here is treated as allocating, so an omission only
/// keeps a scope guard that was not needed.
const NON_ALLOCATING_CALLS: &[&str] = &[
    "agi_arena_read_u8",
    "agi_arena_write_u8",
    "agi_rem_i64",
    "agi_div_i64",
    "agi_div_u64",
    "agi_rem_u64",
    "agi_shl_i64",
    "agi_shr_i64",
    "agi_shl_i32",
    "agi_shr_i32",
    "agi_shl_u64",
    "agi_shr_u64",
    "agi_shl_u32",
    "agi_shr_u32",
    "agi_shl_small",
    "agi_error_kind",
    "agi_error_message",
    "agi_throw",
    "agi_fail",
    "sizeof",
    "agi_io_mem_alloc",
    "agi_io_mem_resize",
    "agi_io_mem_free",
    "agi_io_mem_copy",
    "agi_io_mem_fill",
    "agi_io_float_bits",
    "agi_io_bits_float",
    "agi_io_stream_read",
    "agi_io_stream_write",
    "agi_shr_small",
    "INT64_C",
    "UINT64_C",
    "UINT32_C",
    "agi_list_get_f64",
    "agi_list_get_list_f64",
    "agi_list_set_f64",
    // Bounds-check failure paths allocate no scoped memory.
    "fputs",
    "exit",
    "agi_print",
    "agi_print_i64",
    "agi_print_u64",
    "agi_print_f64",
    "agi_print_bool",
    "agi_string_compare",
    "agi_to_string_bool",
    "agi_io_to_i64",
    "agi_io_http_download",
    "agi_io_gz_decompress",
    "agi_io_bz2_decompress",
    "agi_io_to_f64",
    "agi_io_monotonic_ns",
    "agi_io_sys_memory",
    "agi_io_cpu_count",
    "agi_io_vec_dot",
    "agi_io_vec_dot32",
    "agi_io_vec_add",
    "agi_io_vec_axpy",
    "agi_io_vec_add32",
    "agi_io_sleep_ms",
    "agi_io_str_len_bytes",
    "agi_io_arg_count",
    "agi_io_file_size",
    "agi_io_net_listen",
    "agi_io_net_port",
    "agi_io_net_accept",
    "agi_io_net_connect",
    "agi_io_net_timeout_ms",
    "agi_io_net_status",
    "agi_io_net_wait",
    "agi_io_net_wait_many",
    "agi_io_net_send",
    "agi_io_net_read",
    "agi_io_net_write",
    "agi_io_random_fill",
    "agi_io_net_close",
    "sqrt",
    "exp",
    "log",
    "log2",
    "log10",
    "pow",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "atan2",
    "sinh",
    "cosh",
    "tanh",
    "fabs",
    "floor",
    "ceil",
    "round",
    "trunc",
    "fmod",
    "fmin",
    "fmax",
    "hypot",
    "cbrt",
    "isnan",
    "isinf",
    "llabs",
    "labs",
    "abs",
    "if",
    "while",
    "for",
    "switch",
    "return",
    "sizeof",
];

/// Identifiers that are immediately followed by `(` in generated C.
/// Text inside string literals can add false calls, which is conservative.
fn called_identifiers(c_code: &str) -> Vec<&str> {
    let bytes = c_code.as_bytes();
    let mut calls = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let mut j = i;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                calls.push(&c_code[start..i]);
            }
        } else {
            i += 1;
        }
    }
    calls
}

/// For each function, whether its body may allocate numeric, string or nested storage,
/// directly or through any function it calls (least fixed point).
fn functions_that_may_allocate(program: &HirProgram, bodies: &[String]) -> Vec<bool> {
    let index_of = |c_name: &str| -> Option<usize> {
        // agi_io_NAME is rebound to a user function only for intrinsics the
        // program overrides; every other agi_io_ helper is the runtime's own.
        let user = c_name.strip_suffix("_agi").or_else(|| {
            c_name
                .strip_prefix("agi_io_")
                .filter(|name| is_io_intrinsic(name))
        })?;
        program.functions.iter().position(|f| f.name == user)
    };
    let mut allocating = vec![false; program.functions.len()];
    let mut user_calls: Vec<Vec<usize>> = vec![Vec::new(); program.functions.len()];
    for (index, body) in bodies.iter().enumerate() {
        for call in called_identifiers(body) {
            if let Some(callee) = index_of(call) {
                user_calls[index].push(callee);
            } else if !NON_ALLOCATING_CALLS.contains(&call) && !call.starts_with("agi_io_hw_") {
                allocating[index] = true;
            }
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for index in 0..allocating.len() {
            if !allocating[index] && user_calls[index].iter().any(|&callee| allocating[callee]) {
                allocating[index] = true;
                changed = true;
            }
        }
    }
    allocating
}

fn is_io_intrinsic(name: &str) -> bool {
    matches!(
        name,
        "to_i64"
            | "to_f64"
            | "str_len_bytes"
            | "str_bytes"
            | "str_from_bytes"
            | "arg_count"
            | "arg"
            | "stdin_eof"
            | "read_line"
            | "monotonic_ns"
            | "sys_memory"
            | "cpu_count"
            | "vec_dot"
            | "vec_dot32"
            | "vec_add"
            | "vec_axpy"
            | "vec_add32"
            | "sleep_ms"
            | "sleep_ms_checked"
            | "file_exists"
            | "http_download"
            | "file_rename"
            | "file_write_bytes"
            | "file_append_bytes"
            | "file_read_bytes"
            | "file_read_f32le"
            | "file_size"
            | "file_read_bytes_at"
            | "list_new"
            | "net_listen"
            | "net_port"
            | "net_accept"
            | "net_connect"
            | "net_timeout_ms"
            | "net_status"
            | "net_wait"
            | "net_wait_many"
            | "net_recv"
            | "net_lookup"
            | "net_read"
            | "net_write"
            | "random_fill"
            | "net_send"
            | "net_close"
            | "file_cache_configure"
            | "file_cache_clear"
            | "file_cache_hits"
            | "file_cache_bytes"
            | "env"
            | "task_spawn"
            | "task_join"
            | "chan_new"
            | "chan_try_send"
            | "chan_try_recv"
            | "chan_close"
            | "atomic_load"
            | "atomic_add"
            | "atomic_store"
            | "ad_variable"
            | "ad_mean_last"
            | "ad_layer_norm"
            | "ad_rms_norm"
            | "ad_causal_attention"
            | "ad_embedding"
            | "ad_add"
            | "ad_sub"
            | "ad_mul"
            | "ad_matmul"
            | "ad_relu"
            | "ad_mean"
            | "ad_transpose"
            | "ad_softmax"
            | "ad_log_softmax"
            | "ad_sigmoid"
            | "ad_tanh"
            | "ad_silu"
            | "ad_gelu_tanh"
            | "ad_exp"
            | "ad_log"
            | "ad_reciprocal"
            | "ad_rsqrt"
            | "ad_linear"
            | "ad_cross_entropy"
            | "ad_read"
            | "ad_grad"
            | "ad_backward"
            | "ad_zero_grad"
            | "ad_matmul_backend"
            | "ad_cuda_count"
            | "ad_nvidia_count"
            | "ad_matmul_mode"
            | "ad_gpu_linear"
            | "ad_gpu_step"
            | "ad_gpu_weights"
            | "ad_loader"
            | "ad_next"
            | "ad_rewind"
            | "ad_gather"
            | "ad_mse"
            | "ad_div"
            | "ad_dropout"
            | "ad_state_save"
            | "ad_state_load"
            | "ad_unsqueeze"
            | "ad_squeeze"
            | "ad_repeat_interleave"
            | "ad_cat"
            | "ad_stack"
            | "ad_gqa"
            | "ad_permute"
            | "ad_reshape"
            | "ad_expand"
            | "ad_narrow"
            | "ad_reset"
            | "ad_adamw"
            | "ad_release"
            | "ad_step"
            | "tensor_softmax"
            | "tensor_log_softmax"
            | "tensor_cross_entropy"
            | "tensor_pack"
            | "tensor_bytes"
            | "tensor_get"
            | "tensor_matvec"
            | "tensor_release"
            | "gpu_tensor_new"
            | "gpu_tensor_write"
            | "gpu_tensor_read"
            | "gpu_tensor_matmul"
            | "gpu_tensor_release"
            | "gpu_tensor_count"
            | "gpu_tensor_status"
            | "gpu_tensor_write_strided"
            | "gpu_tensor_fill"
            | "gpu_tensor_axpy"
            | "gpu_tensor_adamw"
            | "gpu_tensor_kernel"
            | "gpu_tensor_read_into"
            | "audio_open_input"
            | "audio_open_output"
            | "audio_read_frames"
            | "audio_read_nonblocking"
            | "audio_wait_frames"
            | "audio_write_frames"
            | "audio_position"
            | "audio_stop"
            | "audio_close"
            | "voice_storage_available"
            | "voice_seal"
            | "voice_unseal"
            | "env_int"
            | "hw_in8"
            | "hw_in16"
            | "hw_in32"
            | "hw_out8"
            | "hw_out16"
            | "hw_out32"
            | "hw_read8"
            | "hw_read16"
            | "hw_read32"
            | "hw_read64"
            | "hw_write8"
            | "hw_write16"
            | "hw_write32"
            | "hw_write64"
            | "hw_move32"
            | "hw_move64"
            | "hw_irq_save"
            | "hw_irq_restore"
            | "hw_wait"
            | "hw_stop"
            | "hw_yield"
            | "hw_read_cr2"
            | "hw_write_cr3"
            | "hw_invlpg"
            | "hw_fn_addr"
            | "hw_str_addr"
            | "mem_alloc"
            | "mem_resize"
            | "mem_free"
            | "mem_copy"
            | "mem_fill"
            | "text_at"
            | "text_span"
            | "text_copy"
            | "mem_stats"
            | "mem_trim"
            | "region_begin"
            | "region_switch"
            | "region_free"
            | "load_le64"
            | "co_new"
            | "co_part"
            | "co_resume"
            | "co_yield"
            | "co_current"
            | "co_adopt"
            | "co_drop"
            | "float_bits"
            | "bits_float"
            | "unix_time_ns"
            | "process_exit"
            | "file_remove"
            | "stream_standard"
            | "stream_open"
            | "stream_read"
            | "stream_write"
            | "stream_seek"
            | "stream_close"
            | "stream_sync"
    )
}

fn generate_intrinsic_call(name: &str, args: &[HirExpr]) -> Option<String> {
    let arg_strs: Vec<String> = args.iter().map(generate_expr).collect();
    if let ("task_spawn", [HirExpr::Identifier(worker, _, _), input]) = (name, args) {
        let ctx = generate_expr(input);
        return Some(format!("agi_io_task_spawn({worker}_agi, {ctx})"));
    }
    if let ("hw_fn_addr", [HirExpr::Identifier(worker, _, _)]) = (name, args) {
        return Some(format!("agi_io_hw_fn_addr({worker}_agi)"));
    }
    if is_io_intrinsic(name) {
        return Some(format!("agi_io_{name}({})", arg_strs.join(", ")));
    }
    if matches!(name, "arena_read_u8" | "arena_write_u8") {
        return Some(format!("agi_{name}({})", arg_strs.join(", ")));
    }
    if name == "to_string" && args.len() == 1 {
        return Some(match args[0].ty() {
            ty if ty.is_small_integer() || matches!(ty, Type::I32 | Type::I64) => {
                format!("agi_to_string_i64((int64_t)({}))", arg_strs[0])
            }
            Type::U32
            | Type::U64
            | Type::UIntPtr
            | Type::PhysAddr
            | Type::VirtAddr
            | Type::Handle(_) => {
                format!("agi_to_string_u64((uint64_t)({}))", arg_strs[0])
            }
            Type::F32 | Type::F64 => format!("agi_to_string_f64((double)({}))", arg_strs[0]),
            Type::Bool => format!("agi_to_string_bool((bool)({}))", arg_strs[0]),
            _ => arg_strs[0].clone(),
        });
    }
    if name == "get_json" && arg_strs.len() == 2 {
        return Some(format!(
            "agi_string_copy(agi_http_get_json({}))",
            arg_strs[1]
        ));
    }
    if name == "get" && arg_strs.len() == 2 {
        return Some(format!("agi_string_copy(agi_http_get({}))", arg_strs[1]));
    }
    if name == "post_json" && arg_strs.len() == 3 {
        return Some(format!(
            "agi_string_copy(agi_http_post_json({}, {}))",
            arg_strs[1], arg_strs[2]
        ));
    }
    if name == "post" && arg_strs.len() == 3 {
        return Some(format!(
            "agi_string_copy(agi_http_post({}, {}))",
            arg_strs[1], arg_strs[2]
        ));
    }
    if name == "request" && arg_strs.len() == 2 {
        return Some(format!(
            "agi_string_copy(agi_http_request_json({}))",
            arg_strs[1]
        ));
    }
    if name == "gpu_matmul" && arg_strs.len() == 6 {
        return Some(format!(
            "agi_gpu_matmul_f64({}, {}, (int64_t)({}), (int64_t)({}), (int64_t)({}), (int64_t)({}))",
            arg_strs[0], arg_strs[1], arg_strs[2], arg_strs[3], arg_strs[4], arg_strs[5]
        ));
    }

    let list_elems = args.first().and_then(list_literal_numeric_elements);

    if let Some(elems) = &list_elems {
        let array = format!("(double[]){{{}}}", elems.join(", "));
        let n = elems.len();
        match name {
            "sum" => return Some(format!("agi_stats_sum({}, {})", array, n)),
            "product" => return Some(format!("agi_stats_product({}, {})", array, n)),
            "mean" => return Some(format!("agi_stats_mean({}, {})", array, n)),
            "variance" => return Some(format!("agi_stats_variance({}, {})", array, n)),
            "stddev" => return Some(format!("agi_stats_stddev({}, {})", array, n)),
            "median" => return Some(format!("agi_stats_median({}, {})", array, n)),
            "mode" => return Some(format!("agi_stats_mode_or_nan({}, {})", array, n)),
            "quantile" if arg_strs.len() == 2 => {
                return Some(format!(
                    "agi_stats_quantile({}, {}, {})",
                    array, n, arg_strs[1]
                ));
            }
            "percentile" if arg_strs.len() == 2 => {
                return Some(format!(
                    "agi_stats_percentile({}, {}, {})",
                    array, n, arg_strs[1]
                ));
            }
            _ => {}
        }
    }

    if let Some(first) = args.first() {
        if matches!(first.ty(), Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown)
        {
            let list_expr = generate_expr(first);
            match name {
                "len" => return Some(format!("((int64_t)({}.length))", list_expr)),
                "append" if arg_strs.len() == 2 => {
                    return Some(format!(
                        "agi_list_push_f64(&{}, (double)({}))",
                        list_expr, arg_strs[1]
                    ));
                }
                "sum" => {
                    return Some(format!(
                        "agi_stats_sum({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "product" => {
                    return Some(format!(
                        "agi_stats_product({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "mean" => {
                    return Some(format!(
                        "agi_stats_mean({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "variance" => {
                    return Some(format!(
                        "agi_stats_variance({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "stddev" => {
                    return Some(format!(
                        "agi_stats_stddev({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "median" => {
                    return Some(format!(
                        "agi_stats_median({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "mode" => {
                    return Some(format!(
                        "agi_stats_mode_or_nan({}.data, {}.length)",
                        list_expr, list_expr
                    ));
                }
                "quantile" if arg_strs.len() == 2 => {
                    return Some(format!(
                        "agi_stats_quantile({}.data, {}.length, {})",
                        list_expr, list_expr, arg_strs[1]
                    ));
                }
                "percentile" if arg_strs.len() == 2 => {
                    return Some(format!(
                        "agi_stats_percentile({}.data, {}.length, {})",
                        list_expr, list_expr, arg_strs[1]
                    ));
                }
                _ => {}
            }
        }
    }

    match name {
        "abs" => Some(format!("fabs({})", arg_strs[0])),
        "sign" => Some(format!(
            "(({}) > 0 ? 1.0 : (({}) < 0 ? -1.0 : 0.0))",
            arg_strs[0], arg_strs[0]
        )),
        "sqrt" => Some(format!("sqrt({})", arg_strs[0])),
        "cbrt" => Some(format!("cbrt({})", arg_strs[0])),
        "pow" => Some(format!("pow({}, {})", arg_strs[0], arg_strs[1])),
        "hypot" => Some(format!("hypot({}, {})", arg_strs[0], arg_strs[1])),
        "exp" => Some(format!("exp({})", arg_strs[0])),
        "exp2" => Some(format!("exp2({})", arg_strs[0])),
        "ln" => Some(format!("log({})", arg_strs[0])),
        "log" => Some(format!("(log({}) / log({}))", arg_strs[0], arg_strs[1])),
        "log2" => Some(format!("log2({})", arg_strs[0])),
        "log10" => Some(format!("log10({})", arg_strs[0])),
        "sin" => Some(format!("sin({})", arg_strs[0])),
        "cos" => Some(format!("cos({})", arg_strs[0])),
        "tan" => Some(format!("tan({})", arg_strs[0])),
        "asin" => Some(format!("asin({})", arg_strs[0])),
        "acos" => Some(format!("acos({})", arg_strs[0])),
        "atan" => Some(format!("atan({})", arg_strs[0])),
        "atan2" => Some(format!("atan2({}, {})", arg_strs[0], arg_strs[1])),
        "floor" => Some(format!("floor({})", arg_strs[0])),
        "ceil" => Some(format!("ceil({})", arg_strs[0])),
        "round" => Some(format!("round({})", arg_strs[0])),
        "trunc" => Some(format!("trunc({})", arg_strs[0])),
        "fract" => Some(format!("(({}) - floor({}))", arg_strs[0], arg_strs[0])),
        "is_nan" => Some(format!("isnan({})", arg_strs[0])),
        "is_finite" => Some(format!("isfinite({})", arg_strs[0])),
        "is_infinite" => Some(format!("isinf({})", arg_strs[0])),
        "min" => Some(format!("fmin({}, {})", arg_strs[0], arg_strs[1])),
        "max" => Some(format!("fmax({}, {})", arg_strs[0], arg_strs[1])),
        "clamp" => Some(format!(
            "fmin(fmax({}, {}), {})",
            arg_strs[0], arg_strs[1], arg_strs[2]
        )),
        "sum" => Some(Some(("0.0", "+", &arg_strs)).map(|(init, op, xs)| {
            xs.iter().fold(init.to_string(), |acc, item| {
                format!("(({}) {} ({}))", acc, op, item)
            })
        })?),
        "product" => Some(Some(("1.0", "*", &arg_strs)).map(|(init, op, xs)| {
            xs.iter().fold(init.to_string(), |acc, item| {
                format!("(({}) {} ({}))", acc, op, item)
            })
        })?),
        "mean" => Some(format!(
            "(({}) / (double)({}))",
            fold_sum(&arg_strs),
            arg_strs.len()
        )),
        "variance" => {
            let mean = format!("(({}) / (double)({}))", fold_sum(&arg_strs), arg_strs.len());
            let mut terms = vec![];
            for arg in &arg_strs {
                terms.push(format!(
                    "(({}) - ({})) * (({}) - ({}))",
                    arg, mean, arg, mean
                ));
            }
            Some(format!(
                "(({}) / (double)({}))",
                fold_sum(&terms),
                arg_strs.len()
            ))
        }
        "stddev" => {
            let variance = generate_intrinsic_call("variance", args)?;
            Some(format!("sqrt({})", variance))
        }
        "median" => Some(format!(
            "agi_stats_median((double[]){{{}}}, {})",
            arg_strs.join(", "),
            arg_strs.len()
        )),
        "mode" => Some(format!(
            "agi_stats_mode_or_nan((double[]){{{}}}, {})",
            arg_strs.join(", "),
            arg_strs.len()
        )),
        "quantile" if arg_strs.len() >= 2 => {
            let n = arg_strs.len() - 1;
            Some(format!(
                "agi_stats_quantile((double[]){{{}}}, {}, {})",
                arg_strs[..n].join(", "),
                n,
                arg_strs[n]
            ))
        }
        "percentile" if arg_strs.len() >= 2 => {
            let n = arg_strs.len() - 1;
            Some(format!(
                "agi_stats_percentile((double[]){{{}}}, {}, {})",
                arg_strs[..n].join(", "),
                n,
                arg_strs[n]
            ))
        }
        _ => None,
    }
}

fn generate_json_object_expr(items: &[(String, HirExpr)]) -> String {
    let keys = items
        .iter()
        .map(|(key, _)| format!("\"{}\"", key.replace("\"", "\\\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let values = items
        .iter()
        .map(|(key, value)| generate_json_value_expr(Some(key.as_str()), value))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "agi_json_object((const char*[]){{{}}}, (const char*[]){{{}}}, {})",
        keys,
        values,
        items.len()
    )
}

fn generate_struct_object_expr(items: &[(String, HirExpr)], struct_name: &str) -> String {
    let fields = items
        .iter()
        .map(|(key, value)| format!(".{} = {}", c_field(key), generate_expr(value)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("({}){{ {} }}", struct_name, fields)
}

fn generate_json_array_expr(items: &[HirExpr]) -> String {
    let values = items
        .iter()
        .map(|value| generate_json_value_expr(None, value))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "agi_json_array((const char*[]){{{}}}, {})",
        values,
        items.len()
    )
}

fn generate_json_value_expr(key: Option<&str>, expr: &HirExpr) -> String {
    match expr {
        HirExpr::String(_, _, _) => {
            if matches!(key, Some("query" | "headers")) {
                generate_expr(expr)
            } else {
                format!("agi_json_escape_and_quote({})", generate_expr(expr))
            }
        }
        HirExpr::Identifier(_, ty, _) => {
            if matches!(key, Some("query" | "headers")) && ty == &Type::String {
                generate_expr(expr)
            } else if ty == &Type::String || ty == &Type::Unknown {
                format!("agi_json_escape_and_quote({})", generate_expr(expr))
            } else if ty.is_integer() {
                format!("agi_json_i64((int64_t)({}))", generate_expr(expr))
            } else if matches!(ty, Type::F32 | Type::F64) {
                format!("agi_json_f64((double)({}))", generate_expr(expr))
            } else {
                generate_expr(expr)
            }
        }
        HirExpr::Integer(_, _, _) => format!("agi_json_i64((int64_t)({}))", generate_expr(expr)),
        HirExpr::Float(_, _, _) => format!("agi_json_f64((double)({}))", generate_expr(expr)),
        HirExpr::Bool(_, _, _) => format!("(({}) ? \"true\" : \"false\")", generate_expr(expr)),
        HirExpr::ObjectLiteral(items, ty, _) => match ty {
            Type::Struct(name) => generate_struct_object_expr(items, name),
            _ => generate_json_object_expr(items),
        },
        HirExpr::ListLiteral(items, _, _) => generate_json_array_expr(items),
        _ => format!("agi_json_escape_and_quote({})", generate_expr(expr)),
    }
}

fn list_literal_numeric_elements(expr: &HirExpr) -> Option<Vec<String>> {
    match expr {
        HirExpr::ListLiteral(items, _, _) => {
            let mut out = vec![];
            for item in items {
                match item {
                    HirExpr::Integer(_, _, _)
                    | HirExpr::Float(_, _, _)
                    | HirExpr::Binary { .. }
                    | HirExpr::Call { .. }
                    | HirExpr::Identifier(_, _, _) => {
                        out.push(format!("(double)({})", generate_expr(item)));
                    }
                    // Elements read from another numeric list, whose element
                    // type can still be unknown for a plain `array`.
                    HirExpr::Index { object, .. } if matches!(object.ty(), Type::List(inner) if inner.is_numeric() || inner.as_ref() == &Type::Unknown) =>
                    {
                        out.push(format!("(double)({})", generate_expr(item)));
                    }
                    // Struct fields and any other expression typed as a number.
                    _ if item.ty().is_numeric() => {
                        out.push(format!("(double)({})", generate_expr(item)));
                    }
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn list_literal_nested_numeric_elements(expr: &HirExpr) -> Option<Vec<Vec<String>>> {
    match expr {
        HirExpr::ListLiteral(items, _, _) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(list_literal_numeric_elements(item)?);
            }
            Some(out)
        }
        _ => None,
    }
}

fn fold_sum(args: &[String]) -> String {
    args.iter().fold("0.0".to_string(), |acc, item| {
        format!("(({}) + ({}))", acc, item)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agilang_source::SourceFile;
    use std::fs;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_codegen_basic() {
        let source = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    let a = sqrt(9.0)\n    let b = pow(2.0, 3.0)\n    let m = median([1.0, 2.0, 3.0, 4.0])\n    print(\"Hello C Codegen\", a, b, m)\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("int32_t main_agi("));
        assert!(c_code.contains("#include <math.h>"));
        assert!(c_code.contains("#include <stdlib.h>"));
        assert!(c_code.contains("sqrt(9"));
        assert!(c_code.contains("pow(2"));
        assert!(c_code.contains("agi_stats_median((double[]){(double)(1"));
        assert!(c_code.contains("agi_print(\"Hello C Codegen\")"));
        assert!(c_code.contains("agi_print_f64((double)(a_v))"));
        assert!(c_code.contains("agi_print_f64((double)(b_v))"));
        assert!(c_code.contains("agi_print_f64((double)(m_v))"));
        assert!(c_code.contains("return 0;"));
        assert!(c_code.contains("int main(void)"));
    }

    #[test]
    fn test_codegen_string_concat_and_comparison_use_string_semantics() {
        let source = SourceFile::new(
            "strings.agi",
            "fn greet(name: string) -> string:\n    return \"hello, \" + name\n\nfn main() -> i32:\n    let env = \"prod\"\n    if env != \"local\":\n        print(greet(env))\n    if env == \"prod\":\n        print(\"ok\")\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("agi_string_concat(\"hello, \", name_v)"));
        assert!(c_code.contains("(agi_string_compare(env_v, \"local\") != 0)"));
        assert!(c_code.contains("(agi_string_compare(env_v, \"prod\") == 0)"));
        assert!(!c_code.contains("(\"hello, \" + name_v)"));
        assert!(!c_code.contains("(env_v != \"local\")"));
    }

    #[test]
    fn test_codegen_void_main_bridge_returns_zero() {
        let source = SourceFile::new(
            "void_main.agi",
            "fn main() -> void:\n    print(\"hello\")\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("void main_agi("));
        assert!(c_code.contains("    main_agi();\n    return 0;"));
        assert!(!c_code.contains("return (int32_t)main_agi();"));
    }

    #[test]
    fn test_codegen_inferred_void_main_bridge_returns_zero() {
        let source = SourceFile::new(
            "inferred_void_main.agi",
            "fn main():\n    print(\"hello\")\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("void main_agi("));
        assert!(c_code.contains("    main_agi();\n    return 0;"));
        assert!(!c_code.contains("return (int32_t)main_agi();"));
    }

    #[test]
    fn test_codegen_stats_list_overload_hir() {
        let source = SourceFile::new(
            "stats.agi",
            "fn main() -> f64:\n    let m = mean([1.0, 2.0, 3.0, 4.0])\n    let q = quantile([1.0, 2.0, 3.0, 4.0], 0.5)\n    let p = percentile([1.0, 2.0, 3.0, 4.0], 50.0)\n    let s = stddev([1.0, 2.0, 3.0, 4.0])\n    return m + q + p + s\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("agi_stats_mean((double[]){(double)(1"));
        assert!(c_code.contains("agi_stats_quantile((double[]){(double)(1"));
        assert!(c_code.contains("agi_stats_percentile((double[]){(double)(1"));
        assert!(c_code.contains("agi_stats_stddev((double[]){(double)(1"));
    }

    #[test]
    fn test_codegen_stats_named_list_variable_hir() {
        let source = SourceFile::new(
            "stats_var.agi",
            "fn main() -> f64:\n    let xs = [1.0, 2.0, 3.0, 4.0]\n    let m = mean(xs)\n    let q = quantile(xs, 0.5)\n    let p = percentile(xs, 50.0)\n    return m + q + p\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("agi_list_f64 xs_v = agi_list_from_array_f64"));
        assert!(c_code.contains("agi_stats_mean(xs_v.data, xs_v.length)"));
        assert!(c_code.contains("agi_stats_quantile(xs_v.data, xs_v.length, 0.5)"));
        assert!(c_code.contains("agi_stats_percentile(xs_v.data, xs_v.length, 50.0)"));
    }

    #[test]
    fn native_io_probe_compiles_and_runs_when_msvc_is_available() {
        let src = include_str!("../../../examples/native/native_io.agi");
        let source = SourceFile::new("native_io.agi", src);
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(code.contains("int main(int argc, char **argv)"));
        assert!(code.contains("agi_io_str_from_bytes(raw_v)"));
        if let Some((status, _)) = compile_and_run_with_runtime_stub("native_io.agi", src) {
            assert_eq!(status, 0);
        }
    }

    #[test]
    fn worker_and_packed_tensor_probes() {
        for src in [
            include_str!("../../../examples/native/tasks_probe.agi"),
            include_str!("../../../examples/native/token_loss_probe.agi"),
            include_str!("../../../examples/native/packed_probe.agi"),
            include_str!("../../../examples/native/voice_probe.agi"),
        ] {
            let source = SourceFile::new("native_io.agi", src);
            let hir = agilang_compiler::hir(&source).unwrap();
            assert!(generate(&hir).contains("agi_io_"));
            if let Some((code, _)) = compile_and_run_with_runtime_stub("native_io.agi", src) {
                assert_eq!(code, 0);
            }
        }
    }

    fn generate_src(src: &str) -> String {
        let source = SourceFile::new("guard.agi", src);
        generate(&agilang_compiler::hir(&source).unwrap())
    }

    #[test]
    fn tokenizer_numeric_operations() {
        let src = include_str!("../../../examples/native/tokenizer_numbers.agi");
        let code = generate_src(src);
        assert!(code.contains("INT64_C(65535) * 65537"));
        assert!(code.contains("agi_rem_i64("));
        if let Some((status, _)) = compile_and_run_with_runtime_stub("native_io.agi", src) {
            assert_eq!(status, 0);
        }
    }

    #[test]
    fn negative_literals_and_shifts_are_64_bit() {
        let code = generate_src(concat!(
            "fn main() -> i32:\n",
            "    let a: i64 = -2147483648\n",
            "    let b: i64 = -3988292385\n",
            "    print(a << 1, b >> 3, a & b)\n",
            "    return 0\n",
        ));
        assert!(code.contains("(-INT64_C(2147483648))"));
        assert!(code.contains("(-INT64_C(3988292385))"));
        assert!(code.contains("agi_shl_i64(") && code.contains("agi_shr_i64("));
        assert!(code.contains(" & "));
    }

    #[test]
    fn scope_guard_only_wraps_functions_that_can_allocate() {
        let code = generate_src(concat!(
            "fn read_at(xs: array, i: i64) -> f64:\n",
            "    let v: f64 = xs[i]\n",
            "    return v\n\n",
            "fn twice(xs: array, i: i64) -> f64:\n",
            "    return read_at(xs, i) * 2.0\n\n",
            "fn grow(xs: array) -> i64:\n",
            "    append(xs, 1.0)\n",
            "    return len(xs)\n\n",
            "fn uses_grow(xs: array) -> i64:\n",
            "    return grow(xs) + 1\n\n",
            "fn make(n: i64) -> array:\n",
            "    let out: array = [0.0]\n",
            "    return out\n\n",
            "fn main() -> i32:\n",
            "    let xs: array = [1.0, 2.0]\n",
            "    print(twice(xs, 1))\n",
            "    print(uses_grow(xs))\n",
            "    print(len(make(3)))\n",
            "    return 0\n",
        ));
        assert!(
            !code.contains("agi_body_read_at("),
            "leaf reader is unguarded"
        );
        assert!(
            !code.contains("agi_body_twice("),
            "caller of only pure functions is unguarded"
        );
        assert!(code.contains("agi_body_grow("), "append can allocate");
        assert!(
            code.contains("agi_body_uses_grow("),
            "allocation propagates to callers"
        );
        assert!(code.contains("agi_body_make("), "a returned list is cloned");
        assert!(
            code.contains("agi_body_main("),
            "main calls allocating functions"
        );
    }

    #[test]
    fn scope_guard_preserves_owned_text_and_propagates_allocations() {
        let code = generate_src(concat!(
            "fn pure(n: i64) -> i64:\n",
            "    return n + 1\n\n",
            "fn passthrough(s: string) -> string:\n",
            "    return s\n\n",
            "fn set_at(xs: array, i: i64) -> void:\n",
            "    xs[i] = 7.0\n\n",
            "fn number(n: i64) -> string:\n",
            "    return n.to_string()\n\n",
            "fn join(a: string, b: string) -> string:\n",
            "    return a + b\n\n",
            "fn consume(n: i64) -> i64:\n",
            "    return str_len_bytes(join(number(n), \"!\"))\n\n",
            "fn nested() -> i64:\n",
            "    let grid = [[1.0, 2.0], [3.0, 4.0]]\n",
            "    return len(grid[0])\n\n",
            "fn main() -> i32:\n",
            "    print(consume(pure(42)))\n",
            "    print(nested())\n",
            "    print(passthrough(\"ok\"))\n",
            "    return 0\n",
        ));
        assert!(!code.contains("agi_body_pure("));
        assert!(!code.contains("agi_body_passthrough("));
        assert!(!code.contains("agi_body_set_at("));
        for name in ["number", "join", "consume", "nested", "main"] {
            assert!(
                code.contains(&format!("agi_body_{name}(")),
                "{name} must preserve scope cleanup"
            );
        }
        assert!(code.contains("agi_str_leave(str_mark, result)"));
    }

    #[test]
    fn scope_guard_follows_user_overrides_of_intrinsics() {
        let code = generate_src(concat!(
            "fn to_f64(n: i64) -> f64:\n",
            "    let v: array = [0.0]\n",
            "    append(v, 1.0)\n",
            "    let x: f64 = v[1]\n",
            "    return x\n\n",
            "fn half(n: i64) -> f64:\n",
            "    return to_f64(n) / 2.0\n\n",
            "fn main() -> i32:\n",
            "    print(half(3))\n",
            "    return 0\n",
        ));
        assert!(code.contains("#define agi_io_to_f64 to_f64_agi"));
        assert!(code.contains("agi_body_to_f64("));
        assert!(
            code.contains("agi_body_half("),
            "a call to an allocating user override keeps the guard"
        );
    }

    #[test]
    fn called_identifiers_finds_calls_only() {
        let calls = called_identifiers("x = foo(a) + bar (b); int64_t y = (int64_t)(z); baz;");
        assert_eq!(calls, vec!["foo", "bar"]);
    }

    #[test]
    fn to_string_returns_owned_text() {
        let src = include_str!("../../../examples/native/text_owned.agi");
        let source = SourceFile::new("native_io.agi", src);
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(code.contains("return agi_string_copy(buffer);"));
        assert!(!code.contains("static char buffer"));
        if let Some((status, _)) = compile_and_run_with_runtime_stub("native_io.agi", src) {
            assert_eq!(status, 0);
        }
    }

    #[test]
    fn sleep_ms_is_a_native_intrinsic() {
        let src = include_str!("../../../examples/native/sleep_probe.agi");
        let source = SourceFile::new("native_io.agi", src);
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(code.contains("agi_io_sleep_ms(20)"));
        assert!(code.contains("CREATE_WAITABLE_TIMER_HIGH_RESOLUTION"));
        if let Some((status, _)) = compile_and_run_with_runtime_stub("native_io.agi", src) {
            assert_eq!(status, 0);
        }
    }

    #[test]
    fn audio_capture_is_event_driven() {
        let src = include_str!("../../../examples/native/audio_capture_rate.agi");
        let source = SourceFile::new("audio_capture_rate.agi", src);
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(code.contains("CALLBACK_EVENT"));
        assert!(code.contains("WaitForSingleObject(s->ready,"));
        assert!(code.contains("CloseHandle(s->ready)"));
        assert!(!code.contains("waveInOpen(&s->in,WAVE_MAPPER,&fmt,0,0,CALLBACK_NULL)"));
    }

    #[test]
    fn native_runtime_lifetime_probe() {
        let src = include_str!("../../../examples/native/runtime_lifetime.agi");
        let source = SourceFile::new("native_io.agi", src);
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(code.contains("agi_str_leave(str_mark, result)"));
        assert!(code.contains("agi_nested_leave(nested_mark)"));
        if let Some((status, _)) = compile_and_run_with_runtime_stub("native_io.agi", src) {
            assert_eq!(status, 0);
        }
    }

    #[test]
    fn test_codegen_gpu_matmul_calls_accelerator_abi() {
        let source = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    let a = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]\n    let b = [7.0, 8.0, 9.0, 10.0, 11.0, 12.0]\n    let c = gpu_matmul(a, b, 2, 3, 2, 2)\n    print(c[0])\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("extern uint32_t agi_accelerator_matmul_f32("));
        assert!(c_code.contains("agi_list_f64 c_v = agi_gpu_matmul_f64(a_v, b_v, (int64_t)(2), (int64_t)(3), (int64_t)(2), (int64_t)(2));"));
        assert!(c_code.contains("agi_list_get_f64(c_v, (int64_t)(0))"));
    }

    #[test]
    fn test_codegen_net_builtins_embed_sockets_only_when_used() {
        let source = SourceFile::new(
            "net.agi",
            "fn main() -> i32:\n    let s: i64 = net_listen(\"127.0.0.1\", 0)\n    let c: i64 = net_accept(s)\n    let t: string = net_recv(c, 100)\n    print(net_send(c, t), net_port(s), net_status(c), net_timeout_ms(c, 5), net_connect(\"127.0.0.1\", 1), net_close(c))\n    return 0\n",
        );
        let c_code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(c_code.contains("static int64_t agi_io_net_listen(const char *host, int64_t port)"));
        assert!(c_code.contains("agi_io_net_listen(\"127.0.0.1\", 0)"));
        assert!(c_code.contains("agi_io_net_recv(c_v, 100)"));
        assert!(c_code.contains("agi_io_net_send(c_v, t_v)"));
        let handles = c_code.find("static int64_t agi_next_handle(").unwrap();
        let net = c_code
            .find("static agi_net_slot agi_net_slots[AGI_NET_SLOTS];")
            .unwrap();
        assert!(handles < net, "net_.h needs agi_next_handle defined first");

        let plain = SourceFile::new(
            "plain.agi",
            "fn main() -> i32:\n    print(file_size(\"x\"))\n    return 0\n",
        );
        let p_code = generate(&agilang_compiler::hir(&plain).unwrap());
        assert!(!p_code.contains("agi_net_slots"));
        assert!(!p_code.contains("winsock2.h"));
    }

    #[test]
    fn native_autograd_probe() {
        let src = include_str!("../../../examples/native/autograd_probe.agi");
        let source = SourceFile::new("autograd_probe.agi", src);
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(code.contains("extern int64_t agi_ad_update("));
        assert!(code.contains("agi_io_ad_linear("));
    }

    #[test]
    fn test_codegen_sys_memory_embeds_its_header_only_when_used() {
        let source = SourceFile::new(
            "mem.agi",
            "fn main() -> i32:\n    print(sys_memory(1))\n    return 0\n",
        );
        let c_code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(c_code.contains("agi_io_sys_memory(1)"));
        assert!(c_code.contains("static int64_t agi_io_sys_memory(int64_t field)"));
        let native = c_code.find("static int64_t agi_io_monotonic_ns(").unwrap();
        let memory = c_code.find("static int64_t agi_io_sys_memory(").unwrap();
        assert!(native < memory, "system_memory.h needs native_io.h first");
        // macOS: <sys/sysctl.h> needs BSD types that _POSIX_C_SOURCE alone hides.
        let darwin = c_code
            .find(
                "#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)\n#define _DARWIN_C_SOURCE\n",
            )
            .expect("_DARWIN_C_SOURCE for macOS");
        assert!(
            darwin < c_code.find("#include").unwrap(),
            "must precede every #include"
        );

        let plain = SourceFile::new(
            "plain.agi",
            "fn main() -> i32:\n    print(monotonic_ns())\n    return 0\n",
        );
        let p_code = generate(&agilang_compiler::hir(&plain).unwrap());
        assert!(!p_code.contains("agi_io_sys_memory"));
        assert!(!p_code.contains("psapi.h"));
    }

    #[test]
    fn test_codegen_fetch_builtins_use_runtime_abi_only_when_used() {
        let source = SourceFile::new(
            "fetch.agi",
            "fn main() -> i32:\n    let n: i64 = http_download(\"https://example.org/a.gz\", \"a.gz\")\n    let m: i64 = gz_decompress(\"a.gz\", \"a.txt\")\n    let k: i64 = bz2_decompress(\"b.bz2\", \"b.xml\")\n    print(n + m + k)\n    return 0\n",
        );
        let code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(
            code.contains("extern int64_t agi_http_download(const char *url, const char *path);")
        );
        assert!(code.contains("agi_io_http_download(\"https://example.org/a.gz\", \"a.gz\")"));
        // Decompression is AGILANG code from the prelude, not the runtime library.
        assert!(code.contains("gz_decompress_agi("));
        assert!(code.contains("bz2_decompress_agi("));
        assert!(!code.contains("agi_io_gz_decompress(\"a.gz\""));

        let plain = SourceFile::new(
            "plain.agi",
            "fn main() -> i32:\n    print(file_size(\"x\"))\n    return 0\n",
        );
        let p_code = generate(&agilang_compiler::hir(&plain).unwrap());
        assert!(!p_code.contains("agi_http_download"));
    }

    #[test]
    fn test_codegen_gpu_tensors_use_device_tensor_abi_only_when_used() {
        let source = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    let h: i64 = gpu_tensor_new(4)\n    let xs: array = [1.0, 2.0]\n    let s: i64 = gpu_tensor_write(h, 0, xs, 0, 2)\n    let r: array = gpu_tensor_read(h, 0, 2)\n    print(len(r), s, gpu_tensor_matmul(h, 0, h, 0, h, 0, 1, 1, 1, 3), gpu_tensor_release(h))\n    return 0\n",
        );
        let c_code = generate(&agilang_compiler::hir(&source).unwrap());
        assert!(c_code
            .contains("extern uint32_t agi_gpu_tensor_new(size_t len, uint64_t* out_handle);"));
        assert!(c_code.contains("agi_io_gpu_tensor_write(h_v, 0, xs_v, 0, 2)"));
        assert!(c_code.contains("agi_io_gpu_tensor_matmul("));
        assert!(!c_code.contains("agi_accelerator_matmul_f32"));

        let elementwise = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    print(gpu_tensor_fill(1, 0, 2, 0.5), gpu_tensor_adamw(1, 2, 3, 4, 0, 2, 1, 0.01, 0.9, 0.999, 0.00000001, 0.0))\n    return 0\n",
        );
        let e_code = generate(&agilang_compiler::hir(&elementwise).unwrap());
        assert!(e_code.contains("agi_io_gpu_tensor_fill(1, 0, 2, 0.5)"));
        assert!(e_code.contains("agi_io_gpu_tensor_adamw(1, 2, 3, 4, 0, 2, 1, "));
        assert!(e_code.contains("extern uint32_t agi_gpu_tensor_adamw("));

        let kernel = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    let hs: array = [1.0, 2.0]\n    print(gpu_tensor_kernel(1, hs, [0.0, 0.0, 4.0]))\n    return 0\n",
        );
        let k_code = generate(&agilang_compiler::hir(&kernel).unwrap());
        assert!(k_code.contains("agi_io_gpu_tensor_kernel(1, "));
        assert!(k_code.contains("extern uint32_t agi_gpu_tensor_kernel("));

        let matmul_only = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    let a = [1.0]\n    let c = gpu_matmul(a, a, 1, 1, 1, 2)\n    print(c[0])\n    return 0\n",
        );
        let c_code = generate(&agilang_compiler::hir(&matmul_only).unwrap());
        assert!(!c_code.contains("agi_gpu_tensor_"));
    }

    #[test]
    fn test_codegen_omits_gpu_helper_when_unused() {
        let source = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    print(sqrt(4.0))\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(!c_code.contains("agi_accelerator_matmul_f32"));
    }

    #[test]
    fn test_codegen_prints_untyped_array_element_as_number() {
        let source = SourceFile::new(
            "test.agi",
            "fn main() -> i32:\n    let xs: array = [1.0, 2.0]\n    print(xs[1])\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("agi_print_f64((double)(agi_list_get_f64(xs_v, (int64_t)(1))))"));
    }

    #[test]
    fn test_codegen_list_index_uses_bounds_checked_helper() {
        let source = SourceFile::new(
            "list_index.agi",
            "fn main() -> f64:\n    let xs = [10.0, 20.0, 30.0]\n    let v = xs[1]\n    return v\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("static double agi_list_get_f64(agi_list_f64 xs, int64_t idx)"));
        assert!(c_code.contains("agi_list_get_f64(xs_v, (int64_t)(1))"));
    }

    #[test]
    fn test_codegen_list_assignment_and_append_lowering() {
        let source = SourceFile::new(
            "list_mut.agi",
            "fn main() -> i32:\n    let values = [1.0, 2.0, 3.0]\n    values[1] = 9.0\n    append(values, 10.0)\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("agi_list_set_f64(values_v, (int64_t)(1), (double)(9"));
        assert!(c_code.contains("agi_list_push_f64(&values_v, (double)(10"));
    }

    #[test]
    fn test_codegen_fresh_list_locals_return_without_copy() {
        let source = SourceFile::new(
            "fresh.agi",
            concat!(
                "fn make(n: i64) -> array:\n    let v: array = list_new(n, 0.0)\n    v[0] = 1.0\n    append(v, 2.0)\n    return v\n\n",
                "fn same(p: array) -> array:\n    return p\n\n",
                "fn alias(n: i64) -> array:\n    let v: array = list_new(n, 0.0)\n    let w: array = v\n    return v\n\n",
                "fn rebound(p: array) -> array:\n    let v: array = list_new(2, 0.0)\n    v = p\n    return v\n\n",
                "fn stored(n: i64) -> array:\n    let v: array = list_new(n, 0.0)\n    let both: array = [1.0]\n    append(both, v[0])\n    return v\n\n",
                "fn main() -> i32:\n    let a: array = make(3)\n    let b: array = same(a)\n    let c: array = alias(2)\n    let d: array = rebound(a)\n    let e: array = stored(2)\n    print(len(b) + len(c) + len(d) + len(e))\n    return 0\n",
            ),
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);
        let body = |name: &str| -> String {
            let start = c_code
                .find(&format!("agi_body_{name}("))
                .or_else(|| c_code.find(&format!("agi_list_f64 {name}_agi(agi_list_f64 p_v) {{")))
                .unwrap_or_else(|| panic!("no body for {name}"));
            let rest = &c_code[start..];
            rest[..rest.find("\n}\n").unwrap()].to_string()
        };
        assert!(
            body("make").contains("return v_v;"),
            "fresh local returned without a copy"
        );
        assert!(!body("make").contains("agi_list_clone_value_f64"));
        assert!(
            body("same").contains("agi_list_clone_value_f64(p_v)"),
            "a parameter is still copied"
        );
        assert!(
            body("alias").contains("agi_list_clone_value_f64(v_v)"),
            "an aliased local is still copied"
        );
        assert!(
            body("rebound").contains("agi_list_clone_value_f64(v_v)"),
            "a reassigned local is still copied"
        );
        assert!(
            body("stored").contains("return v_v;"),
            "reading an element does not alias the list"
        );
    }

    #[test]
    fn test_codegen_nested_numeric_list_literal() {
        let source = SourceFile::new(
            "nested.agi",
            "fn main() -> i32:\n    let grid = [[1.0, 2.0], [3.0, 4.0]]\n    let row = grid[1]\n    let x = row[0]\n    print(x)\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("typedef struct {\n    agi_list_f64* data;"));
        assert!(c_code.contains("agi_list_list_f64 grid_v = agi_list_from_array_list_f64"));
        assert!(c_code.contains("agi_list_get_list_f64(grid_v, (int64_t)(1))"));
    }

    #[test]
    fn test_codegen_while_loop_lowering() {
        let source = SourceFile::new(
            "while_loop.agi",
            "fn main() -> i32:\n    let value = 0\n    while value < 3:\n        value = value + 1\n    return value\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("while ((value_v < 3)) {"));
        assert!(c_code.contains("value_v = (value_v + 1);"));
    }

    #[test]
    fn test_codegen_compound_assignment_lowering() {
        let source = SourceFile::new(
            "compound.agi",
            "fn main() -> i32:\n    let value = 1\n    value += 2\n    value *= 3\n    return value\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("value_v = (value_v + 2);"));
        assert!(c_code.contains("value_v = (value_v * 3);"));
    }

    #[test]
    fn test_codegen_elif_lowering() {
        let source = SourceFile::new(
            "elif.agi",
            "fn main() -> i32:\n    let value = 1\n    if value == 0:\n        return 0\n    elif value == 1:\n        return 1\n    else:\n        return 2\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("if ((value_v == 0)) {"));
        assert!(c_code.contains("else {\n        if ((value_v == 1)) {"));
    }

    #[test]
    fn test_codegen_break_and_continue_lowering() {
        let source = SourceFile::new(
            "loop_control.agi",
            "fn main() -> i32:\n    let value = 0\n    while value < 5:\n        value += 1\n        if value == 2:\n            continue\n        if value == 4:\n            break\n    return value\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("continue;"));
        assert!(c_code.contains("break;"));
    }

    #[test]
    fn test_codegen_exec_native_stats_binary() {
        if !cfg!(windows) {
            return;
        }

        let where_out = Command::new("cmd")
            .args(["/C", "where cl.exe"])
            .output()
            .expect("failed to probe cl.exe");
        if !where_out.status.success() {
            return;
        }

        let source = SourceFile::new(
            "exec_stats.agi",
            "fn main() -> f64:\n    let m = mean([1.0, 2.0, 3.0, 4.0])\n    let d = median([1.0, 2.0, 3.0, 4.0])\n    let q = quantile([1.0, 2.0, 3.0, 4.0], 0.5)\n    let p = percentile([1.0, 2.0, 3.0, 4.0], 50.0)\n    let v = variance([1.0, 2.0, 3.0, 4.0])\n    let s = stddev([1.0, 2.0, 3.0, 4.0])\n    return m + d + q + p + v + s\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "agilang_codegen_exec_{}_{}",
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&dir).unwrap();

        let c_path = dir.join("app.c");
        let exe_path = dir.join("app.exe");
        fs::write(&c_path, c_code).unwrap();

        let compile = Command::new("cmd")
            .args([
                "/C",
                &format!(
                    "cl.exe /nologo /O2 /Fe:\"{}\" \"{}\"",
                    exe_path.display(),
                    c_path.display()
                ),
            ])
            .output()
            .unwrap();

        if !compile.status.success() {
            panic!(
                "failed to compile generated C. stdout: {} stderr: {}",
                String::from_utf8_lossy(&compile.stdout),
                String::from_utf8_lossy(&compile.stderr)
            );
        }

        let run = Command::new(&exe_path).output().unwrap();
        assert_eq!(run.status.code(), Some(12));

        fs::remove_dir_all(&dir).ok();
    }

    fn compile_and_run_with_runtime_stub(
        source_name: &str,
        source_text: &str,
    ) -> Option<(i32, String)> {
        if cfg!(windows) {
            let where_out = Command::new("cmd")
                .args(["/C", "where cl.exe"])
                .output()
                .ok()?;
            if !where_out.status.success() {
                return None;
            }
        } else if source_name != "native_io.agi" {
            return None;
        }

        let source = SourceFile::new(source_name, source_text);
        let hir = agilang_compiler::hir(&source).ok()?;
        let c_code = generate(&hir);

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "agilang_codegen_entry_{}_{}",
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&dir).unwrap();

        let c_path = dir.join("app.c");
        let runtime_stub_path = dir.join("runtime_stub.c");
        let exe_path = dir.join("app.exe");
        fs::write(&c_path, c_code).unwrap();
        fs::write(
            &runtime_stub_path,
            "void agi_print(const char* msg) { (void)msg; }\n\
             const char* agi_http_get(const char* url) { (void)url; return \"\"; }\n\
             const char* agi_http_post(const char* url, const char* body) { (void)url; (void)body; return \"\"; }\n\
             const char* agi_http_get_json(const char* url) { (void)url; return \"{}\"; }\n\
             const char* agi_http_post_json(const char* url, const char* body) { (void)url; (void)body; return \"{}\"; }\n\
             const char* agi_http_request_json(const char* request_json) { (void)request_json; return \"{}\"; }\n",
        )
        .unwrap();
        let compile = if cfg!(windows) {
            Command::new("cmd")
                .args([
                    "/C",
                    &format!(
                        "cl.exe /nologo /O2 /Fe:\"{}\" \"{}\" \"{}\"",
                        exe_path.display(),
                        c_path.display(),
                        runtime_stub_path.display()
                    ),
                ])
                .output()
                .unwrap()
        } else {
            Command::new("cc")
                .arg("-std=c11")
                .arg("-fwrapv")
                .arg(&c_path)
                .arg(&runtime_stub_path)
                .args(["-lm", "-pthread", "-o"])
                .arg(&exe_path)
                .output()
                .unwrap()
        };

        if !compile.status.success() {
            panic!(
                "failed to compile generated C. stdout: {} stderr: {}",
                String::from_utf8_lossy(&compile.stdout),
                String::from_utf8_lossy(&compile.stderr)
            );
        }

        let run = Command::new(&exe_path).output().unwrap();
        let result = (
            run.status.code().unwrap_or_default(),
            String::from_utf8_lossy(&run.stdout).to_string(),
        );
        fs::remove_dir_all(&dir).ok();
        Some(result)
    }

    #[test]
    fn test_codegen_for_in_emits_real_loop_with_typed_bindings() {
        let source = SourceFile::new(
            "for_in.agi",
            "fn total(values: array) -> f64:\n    let result: f64 = 0.0\n    for value in values:\n        result += value\n    return result\n\nfn last_index(values: array) -> i64:\n    let last: i64 = -1\n    for i, value in values:\n        last = i\n    return last\n\nfn main() -> i32:\n    return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(!c_code.contains("unsupported for-in"));
        assert!(c_code.contains("agi_list_f64 agi_iter_"));
        assert!(c_code.contains("double value_v = (double)(agi_iter_"));
        assert!(c_code.contains("int64_t i_v = (int64_t)agi_index_"));
    }

    #[test]
    fn test_codegen_exec_for_in_sums_list() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "for_in_exec.agi",
            "fn main() -> i32:\n    let values: array = [1.0, 2.0, 3.0, 4.0]\n    let total: f64 = 0.0\n    for value in values:\n        total += value\n    let last: i64 = -1\n    let seen: f64 = 0.0\n    for i, value in values:\n        last = i\n        seen += value\n    if total == 10.0 and last == 3 and seen == 10.0:\n        return 0\n    return 1\n",
        ) else {
            return;
        };
        assert_eq!(code, 0);
    }

    #[test]
    fn test_codegen_exec_void_main_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "void_exec.agi",
            "fn main() -> void:\n    print(\"hello\")\n",
        ) else {
            return;
        };
        assert_eq!(code, 0);
    }

    #[test]
    fn test_codegen_exec_inferred_void_main_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "inferred_void_exec.agi",
            "fn main():\n    print(\"hello\")\n",
        ) else {
            return;
        };
        assert_eq!(code, 0);
    }

    #[test]
    fn test_codegen_exec_void_helper_main_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "void_helper_exec.agi",
            "fn helper() -> void:\n    print(\"helper\")\n\nfn main() -> void:\n    helper()\n",
        ) else {
            return;
        };
        assert_eq!(code, 0);
    }

    #[test]
    fn test_codegen_exec_i32_main_binary_preserves_exit_code() {
        let Some((code, _stdout)) =
            compile_and_run_with_runtime_stub("i32_exec.agi", "fn main() -> i32:\n    return 7\n")
        else {
            return;
        };
        assert_eq!(code, 7);
    }

    #[test]
    fn test_codegen_exec_while_loop_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "while_exec.agi",
            "fn main() -> i32:\n    let value = 0\n    while value < 4:\n        value = value + 1\n    return value\n",
        ) else {
            return;
        };
        assert_eq!(code, 4);
    }

    #[test]
    fn test_codegen_exec_compound_assignment_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "compound_exec.agi",
            "fn main() -> i32:\n    let value = 1\n    value += 2\n    value *= 3\n    return value\n",
        ) else {
            return;
        };
        assert_eq!(code, 9);
    }

    #[test]
    fn test_codegen_exec_elif_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "elif_exec.agi",
            "fn main() -> i32:\n    let value = 1\n    if value == 0:\n        return 0\n    elif value == 1:\n        return 7\n    else:\n        return 2\n",
        ) else {
            return;
        };
        assert_eq!(code, 7);
    }

    #[test]
    fn test_codegen_exec_break_and_continue_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "loop_control_exec.agi",
            "fn main() -> i32:\n    let value = 0\n    while value < 5:\n        value += 1\n        if value == 2:\n            continue\n        if value == 4:\n            break\n    return value\n",
        ) else {
            return;
        };
        assert_eq!(code, 4);
    }

    #[test]
    fn generated_runtime_contains_deterministic_list_ownership_helpers() {
        let program = HirProgram {
            structs: vec![],
            enums: vec![],
            aliases: vec![],
            globals: vec![],
            externs: vec![],
            functions: vec![],
        };
        let c_code = generate(&program);
        assert!(c_code.contains("static void agi_list_free_f64"));
        assert!(c_code.contains("static bool agi_list_reserve_f64"));
        assert!(c_code.contains("static bool agi_list_insert_f64"));
        assert!(c_code.contains("static bool agi_list_remove_f64"));
        assert!(c_code.contains("static void agi_list_free_list_f64"));
    }

    #[test]
    fn test_codegen_struct_typedef_and_member_access() {
        let source = SourceFile::new(
            "point.agi",
            "struct Point:\n    x: i32\n    y: i32\n\nfn main() -> i32:\n    let point: Point = {x: 2, y: 5}\n    point.x = point.x + 3\n    return point.x + point.y\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("struct Point {\n    int32_t x;\n    int32_t y;\n};"));
        assert!(c_code.contains("point_v.x = (point_v.x + 3);"));
        assert!(c_code.contains("return (point_v.x + point_v.y);"));
    }

    #[test]
    fn test_codegen_exec_struct_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "struct_exec.agi",
            "struct Point:\n    x: i32\n    y: i32\n\nfn main() -> i32:\n    let point: Point = {x: 2, y: 5}\n    point.x = point.x + 3\n    return point.x + point.y\n",
        ) else {
            return;
        };
        assert_eq!(code, 10);
    }

    #[test]
    fn test_codegen_enum_typedef_and_variant_lowering() {
        let source = SourceFile::new(
            "enum.agi",
            "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn main() -> bool:\n    let status: Status = Status.Active\n    return status == Status.Active\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("typedef enum {\n    Status_Pending,\n    Status_Active,\n    Status_Suspended\n} Status;"));
        assert!(c_code.contains("Status status_v = Status_Active;"));
        assert!(c_code.contains("return (status_v == Status_Active);"));
    }

    #[test]
    fn test_codegen_exec_enum_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "enum_exec.agi",
            "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn main() -> i32:\n    let status: Status = Status.Active\n    if status == Status.Active:\n        return 7\n    return 2\n",
        ) else {
            return;
        };
        assert_eq!(code, 7);
    }

    #[test]
    fn test_codegen_match_lowers_to_switch() {
        let source = SourceFile::new(
            "match.agi",
            "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn status_code(status: Status) -> i32:\n    match status:\n        Status.Pending:\n            return 1\n        Status.Active:\n            return 2\n        _:\n            return 0\n",
        );
        let hir = agilang_compiler::hir(&source).unwrap();
        let c_code = generate(&hir);

        assert!(c_code.contains("switch (status_v) {"));
        assert!(c_code.contains("case Status_Pending:"));
        assert!(c_code.contains("case Status_Active:"));
        assert!(c_code.contains("default:"));
    }

    #[test]
    fn test_codegen_exec_match_binary() {
        let Some((code, _stdout)) = compile_and_run_with_runtime_stub(
            "match_exec.agi",
            "enum Status:\n    Pending\n    Active\n    Suspended\n\nfn main() -> i32:\n    let status: Status = Status.Active\n    match status:\n        Status.Pending:\n            return 1\n        Status.Active:\n            return 7\n        Status.Suspended:\n            return 3\n",
        ) else {
            return;
        };
        assert_eq!(code, 7);
    }
}
