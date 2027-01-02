//! Turns a program into a bootable kernel image, and other programs into the
//! format that kernel loads.
//!
//! A kernel is loaded at 1 MiB by any Multiboot loader (GRUB on BIOS or UEFI,
//! or `qemu -kernel`). The compiler supplies the machine glue that AGILANG
//! cannot express: entering 64-bit mode, and saving and restoring the CPU
//! around interrupts. Everything else is the program's job. It must define
//!
//! - `kernel_main() -> void`, called once with interrupts off;
//! - `kernel_interrupt(frame: i64) -> i64`, called for every interrupt with the
//!   saved CPU state, returning the state to resume;
//! - `kernel_task_exit(code: i64) -> void`, called when a task's function ends;
//! - `kernel_print(text: i64) -> void`, `kernel_abort(code: i64) -> void`,
//!   `kernel_sleep(ms: i64) -> void` and `kernel_uptime_ms() -> i64`, which
//!   back `print`, fatal errors, `sleep_ms` and `monotonic_ns`.

use crate::link::{Addresses, Image};
use iced_x86::code_asm::*;
use iced_x86::{BlockEncoderOptions, IcedError};

const LOAD: u64 = 0x10_0000;
/// 384 KiB of zeroed memory at a fixed address, for the kernel's own tables.
/// The first words hold the addresses listed in `start`.
const STATE: u64 = 0x20_0000;
const STATE_SIZE: u64 = 0x6_0000;
const PAGE: u64 = 0x1000;
const BOOT_STACK: u64 = 0x8000;
const FAULT_STACK: u64 = 0x2000;
pub const KERNEL_HEAP: u64 = 0x8_0000;
pub const PROGRAM_HEAP: u64 = 0x4_0000;
/// Address of kernel programs, and the size of their header.
const PROGRAM: u64 = 0x80_0000_0000;
const HEADER: u64 = 48;

/// A task's private runtime memory is one page, found through FS. This word
/// of it holds its own address.
const SELF: u64 = 0xFF8;

const KERNEL_CODE: u16 = 8;
const KERNEL_DATA: u16 = 16;
const TASK_STATE: u16 = 40;
const SYSTEM_CALL: usize = 128;
const YIELD: usize = 129;
const VECTORS: usize = 130;

/// Addresses the machine glue refers to.
#[derive(Default)]
struct Places {
    text_end: u64,
    rodata_end: u64,
    image_end: u64,
    page_tables: u64,
    gdt_pointer: u64,
    idt_pointer: u64,
    tss: u64,
    guard: u64,
    stack_top: u64,
    boot_state: u64,
    interrupt_state: u64,
    programs: u64,
    main: u64,
    interrupt: u64,
    task_exit: u64,
}

struct Glue {
    code: Vec<u8>,
    entry: u64,
    trampoline: u64,
    vectors: Vec<u64>,
}

fn page_up(value: u64) -> u64 {
    value.div_ceil(PAGE) * PAGE
}

/// Loader header: aligned modules, memory map, and a 1024x768x32 screen.
fn multiboot_header() -> Vec<u8> {
    let (magic, flags) = (0x1BAD_B002u32, 7u32);
    let checksum = 0u32.wrapping_sub(magic + flags);
    [magic, flags, checksum, 0, 0, 0, 0, 0, 0, 1024, 768, 32]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect()
}

