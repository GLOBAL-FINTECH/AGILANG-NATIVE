//! A macOS executable for Apple silicon: a Mach-O that dyld loads, with the
//! functions of libSystem that the runtime calls bound in a table, and the
//! ad-hoc code signature without which macOS stops it at once.
//!
//! macOS has no stable system calls, so programs call libSystem, as Windows
//! programs call kernel32. runtime.agi turns the Linux calls it makes into
//! these functions (`mac_syscall`).

use crate::link::{Addresses, Image};
use sha2::{Digest, Sha256};

/// libSystem functions, in the order of their numbers in runtime.agi.
pub const MAC_IMPORTS: &[&str] = &[
    "_read",
    "_write",
    "_close",
    "_lseek",
    "_mmap",
    "_munmap",
    "_mprotect",
    "__exit",
    "_clock_gettime",
    "_openat",
    "_unlinkat",
    "_renameatx_np",
    "_arc4random_buf",
    "_nanosleep",
    "_sched_yield",
    "___error",
    "__NSGetExecutablePath",
    "_readlink",
    "_fsync",
];

/// Apple silicon maps memory in 16 KiB pages.
const PAGE: u64 = 0x4000;
const BASE: u64 = 0x1_0000_0000;
const SIGNATURE_PAGE: usize = 4096;

fn round_up(value: u64, to: u64) -> u64 {
    value.div_ceil(to) * to
}

fn uleb(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn name16(name: &str) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..name.len()].copy_from_slice(name.as_bytes());
    out
}

struct Commands {
    bytes: Vec<u8>,
    count: u32,
}

impl Commands {
    fn add(&mut self, kind: u32, body: &[u8]) {
        let size = round_up(8 + body.len() as u64, 8) as u32;
        self.bytes.extend(kind.to_le_bytes());
        self.bytes.extend(size.to_le_bytes());
        self.bytes.extend(body);
        self.bytes
            .resize(self.bytes.len() + (size as usize - 8 - body.len()), 0);
        self.count += 1;
    }
}

/// name, address, size, offset, alignment (power of two), flags
type Section<'a> = (&'a str, u64, u64, u64, u32, u32);

fn segment(
    name: &str,
    address: u64,
    memory: u64,
    offset: u64,
    file: u64,
    protection: u32,
    sections: &[Section],
) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(name16(name));
    for field in [address, memory, offset, file] {
        b.extend(field.to_le_bytes());
    }
    b.extend(protection.to_le_bytes()); // maximum
    b.extend(protection.to_le_bytes()); // initial
    b.extend((sections.len() as u32).to_le_bytes());
    b.extend(0u32.to_le_bytes());
    for &(section, at, size, file_at, align, flags) in sections {
        b.extend(name16(section));
        b.extend(name16(name));
        b.extend(at.to_le_bytes());
        b.extend(size.to_le_bytes());
        b.extend((file_at as u32).to_le_bytes());
        b.extend(align.to_le_bytes());
        b.extend([0u8; 8]); // relocations
        b.extend(flags.to_le_bytes());
        b.extend([0u8; 12]);
    }
    b
}

