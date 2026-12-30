//! AGILANG's own native backend. It turns typed HIR into machine code and
//! writes the finished executable, with no C compiler, assembler or linker.
//! The runtime that programs need is itself written in AGILANG (runtime.agi)
//! and only the parts a program uses are included.

mod link;
mod lower;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub arch: Arch,
    pub os: Os,
}

impl Target {
    pub const NAMES: &'static str = "x86_64-linux, aarch64-linux, x86_64-windows";

    /// The computer this compiler runs on, if the backend supports it.
    pub fn host() -> Option<Self> {
        format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
            .parse()
            .ok()
    }

    pub fn executable_suffix(self) -> &'static str {
        match self.os {
            Os::Linux => "",
            Os::Windows => ".exe",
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
            (Arch::X86_64, Os::Windows) => "x86_64-windows",
            (Arch::Aarch64, _) => "aarch64-linux",
            _ => "x86_64-linux",
        })
    }
}

/// Builds a complete executable. Errors name every construct in the program
/// that this backend does not support yet.
pub fn compile(program: &HirProgram, target: Target) -> Result<Vec<u8>, Vec<Diagnostic>> {
    lower::lower(program, target)?
        .write(target)
        .map_err(|message| vec![lower::unsupported(message, agilang_source::Span::default())])
}
