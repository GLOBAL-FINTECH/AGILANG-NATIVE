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
    let require_https = tls.require_https;
    let redirects = reqwest::redirect::Policy::custom(move |attempt| {
        match redirect_refusal(require_https, attempt.url(), attempt.previous().len()) {
            Some(reason) => attempt.error(reason),
            None => attempt.follow(),
        }
    });
    let client = reqwest::Client::builder()
        .danger_accept_invalid_certs(tls.allow_invalid_certificates)
        .redirect(redirects)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .user_agent(concat!("agilang-runtime-http/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| DownloadError::Network(network_error(e)))?;

    let part = part_path(path);
    // At most two requests: a stale .part found by the first (416 with a
    // different total) is discarded and the second starts from zero.
    let mut restarted = false;
    let (mut response, append, resumed_from, total) = loop {
        let have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let mut request = client.get(url.clone());
        if have > 0 {
            request = request.header(header::RANGE, format!("bytes={have}-"));
        }
        let response = request.send().await.map_err(|e| {
            if e.is_redirect() {
                DownloadError::Invalid(AgilangError::new(
                    ErrorCode::PermissionDenied,
                    e.to_string(),
                ))
            } else {
                DownloadError::Network(network_error(e))
            }
        })?;
        let status = response.status();
        match status {
            StatusCode::OK => {
                let total = response.content_length();
                break (response, false, 0, total);
            }
            StatusCode::PARTIAL_CONTENT if have > 0 => {
                // The reply must continue exactly where the .part ends and
                // name the full length, so completion can be checked.
                match content_range(&response) {
                    Some(ContentRange::Bytes {
                        start,
                        end,
                        total: Some(total),
                    }) if start == have && end >= start && end < total => {
                        break (response, true, have, Some(total));
                    }
                    _ => return Err(DownloadError::Status(status.as_u16())),
                }
            }
            StatusCode::RANGE_NOT_SATISFIABLE if have > 0 => match content_range(&response) {
                // Nothing left to send: the .part already holds the whole file.
                Some(ContentRange::Unsatisfied { total }) if total == have => {
                    return finish(&part, path, have, have);
                }
                // The remote file has another length than the .part: the
                // .part is stale, so start again once.
                Some(ContentRange::Unsatisfied { .. }) if !restarted => {
                    fs::remove_file(&part).map_err(DownloadError::File)?;
                    restarted = true;
                }
                // No length to check against: refuse and keep the .part.
                _ => return Err(DownloadError::Status(status.as_u16())),
            },
            _ => return Err(DownloadError::Status(status.as_u16())),
        }
    };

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
    // A short 206 (a range ending before the total) also lands here: the
    // .part is kept and the next call asks for the rest.
    if let Some(expected) = total {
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

/// A parsed `Content-Range` header (RFC 9110 section 14.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentRange {
    /// `bytes START-END/TOTAL`, TOTAL `None` when the server sent `*`.
    Bytes {
        start: u64,
        end: u64,
        total: Option<u64>,
    },
    /// `bytes */TOTAL`, sent with 416.
    Unsatisfied { total: u64 },
}

fn parse_content_range(value: &str) -> Option<ContentRange> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let total = total.trim();
    if range.trim() == "*" {
        return Some(ContentRange::Unsatisfied {
            total: total.parse().ok()?,
        });
    }
    let (start, end) = range.split_once('-')?;
    let total = if total == "*" {
        None
    } else {
        Some(total.parse().ok()?)
    };
    Some(ContentRange::Bytes {
        start: start.trim().parse().ok()?,
        end: end.trim().parse().ok()?,
        total,
    })
}

fn content_range(response: &reqwest::Response) -> Option<ContentRange> {
    parse_content_range(
        response
            .headers()
            .get(header::CONTENT_RANGE)?
            .to_str()
            .ok()?,
    )
}

/// Why a redirect to `next` must not be followed, or `None` to follow it.
/// With `require_https` only https targets are allowed, so an https download
/// cannot be redirected to plain http.
fn redirect_refusal(require_https: bool, next: &Url, followed: usize) -> Option<&'static str> {
    if require_https && next.scheme() != "https" {
        return Some("redirect to a non-https URL refused by the TLS policy");
    }
    if followed > 10 {
        return Some("more than 10 redirects");
    }
    None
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
        /// Answers a range request with 416 and no Content-Range.
        Bare416,
        /// Answers a range request with only the next 100 bytes (206).
        ShortRange,
        /// Answers a range request with 206 and an unknown total (`/*`).
        OpenTotal,
        /// Redirects /file.bin to /final, which serves the whole body.
        Redirect,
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
                let mut first_line = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if first_line.is_empty() {
                        first_line = line.clone();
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
                    (Mode::Ranges, Some(s)) if s >= data.len() => format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        data.len()
                    )
                    .into_bytes(),
                    (Mode::Bare416, Some(_)) => {
                        b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                    }
                    (Mode::ShortRange | Mode::OpenTotal, Some(s)) => {
                        let end = (s + 100).min(data.len()) - 1;
                        let total = if matches!(mode, Mode::OpenTotal) {
                            "*".to_string()
                        } else {
                            data.len().to_string()
                        };
                        let mut r = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            end + 1 - s, s, end, total
                        )
                        .into_bytes();
                        r.extend_from_slice(&data[s..=end]);
                        r
                    }
                    (Mode::Redirect, _) if first_line.starts_with("GET /file.bin") => format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes(),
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
    fn stale_larger_part_restarts_on_416_with_another_total() {
        // The remote file is now smaller than the .part: 416 bytes */200000.
        let (url, ranges) = serve(Mode::Ranges, 2);
        let path = temp_target("stale");
        fs::write(part_path(&path), vec![1u8; 250_000]).unwrap();
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(
            report,
            DownloadReport {
                bytes: 200_000,
                resumed_from: 0
            }
        );
        assert_eq!(ranges.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&path).unwrap(), body());
        assert!(!part_path(&path).exists());
    }

    #[test]
    fn bare_416_is_refused_and_part_kept() {
        let (url, _) = serve(Mode::Bare416, 1);
        let path = temp_target("bare416");
        fs::write(part_path(&path), body()).unwrap();
        let err = run(&plain_http(), &url, &path).unwrap_err();
        assert_eq!(err.code(), -1416);
        assert!(!path.exists());
        assert_eq!(fs::read(part_path(&path)).unwrap(), body());
    }

    #[test]
    fn short_206_keeps_part_until_the_whole_file_is_there() {
        let (url, _) = serve(Mode::ShortRange, 1);
        let path = temp_target("short206");
        fs::write(part_path(&path), &body()[..100]).unwrap();
        let err = run(&plain_http(), &url, &path).unwrap_err();
        assert!(
            matches!(
                err,
                DownloadError::Incomplete {
                    expected: 200_000,
                    got: 200
                }
            ),
            "{err:?}"
        );
        assert!(!path.exists());
        assert_eq!(fs::read(part_path(&path)).unwrap(), body()[..200].to_vec());
        let (url, _) = serve(Mode::Ranges, 1);
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(report.resumed_from, 200);
        assert_eq!(fs::read(&path).unwrap(), body());
    }

    #[test]
    fn partial_reply_without_total_is_refused() {
        let (url, _) = serve(Mode::OpenTotal, 1);
        let path = temp_target("opentotal");
        fs::write(part_path(&path), &body()[..100]).unwrap();
        let err = run(&plain_http(), &url, &path).unwrap_err();
        assert_eq!(err.code(), -1206);
        assert_eq!(fs::read(part_path(&path)).unwrap(), body()[..100].to_vec());
    }

    #[test]
    fn redirects_are_followed_within_policy() {
        let (url, _) = serve(Mode::Redirect, 2);
        let path = temp_target("redirect");
        let report = run(&plain_http(), &url, &path).unwrap();
        assert_eq!(report.bytes, 200_000);
        assert_eq!(fs::read(&path).unwrap(), body());
    }

    #[test]
    fn https_policy_refuses_insecure_redirects() {
        let https = Url::parse("https://example.org/a").unwrap();
        let http = Url::parse("http://example.org/a").unwrap();
        assert_eq!(redirect_refusal(true, &https, 0), None);
        assert!(redirect_refusal(true, &http, 0).is_some());
        assert_eq!(redirect_refusal(false, &http, 0), None);
        assert_eq!(redirect_refusal(false, &https, 10), None);
        assert!(redirect_refusal(false, &https, 11).is_some());
    }

    #[test]
    fn content_range_headers_parse() {
        assert_eq!(
            parse_content_range("bytes 100-199/1000"),
            Some(ContentRange::Bytes {
                start: 100,
                end: 199,
                total: Some(1000)
            })
        );
        assert_eq!(
            parse_content_range("bytes 0-9/*"),
            Some(ContentRange::Bytes {
                start: 0,
                end: 9,
                total: None
            })
        );
        assert_eq!(
            parse_content_range("bytes */391867777"),
            Some(ContentRange::Unsatisfied { total: 391_867_777 })
        );
        for bad in ["bytes */*", "items 0-9/10", "bytes 0-9", "bytes a-9/10", ""] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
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