/// 32-bit entry: check the CPU, then switch to 64-bit mode.
fn enter_long_mode(at: u64, long_mode: u64, p: &Places) -> Result<Vec<u8>, IcedError> {
    let mut a = CodeAssembler::new(32)?;
    let mut unsupported = a.create_label();
    a.cli()?;
    a.cld()?;
    a.mov(esp, p.stack_top as u32)?;
    a.mov(edi, eax)?;
    a.mov(esi, ebx)?;
    // Long mode and no-execute pages are required.
    a.mov(eax, 0x8000_0000u32)?;
    a.cpuid()?;
    a.cmp(eax, 0x8000_0001u32 as i32)?;
    a.jb(unsupported)?;
    a.mov(eax, 0x8000_0001u32)?;
    a.cpuid()?;
    a.and(edx, 0x2010_0000)?;
    a.cmp(edx, 0x2010_0000)?;
    a.jne(unsupported)?;
    a.mov(eax, cr4)?;
    a.or(eax, 0x620)?; // PAE, SSE and its exceptions
    a.mov(cr4, eax)?;
    a.mov(eax, p.page_tables as u32)?;
    a.mov(cr3, eax)?;
    a.mov(ecx, 0xC000_0080u32)?; // EFER: long mode, no-execute
    a.rdmsr()?;
    a.or(eax, 0x900)?;
    a.wrmsr()?;
    a.lgdt(ptr(p.gdt_pointer as u32))?;
    a.mov(eax, cr0)?;
    a.and(eax, !4)?;
    a.or(eax, 0x8001_0023u32 as i32)?; // paging, write protection, FPU
    a.mov(cr0, eax)?;
    // Far jump that loads the 64-bit code segment.
    a.db(&[0xEA])?;
    a.dd(&[long_mode as u32])?;
    a.dw(&[KERNEL_CODE])?;
    a.set_label(&mut unsupported)?;
    // "NO CPU" in white on red, if there is a text screen.
    a.mov(dword_ptr(0xB_8000u32), 0x4F4F_4F4E)?;
    a.mov(dword_ptr(0xB_8004u32), 0x4F43_4F20)?;
    a.mov(dword_ptr(0xB_8008u32), 0x4F55_4F50)?;
    let mut stop = a.create_label();
    a.set_label(&mut stop)?;
    a.hlt()?;
    a.jmp(stop)?;
    a.assemble(at)
}

fn set_fs(a: &mut CodeAssembler) -> Result<(), IcedError> {
    // Base in rax. Clobbers rcx and rdx.
    a.mov(rdx, rax)?;
    a.shr(rdx, 32)?;
    a.mov(ecx, 0xC000_0100u32)?;
    a.wrmsr()
}

