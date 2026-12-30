//! Experimental Linux x86-64 ELF writer. No assembler or C compiler needed.
//! This is a backend primitive, not yet a general AGILANG compiler.
const BASE: u64 = 0x400000;
const OFFSET: usize = 120;

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn exit_executable(status: u8) -> Vec<u8> {
    // mov edi, status; mov eax, 60; syscall (Linux exit).
    let code = [0xbf, status, 0, 0, 0, 0xb8, 60, 0, 0, 0, 0x0f, 0x05];
    let mut b = vec![0; OFFSET + code.len()];
    let len = b.len() as u64;
    b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    put16(&mut b, 16, 2);
    put16(&mut b, 18, 62);
    put32(&mut b, 20, 1);
    put64(&mut b, 24, BASE + OFFSET as u64);
    put64(&mut b, 32, 64);
    put16(&mut b, 52, 64);
    put16(&mut b, 54, 56);
    put16(&mut b, 56, 1);
    put32(&mut b, 64, 1);
    put32(&mut b, 68, 5);
    put64(&mut b, 80, BASE);
    put64(&mut b, 88, BASE);
    put64(&mut b, 96, len);
    put64(&mut b, 104, len);
    put64(&mut b, 112, 4096);
    b[OFFSET..].copy_from_slice(&code);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elf_header_and_code() {
        let b = exit_executable(42);
        assert_eq!(&b[..4], b"\x7fELF");
        assert_eq!(
            u64::from_le_bytes(b[24..32].try_into().unwrap()),
            BASE + OFFSET as u64
        );
        assert_eq!(b[OFFSET + 1], 42);
        assert_eq!(b.len(), 132);
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn executes_without_runtime() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("agi-elf-test-{}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        use std::io::Write;
        file.write_all(&exit_executable(42)).unwrap();
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
            .unwrap();
        drop(file);
        let result = std::process::Command::new(&path).status();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(result.unwrap().code(), Some(42));
    }
}
