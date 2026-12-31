//! Places compiled functions in memory and writes a complete executable.
//! There is no separate linker: AGILANG programs are one closed unit.

use crate::{Arch, Os, Target};
use cranelift_codegen::binemit::Reloc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Symbol {
    Function(usize),
    Text(usize),
    State,
    Import(usize),
    /// Allocator state of bare programs, a page before their heap.
    Heap,
}

pub struct Relocation {
    pub offset: u32,
    pub kind: Reloc,
    pub symbol: Symbol,
    pub addend: i64,
}

pub struct Function {
    pub code: Vec<u8>,
    pub relocations: Vec<Relocation>,
}

pub struct Image {
    pub functions: Vec<Function>,
    /// NUL-terminated constant strings.
    pub texts: Vec<Vec<u8>>,
    pub entry: usize,
    pub state_size: u64,
    /// A kernel's entry points, in the order kernel.rs lists them.
    pub exports: Vec<usize>,
    /// Whether a Windows program needs the socket library.
    pub sockets: bool,
}

const PAGE: u64 = 0x1000;

/// kernel32 functions, in the order of the constants in runtime.agi.
pub const IMPORTS: &[&str] = &[
    "ExitProcess",
    "GetStdHandle",
    "WriteFile",
    "ReadFile",
    "VirtualAlloc",
    "VirtualFree",
    "QueryPerformanceCounter",
    "QueryPerformanceFrequency",
    "Sleep",
    "GetCommandLineW",
    "CreateFileW",
    "CloseHandle",
    "SetFilePointerEx",
    "MoveFileExW",
    "SetConsoleOutputCP",
    "GetEnvironmentVariableW",
    "CreateThread",
    "WaitForSingleObject",
    "ExitThread",
    "TlsAlloc",
    "TlsGetValue",
    "TlsSetValue",
    "GetLastError",
    "CreateWaitableTimerExW",
    "SetWaitableTimer",
    "DeleteFileW",
    "GetSystemTimePreciseAsFileTime",
];

/// ws2_32 functions, numbered from 64 in runtime.agi.
const SOCKET_IMPORTS: &[&str] = &[
    "WSAStartup",
    "socket",
    "bind",
    "listen",
    "getsockname",
    "accept",
    "connect",
    "setsockopt",
    "send",
    "recv",
    "shutdown",
    "closesocket",
    "WSAGetLastError",
    "getaddrinfo",
    "freeaddrinfo",
];

/// advapi32: the system's source of random bytes, number 80.
const RANDOM_IMPORTS: &[&str] = &["SystemFunction036"];

fn round_up(value: u64, to: u64) -> u64 {
    value.div_ceil(to) * to
}

fn append_aligned(out: &mut Vec<u8>, bytes: &[u8], align: usize, fill: u8) -> u64 {
    while !out.len().is_multiple_of(align) {
        out.push(fill);
    }
    let at = out.len() as u64;
    out.extend_from_slice(bytes);
    at
}

pub(crate) struct Sections {
    pub text: Vec<u8>,
    pub functions: Vec<u64>,
    pub rodata: Vec<u8>,
    pub texts: Vec<u64>,
}

pub(crate) struct Addresses {
    pub text: u64,
    pub rodata: u64,
    pub state: u64,
    pub imports: u64,
    pub heap: u64,
}

impl Image {
    pub(crate) fn sections(&self) -> Sections {
        let mut text = Vec::new();
        let functions = self
            .functions
            .iter()
            .map(|f| append_aligned(&mut text, &f.code, 16, 0xCC))
            .collect();
        let mut rodata = Vec::new();
        let texts = self
            .texts
            .iter()
            .map(|t| append_aligned(&mut rodata, t, 8, 0))
            .collect();
        // Loaders reject empty sections.
        if rodata.is_empty() {
            rodata.push(0);
        }
        Sections {
            text,
            functions,
            rodata,
            texts,
        }
    }