/// Address of the 64-bit part, that code, and its interrupt and task entries.
fn long_mode(at: u64, p: &Places, trampoline_at: u64) -> Result<Glue, IcedError> {
    let mut a = CodeAssembler::new(64)?;
    a.mov(ax, i32::from(KERNEL_DATA))?;
    a.mov(ds, ax)?;
    a.mov(es, ax)?;
    a.mov(ss, ax)?;
    a.xor(eax, eax)?;
    a.mov(fs, ax)?;
    a.mov(gs, ax)?;
    a.mov(esp, p.stack_top as u32)?;
    a.mov(r12d, edi)?;
    a.mov(r13d, esi)?;
    a.fninit()?;
    a.push(0x1F80)?;
    a.ldmxcsr(dword_ptr(rsp))?;
    a.add(rsp, 8)?;

    // Stop the kernel from running or touching program memory, if possible.
    let mut old_cpu = a.create_label();
    a.xor(eax, eax)?;
    a.cpuid()?;
    a.cmp(eax, 7)?;
    a.jb(old_cpu)?;
    a.mov(eax, 7)?;
    a.xor(ecx, ecx)?;
    a.cpuid()?;
    a.mov(rax, cr4)?;
    for (feature, control) in [(7u32, 20u32), (20, 21)] {
        let mut without = a.create_label();
        a.bt(ebx, feature)?;
        a.jae(without)?;
        a.bts(rax, control)?;
        a.set_label(&mut without)?;
        a.nop()?;
    }
    a.mov(cr4, rax)?;
    a.set_label(&mut old_cpu)?;
    a.mov(ax, i32::from(TASK_STATE))?;
    a.ltr(ax)?;
    a.lidt(ptr(p.idt_pointer))?;

    for state in [p.boot_state, p.interrupt_state] {
        a.mov(eax, state as u32)?;
        a.mov(qword_ptr(rax + SELF as i32), rax)?;
    }
    a.mov(eax, p.boot_state as u32)?;
    set_fs(&mut a)?;

    a.mov(ebx, STATE as u32)?;
    a.mov(qword_ptr(rbx), r12)?; // loader's magic number
    a.mov(qword_ptr(rbx + 8), r13)?; // loader's information
    for (offset, value) in [
        (16, p.text_end),
        (24, p.rodata_end),
        (32, p.guard),
        (40, p.tss),
        (72, p.programs),
        (88, p.image_end),
        (96, trampoline_at),
    ] {
        a.mov(eax, value as u32)?;
        a.mov(qword_ptr(rbx + offset), rax)?;
    }
    a.call(p.main)?;
    let mut stop = a.create_label();
    a.set_label(&mut stop)?;
    a.cli()?;
    a.hlt()?;
    a.jmp(stop)?;

    // First code of a task: rax is its function, rdi the argument.
    let trampoline = a.instructions().len();
    a.call(rax)?;
    a.mov(rdi, rax)?;
    a.call(p.task_exit)?;
    a.ud2()?;

    // One entry per vector. The CPU pushes an error code for some.
    let mut common = a.create_label();
    let mut entries = vec![];
    for vector in (0..48).chain([SYSTEM_CALL, YIELD]) {
        entries.push((vector, a.instructions().len()));
        if !matches!(vector, 8 | 10..=14 | 17 | 21 | 29 | 30) {
            a.push(0)?;
        }
        a.push(vector as i32)?;
        a.jmp(common)?;
    }

    let saved = [
        rax, rbx, rcx, rdx, rbp, rsi, rdi, r8, r9, r10, r11, r12, r13, r14, r15,
    ];
    a.set_label(&mut common)?;
    for register in saved {
        a.push(register)?;
    }
    a.cld()?;
    // Programs control the AC flag, which would disable SMAP.
    a.pushfq()?;
    a.and(dword_ptr(rsp), !0x4_0000)?;
    a.popfq()?;
    // The frame: 512 bytes of FPU and SSE state, the address of the saved
    // registers, and the FS base.
    a.mov(rbx, rsp)?;
    a.sub(rsp, 544)?;
    a.and(rsp, -16)?;
    a.fxsave(ptr(rsp))?;
    a.mov(qword_ptr(rsp + 512), rbx)?;
    a.mov(ecx, 0xC000_0100u32)?;
    a.rdmsr()?;
    a.mov(dword_ptr(rsp + 520), eax)?;
    a.mov(dword_ptr(rsp + 524), edx)?;
    a.push(0x1F80)?;
    a.ldmxcsr(dword_ptr(rsp))?;
    a.add(rsp, 8)?;
    a.fninit()?;
    // Interrupt code has runtime memory of its own, and never trusts the
    // program's FS.
    a.mov(eax, p.interrupt_state as u32)?;
    set_fs(&mut a)?;
    a.mov(rdi, rsp)?;
    a.call(p.interrupt)?;
    a.mov(rsp, rax)?;
    a.mov(rax, qword_ptr(rsp + 520))?;
    set_fs(&mut a)?;
    a.fxrstor(ptr(rsp))?;
    a.mov(rsp, qword_ptr(rsp + 512))?;
    for register in saved.into_iter().rev() {
        a.pop(register)?;
    }
    a.add(rsp, 16)?;
    a.iretq()?;

    let result = a.assemble_options(at, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS)?;
    let offsets = &result.inner.new_instruction_offsets;
    let mut vectors = vec![0; VECTORS];
    for (vector, instruction) in entries {
        vectors[vector] = at + u64::from(offsets[instruction]);
    }
    let trampoline = at + u64::from(offsets[trampoline]);
    Ok(Glue {
        code: result.inner.code_buffer,
        entry: at,
        trampoline,
        vectors,
    })
}

