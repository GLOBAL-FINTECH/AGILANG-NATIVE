//! Streamed, resumable downloads straight to disk.
//!
//! The body is written chunk by chunk to `PATH.part` and renamed to `PATH`
//! only when the byte count matches the server's length, so memory use stays
//! flat for files of any size and an interrupted download leaves a `.part`
//! that the next call resumes with an HTTP range request.

use crate::{invalid_input, network_error, TlsPolicy};
use agilang_runtime_core::{AgilangError, ErrorCode};
use reqwest::{header, StatusCode};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

/// How a finished download went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadReport {
    /// Size of the finished file in bytes.
    pub bytes: u64,
    /// Bytes already on disk from an earlier attempt and kept.
    pub resumed_from: u64,
}

/// Why a download failed. The `.part` file is kept for every failure except
/// a rejected request, so calling again resumes.
#[derive(Debug)]
pub enum DownloadError {
    /// Bad URL, scheme refused by the TLS policy, or bad destination path.
    Invalid(AgilangError),
    /// Connection, TLS or read failure.
    Network(AgilangError),
    /// The server answered with a status that is not 200, 206 or 416.
    Status(u16),
    /// Writing, syncing or renaming the file failed.
    File(std::io::Error),
    /// The body ended before the length the server announced.
    Incomplete { expected: u64, got: u64 },
}

impl DownloadError {
    /// The negative code returned to AGILANG programs by `http_download`:
    /// -1 invalid request, -2 network, -3 file, -4 incomplete,
    /// -(1000 + status) for an unexpected HTTP status (-1404 for 404).
    pub fn code(&self) -> i64 {
        match self {
            DownloadError::Invalid(_) => -1,
            DownloadError::Network(_) => -2,
            DownloadError::File(_) => -3,
            DownloadError::Incomplete { .. } => -4,
            DownloadError::Status(s) => -(1000 + i64::from(*s)),
        }
    }
}

/// `PATH` with `.part` appended to its file name.
pub fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// Downloads `url` to `path`, resuming from `PATH.part` when it exists.
pub async fn download_to_file(
    tls: &TlsPolicy,
    url: &str,
    path: &Path,
) -> Result<DownloadReport, DownloadError> {
    let url = Url::parse(url).map_err(|e| DownloadError::Invalid(invalid_input(e.to_string())))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(DownloadError::Invalid(invalid_input(
            "only http and https URLs are supported",
        )));
    }
    if tls.require_https && url.scheme() != "https" {
        return Err(DownloadError::Invalid(AgilangError::new(
            ErrorCode::PermissionDenied,
            "TLS policy requires an https URL",
        )));
    }
    if path.as_os_str().is_empty() || path.is_dir() {
        return Err(DownloadError::Invalid(invalid_input(
            "destination must be a file path",
        )));
    }
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(tls.allow_invalid_certificates)
        .redirect(reqwest::redirect::Policy::limited(10))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .user_agent(concat!("agilang-runtime-http/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| DownloadError::Network(network_error(e)))?;

    let part = part_path(path);
    let have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut request = client.get(url);
    if have > 0 {
        request = request.header(header::RANGE, format!("bytes={have}-"));
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| DownloadError::Network(network_error(e)))?;

    let status = response.status();
    let (append, resumed_from) = match status {
        StatusCode::OK => (false, 0),
        StatusCode::PARTIAL_CONTENT if have > 0 => {
            if content_range_start(&response) != Some(have) {
                return Err(DownloadError::Status(status.as_u16()));
            }
            (true, have)
        }
        // Nothing left to send: the .part already holds the whole file.
        StatusCode::RANGE_NOT_SATISFIABLE if have > 0 => {
            return finish(&part, path, have, have);
        }
        _ => return Err(DownloadError::Status(status.as_u16())),
    };
    let expected = response.content_length().map(|n| n + resumed_from);

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(&part)
        .map_err(DownloadError::File)?;
    let mut got = resumed_from;
    // A dropped connection still leaves every received byte in the .part,
    // so the next call resumes instead of starting over.
    let read_error = loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                file.write_all(&chunk).map_err(DownloadError::File)?;
                got += chunk.len() as u64;
            }
            Ok(None) => break None,
            Err(e) => break Some(DownloadError::Network(network_error(e))),
        }
    };
    file.flush().map_err(DownloadError::File)?;
    file.sync_all().map_err(DownloadError::File)?;
    drop(file);
    if let Some(error) = read_error {
        return Err(error);
    }
    if let Some(expected) = expected {
        if got != expected {
            return Err(DownloadError::Incomplete { expected, got });
        }
    }
    finish(&part, path, got, resumed_from)
}

fn finish(
    part: &Path,
    path: &Path,
    bytes: u64,
    resumed_from: u64,
) -> Result<DownloadReport, DownloadError> {
    if path.exists() {
        fs::remove_file(path).map_err(DownloadError::File)?;
    }
    fs::rename(part, path).map_err(DownloadError::File)?;
    Ok(DownloadReport {
        bytes,
        resumed_from,
    })
}

