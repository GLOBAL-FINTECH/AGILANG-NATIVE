//! AGILANG's own native backend. It turns typed HIR into machine code and
//! writes the finished executable, with no C compiler, assembler or linker.
//! The runtime that programs need is itself written in AGILANG (runtime.agi)
//! and only the parts a program uses are included.

mod kernel;
mod link;
mod lower;
mod macho;

use agilang_diagnostics::Diagnostic;
use agilang_ir::HirProgram;
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    /// The program is the operating system: a bootable Multiboot kernel.
    Kernel,
    /// A program for an AGILANG kernel.
    Agi,
    /// macOS on Apple silicon: a signed Mach-O that calls libSystem.
    MacOs,
}

impl Os {
    /// No operating system underneath, or only an AGILANG kernel.
    pub(crate) fn is_bare(self) -> bool {
        matches!(self, Self::Kernel | Self::Agi)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub arch: Arch,
    pub os: Os,
}

impl Target {
    pub const NAMES: &'static str =
        "x86_64-linux, aarch64-linux, x86_64-windows, aarch64-macos, x86_64-kernel, x86_64-agi";

    /// The computer this compiler runs on, if the backend supports it.
    pub fn host() -> Option<Self> {
        format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
            .parse()
            .ok()
    }

    pub fn executable_suffix(self) -> &'static str {
        match self.os {
            Os::Linux | Os::MacOs => "",
            Os::Windows => ".exe",
            Os::Kernel => ".elf",
            Os::Agi => ".app",
        }
    }
}

impl FromStr for Target {
    type Err = String;
    fn from_str(name: &str) -> Result<Self, String> {
        let (arch, os) = match name {
            "x86_64-linux" => (Arch::X86_64, Os::Linux),
            "aarch64-linux" => (Arch::Aarch64, Os::Linux),
            "x86_64-windows" => (Arch::X86_64, Os::Windows),
            "aarch64-macos" => (Arch::Aarch64, Os::MacOs),
            "x86_64-kernel" => (Arch::X86_64, Os::Kernel),
            "x86_64-agi" => (Arch::X86_64, Os::Agi),
            _ => {
                return Err(format!(
                    "the native backend cannot build for `{name}` yet; it supports {}",
                    Self::NAMES
                ));
            }
        };
        Ok(Self { arch, os })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match (self.arch, self.os) {
            (_, Os::Windows) => "x86_64-windows",
            (_, Os::MacOs) => "aarch64-macos",
            (_, Os::Kernel) => "x86_64-kernel",
            (_, Os::Agi) => "x86_64-agi",
            (Arch::Aarch64, _) => "aarch64-linux",
            _ => "x86_64-linux",
        })
    }
}

/// Builds a complete executable. Errors name every construct in the program
/// that this backend does not support yet.
pub fn compile(program: &HirProgram, target: Target) -> Result<Vec<u8>, Vec<Diagnostic>> {
    compile_with(program, target, &[])
}

/// Like `compile`, and builds the named `x86_64-agi` programs into a kernel.
/// Names have 1 to 15 bytes.
pub fn compile_with(
    program: &HirProgram,
    target: Target,
    programs: &[(String, Vec<u8>)],
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    compile_for(program, target, programs, "")
}

/// Like `compile_with`. `library` is where the compiler has the runtime
/// library; programs that need it look there last.
pub fn compile_for(
    program: &HirProgram,
    target: Target,
    programs: &[(String, Vec<u8>)],
    library: &str,
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    lower::lower(program, target, library)?
        .write(target, programs)
        .map_err(|message| vec![lower::unsupported(message, agilang_source::Span::default())])
}
