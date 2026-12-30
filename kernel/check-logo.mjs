// QEMU monitor screendump produces a binary PPM. Compare its top-left
// 64x64 region to the same BGRA bytes embedded in the kernel ELF.
import { readFileSync } from "node:fs";
import { strict as assert } from "node:assert";

const screen = readFileSync(process.argv[2]);
const logo = readFileSync(new URL("./logo.bgra", import.meta.url));
const header = /^P6\s+(\d+)\s+(\d+)\s+255\n/.exec(screen.toString("ascii", 0, 80));
assert(header, "expected QEMU P6 screenshot");
const width = Number(header[1]);
const height = Number(header[2]);
console.log("QEMU screenshot " + width + "x" + height);
assert(width >= 64 && height >= 64);
assert.equal(screen.length, header[0].length + width * height * 3);
assert.equal(logo.length, 64 * 64 * 4);
let different = 0;
for (let y = 0; y < 64; y++) {
    for (let x = 0; x < 64; x++) {
        const pixel = header[0].length + (y * width + x) * 3;
        const source = (y * 64 + x) * 4;
        for (let c = 0; c < 3; c++) {
            if (screen[pixel + c] !== logo[source + 2 - c]) different++;
        }
    }
}
assert.equal(different, 0, "AGILANG mark differs from embedded bitmap");
console.log("AGILANG framebuffer logo verified at " + width + "x" + height);
