//! `http_download` and `gz_decompress`: bulk data onto disk without holding
//! it in memory. Both write `DST.part` and rename it to `DST` only on success.

use std::{
    ffi::CStr,
    fs,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    os::raw::c_char,
    path::Path,
};

unsafe fn text<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr).to_str().ok().filter(|s| !s.is_empty())
}

/// Streams `url` to `path` (resuming `PATH.part`); https only. Returns the
/// file size, or -1 invalid request, -2 network, -3 file, -4 incomplete,
/// -(1000 + status) for an HTTP error status.
#[no_mangle]
pub unsafe extern "C" fn agi_http_download(url: *const c_char, path: *const c_char) -> i64 {
    let (Some(url), Some(path)) = (text(url), text(path)) else {
        return -1;
    };
    let tls = agilang_runtime_http::TlsPolicy::default();
    match agilang_runtime_async::block_on(agilang_runtime_http::download_to_file(
        &tls,
        url,
        Path::new(path),
    )) {
        Ok(Ok(report)) => report.bytes as i64,
        Ok(Err(error)) => error.code(),
        Err(_) => -2,
    }
}

/// Why a decompression failed: -3 file error, -5 the source is not valid
/// compressed data (corrupt, truncated or another format).
fn decode_code(error: &io::Error) -> i64 {
    match error.kind() {
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => {
            -5
        }
        _ => -3,
    }
}

/// Runs `fill`, which writes the decompressed bytes and returns their count,
/// into `dst` through `DST.part`. On any error the .part is removed and an
/// existing `dst` is left untouched.
fn write_to_file(
    dst: &Path,
    fill: impl FnOnce(&mut dyn Write) -> io::Result<u64>,
) -> io::Result<u64> {
    let part = agilang_runtime_http::download::part_path(dst);
    let mut out = BufWriter::with_capacity(1 << 20, fs::File::create(&part)?);
    let result = fill(&mut out).and_then(|total| {
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok(total)
    });
    drop(out);
    let total = match result {
        Ok(total) => total,
        Err(e) => {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    };
    if dst.exists() {
        fs::remove_file(dst)?;
    }
    fs::rename(&part, dst)?;
    Ok(total)
}

/// Streams everything `decoder` yields into `dst` (see write_to_file).
fn decode_to_file(mut decoder: impl Read, dst: &Path) -> io::Result<u64> {
    write_to_file(dst, |out| {
        let mut buf = vec![0u8; 1 << 20];
        let mut total = 0u64;
        loop {
            match decoder.read(&mut buf) {
                Ok(0) => return Ok(total),
                Ok(n) => {
                    out.write_all(&buf[..n])?;
                    total += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    })
}

fn reader(src: &Path) -> io::Result<BufReader<fs::File>> {
    Ok(BufReader::with_capacity(1 << 20, fs::File::open(src)?))
}

/// Decompresses every member of the gzip file `src` into `dst`.
pub fn gz_decompress_file(src: &Path, dst: &Path) -> io::Result<u64> {
    let mut input = reader(src)?;
    write_to_file(dst, |out| gunzip(&mut input, out))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// CRC-32 (IEEE 802.3, reflected), as gzip trailers carry it.
fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    });
    let mut c = !crc;
    for &b in data {
        c = table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

fn read_byte(r: &mut impl BufRead) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

// Skips one gzip member header (RFC 1952 section 2.3).
fn gzip_header(r: &mut impl BufRead) -> io::Result<()> {
    let mut fixed = [0u8; 10];
    r.read_exact(&mut fixed)?;
    if fixed[0] != 0x1f || fixed[1] != 0x8b {
        return Err(invalid("not gzip data"));
    }
    if fixed[2] != 8 {
        return Err(invalid("gzip member is not deflate-compressed"));
    }
    let flags = fixed[3];
    if flags & 0xe0 != 0 {
        return Err(invalid("gzip header has reserved flags set"));
    }
    if flags & 0x04 != 0 {
        let mut len = [0u8; 2];
        r.read_exact(&mut len)?;
        let mut extra = vec![0u8; u16::from_le_bytes(len) as usize];
        r.read_exact(&mut extra)?;
    }
    for bit in [0x08u8, 0x10] {
        if flags & bit != 0 {
            while read_byte(r)? != 0 {}
        }
    }
    if flags & 0x02 != 0 {
        let mut hcrc = [0u8; 2];
        r.read_exact(&mut hcrc)?;
    }
    Ok(())
}

/// Inflates every gzip member of `r` into `out`, checking each member's CRC-32
/// and length. Pure Rust (miniz_oxide), so programs need no system zlib.
fn gunzip(r: &mut impl BufRead, out: &mut dyn Write) -> io::Result<u64> {
    use miniz_oxide::inflate::stream::{inflate, InflateState};
    use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};
    let mut state = InflateState::new_boxed(DataFormat::Raw);
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    let mut members = 0u64;
    loop {
        if r.fill_buf()?.is_empty() {
            if members == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "empty gzip file",
                ));
            }
            return Ok(total);
        }
        gzip_header(r)?;
        state.reset(DataFormat::Raw);
        let (mut crc, mut size) = (0u32, 0u64);
        loop {
            let input = r.fill_buf()?;
            let at_end = input.is_empty();
            let flush = if at_end {
                MZFlush::Finish
            } else {
                MZFlush::None
            };
            let res = inflate(&mut state, input, &mut buf, flush);
            r.consume(res.bytes_consumed);
            let made = &buf[..res.bytes_written];
            out.write_all(made)?;
            crc = crc32_update(crc, made);
            size += made.len() as u64;
            match res.status {
                Ok(MZStatus::StreamEnd) => break,
                Ok(_) => {
                    if at_end && res.bytes_written == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "gzip data ends early",
                        ));
                    }
                }
                Err(MZError::Buf) if at_end => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "gzip data ends early",
                    ));
                }
                Err(MZError::Buf) => {}
                Err(_) => return Err(invalid("corrupt deflate data")),
            }
        }
        let mut trailer = [0u8; 8];
        r.read_exact(&mut trailer)?;
        if u32::from_le_bytes(trailer[0..4].try_into().unwrap()) != crc {
            return Err(invalid("gzip CRC-32 does not match"));
        }
        if u32::from_le_bytes(trailer[4..8].try_into().unwrap()) != size as u32 {
            return Err(invalid("gzip length does not match"));
        }
        total += size;
        members += 1;
    }
}