/// An ad-hoc signature: one CodeDirectory with the SHA-256 of every 4 KiB of
/// the file before it.
fn signature(file: &[u8], identifier: &str, text_size: u64) -> Vec<u8> {
    let pages = file.len().div_ceil(SIGNATURE_PAGE);
    let header = 88usize;
    let hash_offset = header + identifier.len() + 1;
    let directory_size = hash_offset + pages * 32;
    let mut d = Vec::with_capacity(directory_size);
    let be32 = |d: &mut Vec<u8>, v: u32| d.extend(v.to_be_bytes());
    be32(&mut d, 0xFADE_0C02); // CodeDirectory
    be32(&mut d, directory_size as u32);
    be32(&mut d, 0x0002_0400); // version with the executable segment
    be32(&mut d, 0x0002_0002); // ad hoc, signed by the linker
    be32(&mut d, hash_offset as u32);
    be32(&mut d, header as u32); // identifier
    be32(&mut d, 0); // special slots
    be32(&mut d, pages as u32);
    be32(&mut d, file.len() as u32); // code limit
    d.extend([32, 2, 0, 12]); // hash size, SHA-256, platform, 4 KiB pages
    be32(&mut d, 0); // spare
    be32(&mut d, 0); // scatter
    be32(&mut d, 0); // team
    be32(&mut d, 0); // spare
    d.extend(0u64.to_be_bytes()); // 64-bit code limit
    d.extend(0u64.to_be_bytes()); // executable segment: offset
    d.extend(text_size.to_be_bytes()); // and size
    d.extend(1u64.to_be_bytes()); // of the main program
    d.extend(identifier.as_bytes());
    d.push(0);
    for page in file.chunks(SIGNATURE_PAGE) {
        d.extend(Sha256::digest(page));
    }
    let mut blob = Vec::new();
    blob.extend(0xFADE_0CC0u32.to_be_bytes()); // embedded signature
    blob.extend((12 + 8 + d.len() as u32).to_be_bytes());
    blob.extend(1u32.to_be_bytes());
    blob.extend(0u32.to_be_bytes()); // the CodeDirectory slot
    blob.extend(20u32.to_be_bytes());
    blob.extend(d);
    blob
}

/// Size of the signature of a file of `size` bytes.
fn signature_size(size: u64, identifier: &str) -> u64 {
    let pages = size.div_ceil(SIGNATURE_PAGE as u64);
    20 + 88 + identifier.len() as u64 + 1 + pages * 32
}