    pub(crate) fn relocate(&self, sections: &mut Sections, at: &Addresses) -> Result<(), String> {
        for (index, function) in self.functions.iter().enumerate() {
            for reloc in &function.relocations {
                let target = match reloc.symbol {
                    Symbol::Function(id) => at.text + sections.functions[id],
                    Symbol::Text(id) => at.rodata + sections.texts[id],
                    Symbol::State => at.state,
                    Symbol::Heap => at.heap,
                    Symbol::Import(id) => at.imports + 8 * id as u64,
                } as i64
                    + reloc.addend;
                let offset = sections.functions[index] + u64::from(reloc.offset);
                let place = (at.text + offset) as i64;
                let bytes = &mut sections.text[offset as usize..offset as usize + 4];
                let word = u32::from_le_bytes(bytes.try_into().unwrap());
                let patched = match reloc.kind {
                    Reloc::X86PCRel4 | Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 => {
                        i32::try_from(target - place).map_err(|_| "program is too large")? as u32
                    }
                    Reloc::Arm64Call => {
                        let distance = (target - place) >> 2;
                        if !(-(1 << 25)..1 << 25).contains(&distance) {
                            return Err("program is too large".into());
                        }
                        word | (distance as u32 & 0x03FF_FFFF)
                    }
                    Reloc::Aarch64AdrPrelPgHi21 => {
                        let pages = (target >> 12) - (place >> 12);
                        word | ((pages as u32 & 3) << 29) | (((pages >> 2) as u32 & 0x7FFFF) << 5)
                    }
                    Reloc::Aarch64AddAbsLo12Nc => word | ((target as u32 & 0xFFF) << 10),
                    other => return Err(format!("unexpected relocation {other:?}")),
                };
                bytes.copy_from_slice(&patched.to_le_bytes());
            }
        }
        Ok(())
    }

    pub fn write(&self, target: Target, programs: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
        match target.os {
            Os::Linux => self.write_elf(target.arch),
            Os::Windows => self.write_pe(),
            Os::Kernel => self.write_kernel(programs),
            Os::Agi => self.write_program(),
        }
    }

