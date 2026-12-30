//! `http_download` and `gz_decompress`: bulk data onto disk without holding
//! it in memory. Both write `DST.part` and rename it to `DST` only on success.

use std::{
    ffi::CStr,
    fs,
    io::{self, BufReader, BufWriter, Read, Write},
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

/// Streams everything `decoder` yields into `dst` through `DST.part`. On any
/// error the .part is removed and an existing `dst` is left untouched.
fn decode_to_file(mut decoder: impl Read, dst: &Path) -> io::Result<u64> {
    let part = agilang_runtime_http::download::part_path(dst);
    let mut out = BufWriter::with_capacity(1 << 20, fs::File::create(&part)?);
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    let result = loop {
        match decoder.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                if let Err(e) = out.write_all(&buf[..n]) {
                    break Err(e);
                }
                total += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(e),
        }
    };
    let result = result
        .and_then(|_| out.flush())
        .and_then(|_| out.get_ref().sync_all());
    drop(out);
    if let Err(e) = result {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    if dst.exists() {
        fs::remove_file(dst)?;
    }
    fs::rename(&part, dst)?;
    Ok(total)
}

fn reader(src: &Path) -> io::Result<BufReader<fs::File>> {
    Ok(BufReader::with_capacity(1 << 20, fs::File::open(src)?))
}

/// Decompresses every member of the gzip file `src` into `dst`.
pub fn gz_decompress_file(src: &Path, dst: &Path) -> io::Result<u64> {
    decode_to_file(flate2::bufread::MultiGzDecoder::new(reader(src)?), dst)
}

/// Decompresses every stream of the bzip2 file `src` into `dst` (Wikipedia's
/// multistream dumps are many streams joined).
pub fn bz2_decompress_file(src: &Path, dst: &Path) -> io::Result<u64> {
    decode_to_file(bzip2::bufread::MultiBzDecoder::new(reader(src)?), dst)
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
    if !src.is_file() {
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