/// The header, both code parts and their entries. Their size depends on the
/// addresses, and the addresses on their size, so repeat until both settle.
fn glue(p: &Places) -> Result<Glue, String> {
    let header = multiboot_header();
    let entry = LOAD + header.len() as u64;
    let mut second = entry + 256;
    let mut trampoline = second;
    for _ in 0..8 {
        let first = enter_long_mode(entry, second, p).map_err(|e| e.to_string())?;
        let next = entry + first.len() as u64;
        let part = long_mode(next, p, trampoline).map_err(|e| e.to_string())?;
        if next == second && part.trampoline == trampoline {
            let mut code = header;
            code.extend(first);
            code.extend(part.code);
            return Ok(Glue {
                code,
                entry,
                ..part
            });
        }
        (second, trampoline) = (part.entry, part.trampoline);
    }
    Err("the kernel entry code does not settle".into())
}

/// Page tables, segment and interrupt tables, ready to use when loaded.
fn tables(at: u64, p: &mut Places, vectors: &[u64], fault_stack: u64) -> Vec<u8> {
    let mut data: Vec<u8> = vec![];
    let words = |data: &mut Vec<u8>, words: &[u64]| {
        words.iter().for_each(|w| data.extend(w.to_le_bytes()));
    };
    // Identity map of 4 GiB in 2 MiB pages, until the kernel makes its own.
    p.page_tables = at;
    words(&mut data, &[(at + PAGE) | 3]);
    data.resize(PAGE as usize, 0);
    for i in 0..4 {
        words(&mut data, &[(at + (2 + i) * PAGE) | 3]);
    }
    data.resize(2 * PAGE as usize, 0);
    for i in 0..2048 {
        words(&mut data, &[(i * 0x20_0000) | 0x83]);
    }
    // Interrupt gates. Only system calls may be made by programs.
    let idt = at + data.len() as u64;
    for (vector, &entry) in vectors.iter().enumerate() {
        if entry == 0 {
            words(&mut data, &[0, 0]);
            continue;
        }
        let stack = u64::from(vector == 8); // double fault: its own stack
        let kind = if vector == SYSTEM_CALL { 0xEE } else { 0x8E };
        words(
            &mut data,
            &[
                (entry & 0xFFFF)
                    | (u64::from(KERNEL_CODE) << 16)
                    | (stack << 32)
                    | (kind << 40)
                    | ((entry >> 16 & 0xFFFF) << 48),
                entry >> 32,
            ],
        );
    }
    // Task state: stacks for interrupts, and no port access for programs.
    p.tss = at + data.len() as u64;
    let mut tss = [0u8; 104];
    tss[36..44].copy_from_slice(&fault_stack.to_le_bytes());
    tss[102..104].copy_from_slice(&104u16.to_le_bytes());
    data.extend(tss);
    let gdt = at + data.len() as u64;
    let base = p.tss;
    let segments = [
        0,
        0x00AF_9A00_0000_FFFF, // kernel code
        0x00CF_9200_0000_FFFF, // kernel data
        0x00CF_F200_0000_FFFF, // program data
        0x00AF_FA00_0000_FFFF, // program code
        103 | ((base & 0xFF_FFFF) << 16) | (0x89 << 40) | ((base >> 24 & 0xFF) << 56),
        base >> 32,
    ];
    words(&mut data, &segments);
    p.gdt_pointer = at + data.len() as u64;
    data.extend((segments.len() as u16 * 8 - 1).to_le_bytes());
    data.extend(gdt.to_le_bytes());
    p.idt_pointer = at + data.len() as u64;
    data.extend((vectors.len() as u16 * 16 - 1).to_le_bytes());
    data.extend(idt.to_le_bytes());
    data
}

