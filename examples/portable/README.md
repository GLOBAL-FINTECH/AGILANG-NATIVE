# Run an AGILANG program on a device with a modern browser

Build once on a development machine. The destination needs JavaScript modules and BigInt. It does not need Cargo, a C compiler, npm or the AGILANG CLI. This experimental target packages the compiler's checked program representation and a small interpreter in one file.

From the repository root on the feature/portable-web branch, run the following commands. On Windows PowerShell, use .\target\release\agilang.exe in place of ./target/release/agilang.

```sh
cargo build --release -p agilang-native-cli
./target/release/agilang web examples/portable/hello.agi -o hello.html
./target/release/agilang web examples/portable/hello.agi -o hello.mjs
```

Open hello.html in a full browser. If a phone's file viewer does not execute JavaScript, serve the page as static HTML and open its URL in the browser. The output should include AGILANG portable, 5050 and Exit 0. Run again starts a fresh execution. The page uses an inline module. A site enforcing a restrictive content security policy can instead import the external module in its own page.

## Embed in a JavaScript host

Save the following as launch.mjs beside hello.mjs and run node launch.mjs. A browser module can use the same import. Importing alone does not start the program.

```js
import { run } from './hello.mjs'
const lines = []
const status = run(line => lines.push(line))
console.log(lines.join('\n'), String(status))
```

An integer result is a JavaScript BigInt. The optional second parameter is a positive instruction budget, one million by default. Deep recursion, invalid indexes and exhausted budgets throw exceptions. Only deploy trusted programs. The limits do not isolate hostile code or guarantee a fixed memory footprint. Generated files contain readable program data. Keep secrets and private service operations on the server.

## Compatibility

Start with a single .agi file and a parameterless main. This version implements basic scalar arithmetic, comparisons, strings, functions, if/else, while, break, continue, flat numeric arrays, basic structs, print, len, append, list_new, sqrt and numeric to_string. Use while for iteration. Match, enum variants, for-in, indirect calls and unsupported built-ins are rejected. Native file access, threads, GPU, database, network, HSM and device drivers remain outside this target. Numeric conversions, formatting, array aliasing and overflow may differ from native execution. Test each application before deployment.

The Portable AGILANG workflow compares hello.agi against native output, checks the offline EMV simulator as a module and runs the HTML in headless Chrome. It does not test physical payment hardware or mobile operating systems.
