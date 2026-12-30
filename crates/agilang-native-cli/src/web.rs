use agilang_ir::HirProgram;
use anyhow::{bail, Result};
use serde_json::Value;
use std::path::Path;

const RUNTIME: &str = include_str!("portable.mjs");
const HEADER: &str = r#"<!doctype html>
<html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>AGILANG Portable</title>
<style>
body{background:#101925;color:#dbedfc;margin:8vw;font:16px system-ui}
h1{font-size:16px;color:#61ddca}pre{white-space:pre-wrap;overflow-wrap:anywhere}
button{background:#61ddca;color:#101925;border:none;padding:12px 20px;border-radius:8px}
</style>
<h1>AGILANG / PORTABLE</h1><pre id="output"></pre><button id="again">Run again</button>
<script type="module">
"#;
const FOOTER: &str = r#"
function start() {
  const output = document.querySelector('#output');
  output.textContent = '';
  try {
    const status = run(line => output.append(line + '\n'));
    output.append('\nExit ' + String(status ?? 0));
  } catch (error) { output.append('Error: ' + error.message); }
}
document.querySelector('#again').onclick = start;
start();
</script></html>
"#;

fn prepare(node: &mut Value, names: &[&str]) -> Result<()> {
    match node {
        Value::Object(map) => {
            if let Some(Value::Array(parts)) = map.get_mut("Integer") {
                // Preserve exact integers before JavaScript parses the JSON.
                parts[0] = Value::String(parts[0].to_string());
            }
            if let Some(call) = map.get("Call") {
                let Some(name) = call["callee"]["Identifier"][0].as_str() else {
                    bail!("web target requires direct function calls");
                };
                if !names.contains(&name) {
                    bail!("web target does not support function {name}");
                }
            }
            for (key, child) in map.iter_mut() {
                if matches!(key.as_str(), "Match" | "ForIn" | "EnumVariant") {
                    bail!("web target does not support {key}");
                }
                prepare(child, names)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                prepare(item, names)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn render(program: &HirProgram, html: bool) -> Result<String> {
    let mut names = vec!["print", "len", "append", "list_new", "to_string", "sqrt"];
    let mut main_found = false;
    for function in &program.functions {
        names.push(&function.name);
        if function.name == "main" && function.params.is_empty() {
            main_found = true;
        }
    }
    if !main_found {
        bail!("web target requires main() without parameters");
    }
    let mut data = serde_json::to_value(program)?;
    prepare(&mut data, &names)?;
    let json = serde_json::to_string(&data)?.replace('<', "\\u003c");
    let quoted = serde_json::to_string(&json)?;
    let module = format!("const program = JSON.parse({quoted});\n{RUNTIME}\n");
    if html {
        Ok(format!("{HEADER}{module}{FOOTER}"))
    } else {
        Ok(module)
    }
}

pub fn build(args: Vec<String>) -> Result<()> {
    let [input, flag, output] = args.as_slice() else {
        bail!("usage: agilang web source.agi -o app.html|app.mjs");
    };
    if flag != "-o" || !input.ends_with(".agi") {
        bail!("expected an .agi source and -o output path");
    }
    let html = match Path::new(output).extension().and_then(|s| s.to_str()) {
        Some("html") => true,
        Some("mjs") => false,
        _ => bail!("web output must end in .html or .mjs"),
    };
    let source = super::load_optional(Some(input.clone()))?;
    let program = match agilang_compiler::hir(&source) {
        Ok(program) => program,
        Err(errors) => return super::report(&source, errors),
    };
    std::fs::write(output, render(&program, html)?)?;
    Ok(())
}