impl Image {
    /// A Multiboot kernel in a 32-bit ELF container, which every loader reads.
    pub(crate) fn write_kernel(&self, programs: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
        let mut sections = self.sections();
        // Built-in programs: name (16 bytes), start and end, then the files.
        sections
            .rodata
            .resize(sections.rodata.len().next_multiple_of(16), 0);
        let table = sections.rodata.len();
        let mut place = table + (programs.len() + 1) * 32;
        for (name, bytes) in programs {
            let mut entry = [0u8; 32];
            entry[..name.len()].copy_from_slice(name.as_bytes());
            // Offsets for now; the section's address is added below.
            entry[16..24].copy_from_slice(&(place as u64).to_le_bytes());
            entry[24..32].copy_from_slice(&((place + bytes.len()) as u64).to_le_bytes());
            sections.rodata.extend(entry);
            place = (place + bytes.len()).next_multiple_of(16);
        }
        sections.rodata.extend([0u8; 32]);
        for (_, bytes) in programs {
            sections
                .rodata
                .resize(sections.rodata.len().next_multiple_of(16), 0);
            sections.rodata.extend(bytes);
        }

        let mut p = Places {
            image_end: STATE + STATE_SIZE,
            // Any address in range works for the first size estimate.
            stack_top: STATE,
            page_tables: LOAD,
            gdt_pointer: LOAD,
            idt_pointer: LOAD,
            ..Places::default()
        };
        let mut previous = vec![];
        for _ in 0..8 {
            let glue = glue(&p)?;
            let text = (LOAD + glue.code.len() as u64).next_multiple_of(16);
            p.text_end = page_up(text + sections.text.len() as u64);
            let rodata = p.text_end;
            p.programs = rodata + table as u64;
            p.rodata_end = page_up(rodata + sections.rodata.len() as u64);
            let data_at = p.rodata_end;
            let data = tables(data_at, &mut p, &glue.vectors, 0);
            p.guard = page_up(data_at + data.len() as u64);
            p.stack_top = p.guard + PAGE + BOOT_STACK;
            let fault_stack = p.stack_top + FAULT_STACK;
            let data = tables(data_at, &mut p, &glue.vectors, fault_stack);
            p.boot_state = fault_stack;
            p.interrupt_state = fault_stack + PAGE;
            let heap = fault_stack + 2 * PAGE;
            let end = heap + PAGE + KERNEL_HEAP;
            if end > STATE {
                return Err("the kernel and its programs do not fit below 2 MiB".into());
            }
            let exported = |i: usize| text + sections.functions[self.exports[i]];
            (p.main, p.interrupt, p.task_exit) = (exported(0), exported(1), exported(2));
            if previous != glue.code {
                previous = glue.code;
                continue;
            }

            self.relocate(
                &mut sections,
                &Addresses {
                    text,
                    rodata,
                    state: 0,
                    imports: 0,
                    heap,
                },
            )?;
            for i in 0..programs.len() {
                for offset in [16, 24] {
                    let word = &mut sections.rodata[table + i * 32 + offset..][..8];
                    let value = u64::from_le_bytes(word.try_into().unwrap()) + rodata;
                    word.copy_from_slice(&value.to_le_bytes());
                }
            }
            let mut code = glue.code;
            code.resize((text - LOAD) as usize, 0xCC);
            code.extend(&sections.text);
            return Ok(elf32(
                glue.entry,
                &[
                    (LOAD, &code, code.len() as u64, 5),
                    (rodata, &sections.rodata, sections.rodata.len() as u64, 4),
                    (data_at, &data, end - data_at, 6),
                    (STATE, &[], STATE_SIZE, 6),
                ],
            ));
        }
        Err("the kernel layout does not settle".into())
    }

    /// A program for the kernel: header, code, constants, then zeroed memory.
    pub(crate) fn write_program(&self) -> Result<Vec<u8>, String> {
        let mut sections = self.sections();
        let text_end = page_up(HEADER + sections.text.len() as u64);
        let rodata_end = page_up(text_end + sections.rodata.len() as u64);
        let heap = rodata_end + self.state_size;
        let end = heap + PAGE + PROGRAM_HEAP;
        self.relocate(
            &mut sections,
            &Addresses {
                text: PROGRAM + HEADER,
                rodata: PROGRAM + text_end,
                state: PROGRAM + rodata_end,
                imports: 0,
                heap: PROGRAM + heap,
            },
        )?;
        let mut out = b"AGIAPP1\0".to_vec();
        for offset in [
            HEADER + sections.functions[self.entry],
            rodata_end,
            text_end,
            rodata_end,
            end,
        ] {
            out.extend((PROGRAM + offset).to_le_bytes());
        }
        out.extend(&sections.text);
        out.resize(text_end as usize, 0);
        out.extend(&sections.rodata);
        Ok(out)
    }
}