/// First byte position of a `Content-Range: bytes START-END/TOTAL` header.
fn content_range_start(response: &reqwest::Response) -> Option<u64> {
    let value = response
        .headers()
        .get(header::CONTENT_RANGE)?
        .to_str()
        .ok()?;
    let rest = value.strip_prefix("bytes ")?;
    rest.split('-').next()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    /// What the test server does with each request.
    #[derive(Clone, Copy)]
    enum Mode {
        /// Serves the body, honouring a Range header with 206.
        Ranges,
        /// Ignores Range and always sends the whole body with 200.
        IgnoreRange,
        /// Announces the full length but closes after half the body.
        CutShort,
        /// Answers 404.
        Missing,
        /// Answers a range request with 206 but a Content-Range starting at 0.
        WrongRange,
    }

    fn body() -> Vec<u8> {
        (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// One-thread HTTP/1.1 server for `requests` requests; returns its URL and
    /// a counter of the Range headers it saw.
    fn serve(mode: Mode, requests: usize) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ranges = Arc::new(AtomicUsize::new(0));
        let seen = ranges.clone();
        thread::spawn(move || {
            let data = body();
            for _ in 0..requests {
                let (mut stream, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(_) => return,
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut start: Option<usize> = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("range: bytes=") {
                        seen.fetch_add(1, Ordering::SeqCst);
                        start = v.trim().trim_end_matches('-').parse().ok();
                    }
                }
                let reply: Vec<u8> = match (mode, start) {
                    (Mode::Missing, _) => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                    (Mode::WrongRange, Some(_)) => {
                        let mut r = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 0-{}/{}\r\nConnection: close\r\n\r\n",
                            data.len(), data.len() - 1, data.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(&data);
                        r
                    }
                    (Mode::Ranges, Some(s)) if s >= data.len() => {
                        b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                    }
                    (Mode::Ranges, Some(s)) => {
                        let mut r = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            data.len() - s, s, data.len() - 1, data.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(&data[s..]);
                        r
                    }
                    (Mode::CutShort, _) => {
                        let mut r = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(&data[..data.len() / 2]);
                        r
                    }
                    _ => {
                        let mut r = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(&data);
                        r
                    }
                };
                let _ = stream.write_all(&reply);
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}/file.bin"), ranges)
    }

    fn plain_http() -> TlsPolicy {
        TlsPolicy {
            require_https: false,
            allow_invalid_certificates: false,
        }
    }

    fn temp_target(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agilang_download_{}_{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("out.bin")
    }

    fn run(tls: &TlsPolicy, url: &str, path: &Path) -> Result<DownloadReport, DownloadError> {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(download_to_file(tls, url, path))
    }

    #[test]
    fn downloads_whole_file_and_removes_part() {
        let (url, _) = serve(Mode::Ranges, 1);
        let path = temp_target("whole");
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(
            report,
            DownloadReport {
                bytes: 200_000,
                resumed_from: 0
            }
        );
        assert_eq!(fs::read(&path).unwrap(), body());
        assert!(!part_path(&path).exists());
    }

    #[test]
    fn resumes_from_existing_part_with_range_request() {
        let (url, ranges) = serve(Mode::Ranges, 1);
        let path = temp_target("resume");
        fs::write(part_path(&path), &body()[..75_000]).unwrap();
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(
            report,
            DownloadReport {
                bytes: 200_000,
                resumed_from: 75_000
            }
        );
        assert_eq!(ranges.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&path).unwrap(), body());
    }

    #[test]
    fn restarts_when_server_ignores_range() {
        let (url, _) = serve(Mode::IgnoreRange, 1);
        let path = temp_target("ignore");
        fs::write(part_path(&path), vec![9u8; 75_000]).unwrap();
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(report.resumed_from, 0);
        assert_eq!(fs::read(&path).unwrap(), body());
    }

    #[test]
    fn complete_part_is_finished_on_416() {
        let (url, _) = serve(Mode::Ranges, 1);
        let path = temp_target("done");
        fs::write(part_path(&path), body()).unwrap();
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(
            report,
            DownloadReport {
                bytes: 200_000,
                resumed_from: 200_000
            }
        );
        assert_eq!(fs::read(&path).unwrap(), body());
    }

    #[test]
    fn short_body_keeps_part_then_resumes() {
        let (url, _) = serve(Mode::CutShort, 1);
        let path = temp_target("short");
        let err = run(&plain_http(), &url, &path).unwrap_err();
        // The cut shows up as a read error (-2) or, if the client sees a
        // clean end, as a length mismatch (-4).
        assert!(matches!(err.code(), -2 | -4), "code {}", err.code());
        assert!(!path.exists());
        let mut kept = Vec::new();
        fs::File::open(part_path(&path))
            .unwrap()
            .read_to_end(&mut kept)
            .unwrap();
        assert!(!kept.is_empty() && kept.len() <= 100_000);
        assert_eq!(kept, body()[..kept.len()].to_vec());
        let (url, ranges) = serve(Mode::Ranges, 1);
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(report.resumed_from, kept.len() as u64);
        assert_eq!(ranges.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&path).unwrap(), body());
    }

    #[test]
    fn mismatched_content_range_is_refused_and_part_kept() {
        let (url, _) = serve(Mode::WrongRange, 1);
        let path = temp_target("wrongrange");
        fs::write(part_path(&path), &body()[..75_000]).unwrap();
        let err = run(&plain_http(), &url, &path).unwrap_err();
        assert_eq!(err.code(), -1206);
        assert!(!path.exists());
        assert_eq!(
            fs::read(part_path(&path)).unwrap(),
            body()[..75_000].to_vec()
        );
    }

    #[test]
    fn http_status_error_is_coded() {
        let (url, _) = serve(Mode::Missing, 1);
        let path = temp_target("missing");
        let err = run(&plain_http(), &url, &path).unwrap_err();
        assert_eq!(err.code(), -1404);
        assert!(!path.exists());
    }

    #[test]
    fn plain_http_refused_when_https_required() {
        let path = temp_target("tls");
        let err = run(&TlsPolicy::default(), "http://127.0.0.1:9/x", &path).unwrap_err();
        assert_eq!(err.code(), -1);
        let err = run(&plain_http(), "ftp://example.com/x", &path).unwrap_err();
        assert_eq!(err.code(), -1);
    }
}