/// Decompresses every stream of the bzip2 file `src` into `dst` (Wikipedia's
/// multistream dumps are many streams joined).
pub fn bz2_decompress_file(src: &Path, dst: &Path) -> io::Result<u64> {
    decode_to_file(bzip2::bufread::MultiBzDecoder::new(reader(src)?), dst)
}

/// True when `src` is `dst` or `DST.part`: writing would truncate the source
/// while it is being read, and the error cleanup would then delete it.
fn same_file(src: &Path, dst: &Path) -> bool {
    let Ok(src) = fs::canonicalize(src) else {
        return false;
    };
    [
        dst.to_path_buf(),
        agilang_runtime_http::download::part_path(dst),
    ]
    .iter()
    .any(|p| fs::canonicalize(p).is_ok_and(|p| p == src))
}

unsafe fn decompress_with(
    src: *const c_char,
    dst: *const c_char,
    run: fn(&Path, &Path) -> io::Result<u64>,
) -> i64 {
    let (Some(src), Some(dst)) = (text(src), text(dst)) else {
        return -1;
    };
    let src = Path::new(src);
    if !src.is_file() || same_file(src, Path::new(dst)) {
        return -1;
    }
    match run(src, Path::new(dst)) {
        Ok(n) => n as i64,
        Err(e) => decode_code(&e),
    }
}

/// Decompresses `src` (.gz) into `dst`. Returns the decompressed size, or
/// -1 bad arguments or missing source, -3 file error, -5 not valid gzip.
#[no_mangle]
pub unsafe extern "C" fn agi_gz_decompress(src: *const c_char, dst: *const c_char) -> i64 {
    decompress_with(src, dst, gz_decompress_file)
}