impl Image {
    pub(crate) fn write_macho(&self) -> Result<Vec<u8>, String> {
        const IDENTIFIER: &str = "agilang.program";
        let mut sections = self.sections();
        // __TEXT holds the headers, then the code and constant text; __DATA
        // the table of libSystem functions and the program's state.
        let text = PAGE;
        let rodata = round_up(text + sections.text.len() as u64, 16);
        let text_end = round_up(rodata + sections.rodata.len() as u64, PAGE);
        let data = text_end;
        let table_size = 8 * MAC_IMPORTS.len() as u64;
        let state = round_up(data + table_size, 64);
        let data_memory = round_up(state + self.state_size - data, PAGE);
        let data_file = round_up(table_size, PAGE);
        // In the file __LINKEDIT follows the data; in memory it follows the
        // state, which takes memory but no room in the file.
        let linkedit = data + data_file;
        let linkedit_address = BASE + data + data_memory;
        self.relocate(
            &mut sections,
            &Addresses {
                text: BASE + text,
                rodata: BASE + rodata,
                state: BASE + state,
                imports: BASE + data,
                heap: 0,
            },
        )?;

        // dyld writes each function's address into its slot of the table.
        let mut binds = Vec::new();
        for (i, name) in MAC_IMPORTS.iter().enumerate() {
            binds.push(0x11); // library 1: libSystem
            binds.push(0x40); // symbol name follows
            binds.extend(name.as_bytes());
            binds.push(0);
            binds.push(0x51); // a pointer
            binds.push(0x72); // segment 2 (__DATA) at the offset that follows
            uleb(&mut binds, 8 * i as u64);
            binds.push(0x90); // bind
        }
        binds.push(0);
        while binds.len() % 8 != 0 {
            binds.push(0);
        }
        let strings: &[u8] = b" \0\0\0\0\0\0\0";
        let binds_at = linkedit;
        let strings_at = binds_at + binds.len() as u64;
        let signature_at = round_up(strings_at + strings.len() as u64, 16);
        let signed_size = signature_size(signature_at, IDENTIFIER);
        let linkedit_file = signature_at + signed_size - linkedit;

        let mut c = Commands {
            bytes: Vec::new(),
            count: 0,
        };
        c.add(0x19, &segment("__PAGEZERO", 0, BASE, 0, 0, 0, &[]));
        c.add(
            0x19,
            &segment(
                "__TEXT",
                BASE,
                text_end,
                0,
                text_end,
                5,
                &[
                    (
                        "__text",
                        BASE + text,
                        sections.text.len() as u64,
                        text,
                        4,
                        0x8000_0400, // instructions only
                    ),
                    (
                        "__const",
                        BASE + rodata,
                        sections.rodata.len() as u64,
                        rodata,
                        3,
                        0,
                    ),
                ],
            ),
        );
        c.add(
            0x19,
            &segment(
                "__DATA",
                BASE + data,
                data_memory,
                data,
                data_file,
                3,
                &[("__got", BASE + data, table_size, data, 3, 0)],
            ),
        );
        c.add(
            0x19,
            &segment(
                "__LINKEDIT",
                linkedit_address,
                round_up(linkedit_file, PAGE),
                linkedit,
                linkedit_file,
                1,
                &[],
            ),
        );
        // LC_DYLD_INFO_ONLY: no rebases (every reference is relative), the
        // binds, no weak or lazy binds, no exports.
        let mut info = Vec::new();
        for field in [
            0u32,
            0,
            binds_at as u32,
            binds.len() as u32,
            0,
            0,
            0,
            0,
            0,
            0,
        ] {
            info.extend(field.to_le_bytes());
        }
        c.add(0x8000_0022, &info);
        // LC_SYMTAB without symbols, and LC_DYSYMTAB, which dyld wants.
        let mut symtab = Vec::new();
        for field in [
            strings_at as u32,
            0,
            strings_at as u32,
            strings.len() as u32,
        ] {
            symtab.extend(field.to_le_bytes());
        }
        c.add(0x2, &symtab);
        c.add(0xB, &[0u8; 72]);
        let mut dyld = 12u32.to_le_bytes().to_vec();
        dyld.extend(b"/usr/lib/dyld\0");
        c.add(0xE, &dyld);
        let mut main = (text + sections.functions[self.entry])
            .to_le_bytes()
            .to_vec();
        main.extend(0u64.to_le_bytes()); // default stack
        c.add(0x8000_0028, &main);
        // LC_BUILD_VERSION: macOS 11.0, the first for Apple silicon.
        let mut build = Vec::new();
        for field in [1u32, 0x000B_0000, 0x000B_0000, 0] {
            build.extend(field.to_le_bytes());
        }
        c.add(0x32, &build);
        let mut library = Vec::new();
        for field in [24u32, 2, 0x0501_0000, 0x0001_0000] {
            library.extend(field.to_le_bytes());
        }
        library.extend(b"/usr/lib/libSystem.B.dylib\0");
        c.add(0xC, &library);
        let mut code_signature = (signature_at as u32).to_le_bytes().to_vec();
        code_signature.extend((signed_size as u32).to_le_bytes());
        c.add(0x1D, &code_signature);

        let mut out = Vec::new();
        out.extend(0xFEED_FACFu32.to_le_bytes());
        out.extend(0x0100_000Cu32.to_le_bytes()); // ARM64
        out.extend(0u32.to_le_bytes());
        out.extend(2u32.to_le_bytes()); // executable
        out.extend(c.count.to_le_bytes());
        out.extend((c.bytes.len() as u32).to_le_bytes());
        // No undefined symbols, loaded by dyld, two-level names, movable.
        out.extend((0x1u32 | 0x4 | 0x80 | 0x20_0000).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(&c.bytes);
        if out.len() as u64 > text {
            return Err("too many load commands for a macOS program".into());
        }
        out.resize(text as usize, 0);
        out.extend(&sections.text);
        out.resize(rodata as usize, 0);
        out.extend(&sections.rodata);
        // The table starts empty; dyld fills it.
        out.resize((data + data_file) as usize, 0);
        out.extend(&binds);
        out.extend(strings);
        out.resize(signature_at as usize, 0);
        let signed = signature(&out, IDENTIFIER, text_end);
        debug_assert_eq!(signed.len() as u64, signed_size);
        out.extend(signed);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_size_matches() {
        for size in [1u64, 4096, 4097, 100_000] {
            let file = vec![7u8; size as usize];
            assert_eq!(
                signature(&file, "x", 0).len() as u64,
                signature_size(size, "x")
            );
        }
    }

    #[test]
    fn uleb_encodes() {
        let mut out = vec![];
        uleb(&mut out, 624_485);
        assert_eq!(out, [0xE5, 0x8E, 0x26]);
    }
}