type Segment<'a> = (u64, &'a [u8], u64, u32);

fn elf32(entry: u64, segments: &[Segment]) -> Vec<u8> {
    // GRUB refuses files without a section table, so end with a minimal one:
    // the empty first section, and the section that holds section names.
    let names = b"\0.shstrtab\0";
    let names_at = segments.iter().fold(PAGE, |at, (_, bytes, _, _)| {
        at + page_up(bytes.len() as u64)
    });
    let sections_at = names_at + 16;
    let mut out = vec![0x7F, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    out.extend(2u16.to_le_bytes());
    out.extend(3u16.to_le_bytes());
    for word in [1, entry as u32, 52, sections_at as u32, 0] {
        out.extend(word.to_le_bytes());
    }
    for half in [52u16, 32, segments.len() as u16, 40, 2, 1] {
        out.extend(half.to_le_bytes());
    }
    let mut offset = PAGE;
    for (address, bytes, memory, flags) in segments {
        for word in [
            1,
            offset as u32,
            *address as u32,
            *address as u32,
            bytes.len() as u32,
            *memory as u32,
            *flags,
            PAGE as u32,
        ] {
            out.extend(word.to_le_bytes());
        }
        offset += page_up(bytes.len() as u64);
    }
    for (_, bytes, _, _) in segments {
        out.resize(page_up(out.len() as u64) as usize, 0);
        out.extend(*bytes);
    }
    out.resize(names_at as usize, 0);
    out.extend(names);
    out.resize(sections_at as usize + 40, 0);
    // name, type (strings), flags, address, offset, size, links, alignment
    for word in [1, 3, 0, 0, names_at as u32, names.len() as u32, 0, 0, 1, 0] {
        out.extend(word.to_le_bytes());
    }
    out
}

/// Machine code of runtime functions that AGILANG cannot express, in the C
/// calling convention. Kernels and their programs may use all of them; the CPU
/// stops programs that try the privileged ones.
pub fn hardware_stub(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "hw_in8" => &[0x89, 0xFA, 0x31, 0xC0, 0xEC, 0xC3],
        "hw_in16" => &[0x89, 0xFA, 0x31, 0xC0, 0x66, 0xED, 0xC3],
        "hw_in32" => &[0x89, 0xFA, 0xED, 0xC3],
        "hw_out8" => &[0x89, 0xFA, 0x89, 0xF0, 0xEE, 0xC3],
        "hw_out16" => &[0x89, 0xFA, 0x89, 0xF0, 0x66, 0xEF, 0xC3],
        "hw_out32" => &[0x89, 0xFA, 0x89, 0xF0, 0xEF, 0xC3],
        // pushfq; pop rax; cli
        "hw_irq_save" => &[0x9C, 0x58, 0xFA, 0xC3],
        // test edi, 512; jz +1; sti
        "hw_irq_restore" => &[0xF7, 0xC7, 0, 2, 0, 0, 0x74, 1, 0xFB, 0xC3],
        // sti; hlt, which cannot miss an interrupt in between
        "hw_wait" => &[0xFB, 0xF4, 0xC3],
        // cli; hlt; repeat
        "hw_stop" => &[0xFA, 0xF4, 0xEB, 0xFC],
        // int 129
        "hw_yield" => &[0xCD, 0x81, 0xC3],
        "hw_read_cr2" => &[0x0F, 0x20, 0xD0, 0xC3],
        "hw_write_cr3" => &[0x0F, 0x22, 0xDF, 0xC3],
        "hw_invlpg" => &[0x0F, 0x01, 0x3F, 0xC3],
        // mov rax, fs:[SELF]
        "rt_task_state" => &[0x64, 0x48, 0x8B, 0x04, 0x25, 0xF8, 0x0F, 0, 0, 0xC3],
        _ => return None,
    })
}