/// Decompresses `src` (.bz2) into `dst`. Returns the decompressed size, or
/// -1 bad arguments or missing source, -3 file error, -5 not valid bzip2.
#[no_mangle]
pub unsafe extern "C" fn agi_bz2_decompress(src: *const c_char, dst: *const c_char) -> i64 {
    decompress_with(src, dst, bz2_decompress_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::ffi::CString;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("agilang_gz_{}_{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn call(src: &Path, dst: &Path) -> i64 {
        let s = CString::new(src.to_str().unwrap()).unwrap();
        let d = CString::new(dst.to_str().unwrap()).unwrap();
        unsafe { agi_gz_decompress(s.as_ptr(), d.as_ptr()) }
    }

    fn bz(data: &[u8]) -> Vec<u8> {
        let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn call_bz(src: &Path, dst: &Path) -> i64 {
        let s = CString::new(src.to_str().unwrap()).unwrap();
        let d = CString::new(dst.to_str().unwrap()).unwrap();
        unsafe { agi_bz2_decompress(s.as_ptr(), d.as_ptr()) }
    }

    #[test]
    fn bz2_decompresses_multistream_files() {
        let d = dir("bzmulti");
        let a: Vec<u8> = (0..2_500_000u32).map(|i| (i % 89) as u8).collect();
        let b = b"<page>second stream</page>\n".to_vec();
        let mut both = bz(&a);
        both.extend(bz(&b));
        fs::write(d.join("x.bz2"), both).unwrap();
        assert_eq!(
            call_bz(&d.join("x.bz2"), &d.join("x")),
            (a.len() + b.len()) as i64
        );
        let mut want = a;
        want.extend(b);
        assert_eq!(fs::read(d.join("x")).unwrap(), want);
        assert!(!d.join("x.part").exists());
    }

    #[test]
    fn bz2_corrupt_or_wrong_format_fails_cleanly() {
        let d = dir("bzbad");
        let mut cut = bz(&vec![3u8; 200_000]);
        let mid = cut.len() / 2;
        cut.truncate(mid);
        fs::write(d.join("x.bz2"), cut).unwrap();
        fs::write(d.join("x"), b"keep me").unwrap();
        assert_eq!(call_bz(&d.join("x.bz2"), &d.join("x")), -5);
        assert_eq!(fs::read(d.join("x")).unwrap(), b"keep me");
        assert!(!d.join("x.part").exists());
        fs::write(d.join("g.bz2"), gz(b"gzip, not bzip2")).unwrap();
        assert_eq!(call_bz(&d.join("g.bz2"), &d.join("g")), -5);
        assert_eq!(call_bz(&d.join("missing.bz2"), &d.join("m")), -1);
    }

    #[test]
    fn decompresses_large_and_multi_member_files() {
        let d = dir("multi");
        let a: Vec<u8> = (0..3_000_000u32).map(|i| (i % 97) as u8).collect();
        let b = b"second member\n".to_vec();
        let mut both = gz(&a);
        both.extend(gz(&b));
        fs::write(d.join("x.gz"), both).unwrap();
        let n = call(&d.join("x.gz"), &d.join("x"));
        assert_eq!(n, (a.len() + b.len()) as i64);
        let mut want = a;
        want.extend(b);
        assert_eq!(fs::read(d.join("x")).unwrap(), want);
        assert!(!d.join("x.part").exists());
    }

    #[test]
    fn corrupt_input_fails_without_touching_destination() {
        let d = dir("corrupt");
        let mut bad = gz(&vec![7u8; 100_000]);
        let mid = bad.len() / 2;
        bad.truncate(mid);
        fs::write(d.join("x.gz"), bad).unwrap();
        fs::write(d.join("x"), b"keep me").unwrap();
        assert_eq!(call(&d.join("x.gz"), &d.join("x")), -5);
        assert_eq!(fs::read(d.join("x")).unwrap(), b"keep me");
        assert!(!d.join("x.part").exists());
        fs::write(d.join("y.gz"), b"not gzip at all").unwrap();
        assert_eq!(call(&d.join("y.gz"), &d.join("y")), -5);
    }

    #[test]
    fn gzip_headers_trailers_and_edge_cases() {
        let d = dir("edges");
        let run = |name: &str, bytes: &[u8]| {
            let src = d.join(format!("{name}.gz"));
            fs::write(&src, bytes).unwrap();
            call(&src, &d.join(name))
        };
        // Name, extra field and comment in the header.
        let mut e = flate2::GzBuilder::new()
            .filename("page.xml")
            .extra(vec![1, 2, 3, 4, 5])
            .comment("a comment")
            .write(Vec::new(), Compression::best());
        e.write_all(b"with optional header fields").unwrap();
        assert_eq!(run("fields", &e.finish().unwrap()), 27);
        assert_eq!(
            fs::read(d.join("fields")).unwrap(),
            b"with optional header fields"
        );
        // A header CRC (FHCRC): two bytes after the fixed header.
        let plain = gz(b"hcrc");
        let mut with_hcrc = plain[..10].to_vec();
        with_hcrc[3] |= 0x02;
        with_hcrc.extend([0xAB, 0xCD]);
        with_hcrc.extend(&plain[10..]);
        assert_eq!(run("hcrc", &with_hcrc), 4);
        // Reserved flag bits are refused.
        let mut reserved = plain.clone();
        reserved[3] |= 0x20;
        assert_eq!(run("reserved", &reserved), -5);
        // A wrong CRC-32 or length in the trailer is corrupt data.
        let n = plain.len();
        let mut bad_crc = plain.clone();
        bad_crc[n - 8] ^= 1;
        assert_eq!(run("badcrc", &bad_crc), -5);
        let mut bad_len = plain.clone();
        bad_len[n - 4] ^= 1;
        assert_eq!(run("badlen", &bad_len), -5);
        // A member with no data, then a normal one.
        let mut empty_then = gz(b"");
        empty_then.extend(gz(b"after"));
        assert_eq!(run("emptymember", &empty_then), 5);
        assert_eq!(fs::read(d.join("emptymember")).unwrap(), b"after");
        // An empty file and trailing bytes that are not a gzip member.
        assert_eq!(run("emptyfile", b""), -5);
        let mut trailing = gz(b"data");
        trailing.extend(b"junk");
        assert_eq!(run("trailing", &trailing), -5);
        // The CRC-32 of a known string.
        assert_eq!(crc32_update(0, b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn source_that_is_the_output_is_refused_and_kept() {
        let d = dir("alias");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 13) as u8).collect();
        let packed = gz(&data);
        // src is dst.part, also spelled with a redundant "." component.
        fs::write(d.join("x.part"), &packed).unwrap();
        assert_eq!(call(&d.join("x.part"), &d.join("x")), -1);
        assert_eq!(call(&d.join(".").join("x.part"), &d.join("x")), -1);
        assert_eq!(fs::read(d.join("x.part")).unwrap(), packed);
        // src is dst itself.
        fs::write(d.join("y.gz"), &packed).unwrap();
        assert_eq!(call(&d.join("y.gz"), &d.join("y.gz")), -1);
        assert_eq!(fs::read(d.join("y.gz")).unwrap(), packed);
        let bz_packed = bz(b"bzip2 too");
        fs::write(d.join("z.part"), &bz_packed).unwrap();
        assert_eq!(call_bz(&d.join("z.part"), &d.join("z")), -1);
        assert_eq!(fs::read(d.join("z.part")).unwrap(), bz_packed);
        // A different file still works.
        assert_eq!(call(&d.join("y.gz"), &d.join("y")), data.len() as i64);
    }

    #[test]
    fn bad_arguments_are_refused() {
        let d = dir("args");
        assert_eq!(call(&d.join("missing.gz"), &d.join("x")), -1);
        let d2 = CString::new(d.join("x").to_str().unwrap()).unwrap();
        assert_eq!(
            unsafe { agi_gz_decompress(std::ptr::null(), d2.as_ptr()) },
            -1
        );
        let empty = CString::new("").unwrap();
        assert_eq!(
            unsafe { agi_http_download(empty.as_ptr(), d2.as_ptr()) },
            -1
        );
        let http = CString::new("http://127.0.0.1:9/x").unwrap();
        assert_eq!(unsafe { agi_http_download(http.as_ptr(), d2.as_ptr()) }, -1);
    }
}