    /// A static position-independent ELF. Every reference is relative, so the
    /// kernel can load it at a random address without a dynamic linker.
    fn write_elf(&self, arch: Arch) -> Result<Vec<u8>, String> {
        // ARM64 kernels may use 64 KiB pages.
        let page = if arch == Arch::Aarch64 { 0x10000 } else { PAGE };
        let mut sections = self.sections();
        let text = page;
        let rodata = round_up(text + sections.text.len() as u64, page);
        let rodata_size = sections.rodata.len() as u64;
        let state = round_up(rodata + rodata_size, page);
        self.relocate(
            &mut sections,
            &Addresses {
                text,
                rodata,
                state,
                imports: 0,
                heap: 0,
            },
        )?;
        let headers: [[u64; 7]; 4] = [
            // type, flags, file offset, address, file size, memory size, align
            [
                1,
                5,
                text,
                text,
                sections.text.len() as u64,
                sections.text.len() as u64,
                page,
            ],
            [1, 4, rodata, rodata, rodata_size, rodata_size, page],
            [1, 6, 0, state, 0, self.state_size, page],
            [0x6474_E551, 6, 0, 0, 0, 0, 16], // non-executable stack
        ];
        let mut out = vec![0x7F, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let machine: u16 = match arch {
            Arch::X86_64 => 62,
            Arch::Aarch64 => 183,
        };
        out.extend(3u16.to_le_bytes());
        out.extend(machine.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend((text + sections.functions[self.entry]).to_le_bytes());
        out.extend(64u64.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        for field in [64u16, 56, headers.len() as u16, 64, 0, 0] {
            out.extend(field.to_le_bytes());
        }
        for [kind, flags, offset, address, file, memory, align] in headers {
            out.extend((kind as u32).to_le_bytes());
            out.extend((flags as u32).to_le_bytes());
            for field in [offset, address, address, file, memory, align] {
                out.extend(field.to_le_bytes());
            }
        }
        out.resize(text as usize, 0);
        out.extend(&sections.text);
        out.resize(rodata as usize, 0);
        out.extend(&sections.rodata);
        Ok(out)
    }

    /// A Windows console program that imports only kernel32.
    fn write_pe(&self) -> Result<Vec<u8>, String> {
        const BASE: u64 = 0x1_4000_0000;
        const FILE_ALIGN: u64 = 0x200;
        let mut sections = self.sections();
        let text = PAGE;
        let rodata = round_up(text + sections.text.len() as u64, PAGE);

        // One directory entry per DLL and an empty one, the table of function
        // names, the names themselves, then an empty relocation block. That
        // marks the image as movable, which address randomization needs; all
        // references are relative already.
        let mut libraries = vec![("KERNEL32.dll", IMPORTS)];
        if self.sockets {
            libraries.push(("WS2_32.dll", SOCKET_IMPORTS));
            libraries.push(("ADVAPI32.dll", RANDOM_IMPORTS));
        }
        let base = append_aligned(&mut sections.rodata, &[], 16, 0);
        let directory = 20 * (libraries.len() as u64 + 1);
        let lookup = round_up(base + directory, 8);
        let count: usize = libraries.iter().map(|(_, names)| names.len() + 1).sum();
        let table = count as u64 * 8;
        let names = lookup + table;
        let mut name_bytes = Vec::new();
        let mut entries: Vec<u64> = Vec::new();
        let mut heads = Vec::new();
        for (library, functions) in &libraries {
            let first = entries.len() as u64 * 8;
            for name in *functions {
                let at = append_aligned(&mut name_bytes, &[0, 0], 2, 0);
                name_bytes.extend(name.as_bytes());
                name_bytes.push(0);
                entries.push(rodata + names + at);
            }
            entries.push(0);
            let at = append_aligned(&mut name_bytes, library.as_bytes(), 2, 0);
            name_bytes.push(0);
            heads.push((first, rodata + names + at));
        }
        let fixups = round_up(names + name_bytes.len() as u64, 4);
        let data = round_up(rodata + fixups + 12, PAGE);
        let state = round_up(data + table, 64);
        for (first, library) in heads {
            for field in [rodata + lookup + first, 0, 0, library, data + first] {
                sections.rodata.extend((field as u32).to_le_bytes());
            }
        }
        sections.rodata.resize(lookup as usize, 0);
        let thunks: Vec<u8> = entries.iter().flat_map(|e| e.to_le_bytes()).collect();
        sections.rodata.extend(&thunks);
        sections.rodata.extend(&name_bytes);
        sections.rodata.resize(fixups as usize, 0);
        sections.rodata.extend((text as u32).to_le_bytes());
        sections.rodata.extend(12u32.to_le_bytes());
        sections.rodata.extend(0u32.to_le_bytes());
        self.relocate(
            &mut sections,
            &Addresses {
                text,
                rodata,
                state,
                imports: data,
                heap: 0,
            },
        )?;

        let data_memory = state + self.state_size - data;
        let headers_size = FILE_ALIGN * 2;
        // Name, address, file contents, size in memory, flags.
        type Section<'a> = (&'a [u8; 8], u64, &'a [u8], u64, u32);
        let parts: [Section; 3] = [
            (
                b".text\0\0\0",
                text,
                &sections.text,
                sections.text.len() as u64,
                0x6000_0020,
            ),
            (
                b".rdata\0\0",
                rodata,
                &sections.rodata,
                sections.rodata.len() as u64,
                0x4000_0040,
            ),
            (b".data\0\0\0", data, &thunks, data_memory, 0xC000_0040),
        ];
        let mut out = vec![0u8; 0x40];
        out[..2].copy_from_slice(b"MZ");
        out[0x3C] = 0x40;
        out.extend(b"PE\0\0");
        out.extend(0x8664u16.to_le_bytes());
        out.extend((parts.len() as u16).to_le_bytes());
        out.extend([0u8; 12]);
        out.extend(240u16.to_le_bytes());
        out.extend(0x0022u16.to_le_bytes()); // executable, large addresses
                                             // Optional header.
        out.extend(0x20Bu16.to_le_bytes());
        out.extend([0u8; 2]);
        let raw = |size: usize| round_up(size as u64, FILE_ALIGN) as u32;
        out.extend(raw(sections.text.len()).to_le_bytes());
        out.extend((raw(sections.rodata.len()) + raw(thunks.len())).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(((text + sections.functions[self.entry]) as u32).to_le_bytes());
        out.extend((text as u32).to_le_bytes());
        out.extend(BASE.to_le_bytes());
        out.extend((PAGE as u32).to_le_bytes());
        out.extend((FILE_ALIGN as u32).to_le_bytes());
        for version in [6u16, 0, 0, 0, 6, 0] {
            out.extend(version.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        out.extend((round_up(data + data_memory, PAGE) as u32).to_le_bytes());
        out.extend((headers_size as u32).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(3u16.to_le_bytes()); // console
        out.extend(0x8160u16.to_le_bytes()); // high-entropy ASLR, NX
        for size in [0x80_0000u64, 0x1000, 0x10_0000, 0x1000] {
            out.extend(size.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        out.extend(16u32.to_le_bytes());
        let mut directories = [(0u64, 0u64); 16];
        directories[1] = (rodata + base, directory);
        directories[5] = (rodata + fixups, 12);
        directories[12] = (data, table);
        for (address, size) in directories {
            out.extend((address as u32).to_le_bytes());
            out.extend((size as u32).to_le_bytes());
        }
        let mut offset = headers_size as u32;
        for (name, address, bytes, memory, flags) in &parts {
            out.extend(*name);
            out.extend((*memory as u32).to_le_bytes());
            out.extend((*address as u32).to_le_bytes());
            out.extend(raw(bytes.len()).to_le_bytes());
            out.extend(offset.to_le_bytes());
            out.extend([0u8; 12]);
            out.extend(flags.to_le_bytes());
            offset += raw(bytes.len());
        }
        out.resize(headers_size as usize, 0);
        for (_, _, bytes, _, _) in &parts {
            out.extend(*bytes);
            out.resize(round_up(out.len() as u64, FILE_ALIGN) as usize, 0);
        }
        Ok(out)
    }
}
