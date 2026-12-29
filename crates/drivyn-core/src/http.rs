//! HTTP client for vendor metadata and installer downloads.
//!
//! Security rules: https only, every host (including each redirect hop) must be in the
//! caller's allowlist, responses are size-limited, and a User-Agent identifies Drivyn.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use reqwest::header::{
    CONTENT_TYPE, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, LOCATION, REFERER,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::errors::{AppError, AppResult, ErrorCode};
use crate::paths;
use crate::state::ControlFlags;

pub const USER_AGENT: &str = concat!(
    "Drivyn/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/korovagg/drivyn)"
);

/// Hosts that may be opened in the user's browser from the UI (Details links, license, privacy).
pub const ALLOWED_OPEN_HOSTS: &[&str] = &[
    "github.com",
    "*.github.com",
    "korowin.win",
    "*.korowin.win",
    "nvidia.com",
    "*.nvidia.com",
    "amd.com",
    "*.amd.com",
    "intel.com",
    "*.intel.com",
    "learn.microsoft.com",
    "support.microsoft.com",
    "www.catalog.update.microsoft.com",
];

const MAX_REDIRECTS: usize = 6;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_SEND_ATTEMPTS: usize = 3;
const BASE_RETRY_DELAY_MS: u64 = 300;
const MAX_RETRY_AFTER_SECS: u64 = 5;

/// Serialized cache metadata stored besides the cached response body.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheMeta {
    url: String,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    last_modified: Option<String>,
    #[serde(default)]
    fetched_at: u64,
}

#[derive(Debug, Clone)]
struct CachedBody {
    meta: CacheMeta,
    body: Vec<u8>,
}

fn cache_key(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn read_cached(cache_dir: &Path, key: &str) -> Option<CachedBody> {
    let meta = std::fs::read_to_string(cache_dir.join(format!("{key}.json"))).ok()?;
    let meta: CacheMeta = serde_json::from_str(&meta).ok()?;
    let body = std::fs::read(cache_dir.join(format!("{key}.body"))).ok()?;
    Some(CachedBody { meta, body })
}

fn write_cached(cache_dir: &Path, key: &str, meta: &CacheMeta, body: &[u8]) {
    if let Err(err) = std::fs::create_dir_all(cache_dir) {
        tracing::debug!(target: "http", "cannot create HTTP cache dir {}: {err}", cache_dir.display());
        return;
    }
    if let Err(err) = std::fs::write(cache_dir.join(format!("{key}.body")), body) {
        tracing::debug!(target: "http", "cannot write HTTP cache body: {err}");
        return;
    }
    match serde_json::to_string(meta) {
        Ok(json) => {
            if let Err(err) = std::fs::write(cache_dir.join(format!("{key}.json")), json) {
                tracing::debug!(target: "http", "cannot write HTTP cache metadata: {err}");
            }
        }
        Err(err) => tracing::debug!(target: "http", "cannot serialize HTTP cache metadata: {err}"),
    }
}

fn header_string(
    response: &reqwest::Response,
    name: reqwest::header::HeaderName,
) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Exponential backoff before retry number `attempt` (1-based). `Retry-After` (seconds) wins when
/// it is present and reasonable.
pub fn retry_delay(attempt: usize, retry_after_secs: Option<u64>) -> Duration {
    if let Some(secs) = retry_after_secs {
        return Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS));
    }
    let exponent = attempt.saturating_sub(1).min(4) as u32;
    Duration::from_millis(BASE_RETRY_DELAY_MS.saturating_mul(1u64 << exponent))
}

fn parse_retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn status_is_retryable(status: u16) -> bool {
    status == 408 || status == 425 || status == 429 || (500..600).contains(&status)
}

fn error_is_retryable(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect() || error.is_request() || error.is_body()
}

/// True when `host` matches an allowlist entry. Entries are exact hosts (`gfwsl.geforce.com`)
/// or wildcard subdomains (`*.nvidia.com`, which also allows the bare domain).
pub fn host_allowed(host: &str, allow: &[&str]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    allow.iter().any(|pattern| {
        let pattern = pattern.trim().to_ascii_lowercase();
        if let Some(base) = pattern.strip_prefix("*.") {
            host == base || host.ends_with(&format!(".{base}"))
        } else {
            host == pattern
        }
    })
}

/// Validates that `url` is https and its host is allowlisted.
pub fn validate_url(url: &Url, allow: &[&str]) -> AppResult<()> {
    if url.scheme() != "https" {
        return Err(AppError::with_detail(
            ErrorCode::UrlNotAllowed,
            format!("only https URLs are allowed: {url}"),
        ));
    }
    let host = url.host_str().ok_or_else(|| {
        AppError::with_detail(ErrorCode::UrlNotAllowed, format!("URL has no host: {url}"))
    })?;
    if !host_allowed(host, allow) {
        return Err(AppError::with_detail(
            ErrorCode::UrlNotAllowed,
            format!("host {host} is not allowed"),
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    cache_dir: Option<PathBuf>,
}

impl Http {
    pub fn new() -> AppResult<Self> {
        Self::with_cache_dir(Some(paths::cache_dir()))
    }

    /// Creates a client with an explicit cache directory (`None` disables the HTTP cache).
    pub fn with_cache_dir(cache_dir: Option<PathBuf>) -> AppResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| AppError::with_detail(ErrorCode::HttpFailed, err.to_string()))?;
        Ok(Self { client, cache_dir })
    }

    async fn send_with_retry(
        &self,
        current: &Url,
        timeout: Option<Duration>,
        user_agent: Option<&str>,
        referer: Option<&str>,
        extra: &[(&str, String)],
    ) -> reqwest::Result<reqwest::Response> {
        let mut attempt = 0usize;
        loop {
            attempt += 1;
            let mut request = self.client.get(current.clone());
            if let Some(timeout) = timeout {
                request = request.timeout(timeout);
            }
            if let Some(user_agent) = user_agent {
                request = request.header(reqwest::header::USER_AGENT, user_agent);
            }
            if let Some(referer) = referer {
                request = request.header(REFERER, referer);
            }
            for (name, value) in extra {
                request = request.header(*name, value.as_str());
            }
            match request.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    if status_is_retryable(status) && attempt < MAX_SEND_ATTEMPTS {
                        let delay = retry_delay(attempt, parse_retry_after(&response));
                        tracing::debug!(
                            target: "http",
                            "retrying {current} after HTTP {status} (attempt {attempt})"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Ok(response);
                }
                Err(err) if error_is_retryable(&err) && attempt < MAX_SEND_ATTEMPTS => {
                    let delay = retry_delay(attempt, None);
                    tracing::debug!(
                        target: "http",
                        "retrying {current} after network error (attempt {attempt}): {err}"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(err) => return Err(err),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn get_following(
        &self,
        url: &str,
        allow: &[&str],
        timeout: Option<Duration>,
        user_agent: Option<&str>,
        referer: Option<&str>,
        extra: &[(&str, String)],
        allow_not_modified: bool,
    ) -> AppResult<reqwest::Response> {
        let mut current = Url::parse(url).map_err(|err| {
            AppError::with_detail(
                ErrorCode::UrlNotAllowed,
                format!("invalid URL {url}: {err}"),
            )
        })?;
        for _ in 0..=MAX_REDIRECTS {
            validate_url(&current, allow)?;
            let response = self
                .send_with_retry(&current, timeout, user_agent, referer, extra)
                .await
                .map_err(|err| {
                    AppError::with_detail(ErrorCode::HttpFailed, format!("{current}: {err}"))
                })?;
            if response.status() == StatusCode::NOT_MODIFIED && allow_not_modified {
                return Ok(response);
            }
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        AppError::with_detail(
                            ErrorCode::HttpFailed,
                            format!("redirect without Location header from {current}"),
                        )
                    })?;
                current = current.join(location).map_err(|err| {
                    AppError::with_detail(
                        ErrorCode::HttpFailed,
                        format!("bad redirect from {current}: {err}"),
                    )
                })?;
                continue;
            }
            if !response.status().is_success() {
                return Err(AppError::with_detail(
                    ErrorCode::HttpFailed,
                    format!("{current} returned HTTP {}", response.status().as_u16()),
                ));
            }
            return Ok(response);
        }
        Err(AppError::with_detail(
            ErrorCode::HttpFailed,
            format!("too many redirects for {url}"),
        ))
    }

    /// Fetches a small resource into memory (metadata, feeds, HTML pages).
    pub async fn get_bytes(
        &self,
        url: &str,
        allow: &[&str],
        max_bytes: usize,
    ) -> AppResult<Vec<u8>> {
        self.get_bytes_with_user_agent(url, allow, max_bytes, None)
            .await
    }

    /// Like [`Http::get_bytes`], but overrides the `User-Agent` for this request. Some vendor
    /// pages are behind bot protection that rejects user agents not starting with `Mozilla/5.0`;
    /// the override still identifies Drivyn.
    pub async fn get_bytes_with_user_agent(
        &self,
        url: &str,
        allow: &[&str],
        max_bytes: usize,
        user_agent: Option<&str>,
    ) -> AppResult<Vec<u8>> {
        let response = self
            .get_following(url, allow, None, user_agent, None, &[], false)
            .await?;
        read_body_limited(response, max_bytes, url).await
    }

    /// Conditional GET backed by the local HTTP cache: sends `If-None-Match` /
    /// `If-Modified-Since` when a cached copy exists and reuses the body on `304 Not Modified`.
    pub async fn get_bytes_cached(
        &self,
        url: &str,
        allow: &[&str],
        max_bytes: usize,
    ) -> AppResult<Vec<u8>> {
        self.get_bytes_cached_with_user_agent(url, allow, max_bytes, None)
            .await
    }

    /// Like [`Http::get_bytes_cached`] with an explicit `User-Agent` override.
    pub async fn get_bytes_cached_with_user_agent(
        &self,
        url: &str,
        allow: &[&str],
        max_bytes: usize,
        user_agent: Option<&str>,
    ) -> AppResult<Vec<u8>> {
        let Some(cache_dir) = self.cache_dir.clone() else {
            return self
                .get_bytes_with_user_agent(url, allow, max_bytes, user_agent)
                .await;
        };
        let key = cache_key(url);
        let cached = read_cached(&cache_dir, &key).filter(|entry| entry.meta.url == url);
        let mut conditional: Vec<(&str, String)> = Vec::new();
        if let Some(entry) = &cached {
            if let Some(etag) = &entry.meta.etag {
                conditional.push((IF_NONE_MATCH.as_str(), etag.clone()));
            }
            if let Some(last_modified) = &entry.meta.last_modified {
                conditional.push((IF_MODIFIED_SINCE.as_str(), last_modified.clone()));
            }
        }
        let response = self
            .get_following(url, allow, None, user_agent, None, &conditional, true)
            .await?;
        if response.status() == StatusCode::NOT_MODIFIED {
            if let Some(entry) = cached {
                tracing::debug!(target: "http", "HTTP 304, using cached response for {url}");
                return Ok(entry.body);
            }
            // A 304 without a cached body is unexpected; repeat the request unconditionally.
            let response = self
                .get_following(url, allow, None, user_agent, None, &[], false)
                .await?;
            let etag = header_string(&response, ETAG);
            let last_modified = header_string(&response, LAST_MODIFIED);
            let body = read_body_limited(response, max_bytes, url).await?;
            self.store_cache(&cache_dir, &key, url, etag, last_modified, &body);
            return Ok(body);
        }
        let etag = header_string(&response, ETAG);
        let last_modified = header_string(&response, LAST_MODIFIED);
        let body = read_body_limited(response, max_bytes, url).await?;
        if etag.is_some() || last_modified.is_some() {
            self.store_cache(&cache_dir, &key, url, etag, last_modified, &body);
        }
        Ok(body)
    }

    fn store_cache(
        &self,
        cache_dir: &Path,
        key: &str,
        url: &str,
        etag: Option<String>,
        last_modified: Option<String>,
        body: &[u8],
    ) {
        let meta = CacheMeta {
            url: url.to_string(),
            etag,
            last_modified,
            fetched_at: now_epoch_secs(),
        };
        write_cached(cache_dir, key, &meta, body);
    }

    /// Posts an `application/x-www-form-urlencoded` form and returns the response body. Same
    /// security rules as GET: https only, the host must be allowlisted and the response is
    /// size-limited. Redirects are not followed for form posts.
    pub async fn post_form_bytes(
        &self,
        url: &str,
        allow: &[&str],
        max_bytes: usize,
        form: &[(&str, &str)],
        referer: Option<&str>,
    ) -> AppResult<Vec<u8>> {
        let parsed = Url::parse(url).map_err(|err| {
            AppError::with_detail(
                ErrorCode::UrlNotAllowed,
                format!("invalid URL {url}: {err}"),
            )
        })?;
        validate_url(&parsed, allow)?;
        let body: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form.iter().copied())
            .finish();
        let mut request = self
            .client
            .post(parsed.clone())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        if let Some(referer) = referer {
            request = request.header(REFERER, referer);
        }
        let response = request.send().await.map_err(|err| {
            AppError::with_detail(ErrorCode::HttpFailed, format!("{parsed}: {err}"))
        })?;
        if response.status().is_redirection() || !response.status().is_success() {
            return Err(AppError::with_detail(
                ErrorCode::HttpFailed,
                format!("{parsed} returned HTTP {}", response.status().as_u16()),
            ));
        }
        read_body_limited(response, max_bytes, url).await
    }

    /// Streams `url` into `dest`, reporting `(downloaded, total)` progress. `headers` carries
    /// vendor-specific requirements (AMD's CDN needs a same-site `Referer`).
    ///
    /// `control` makes the transfer cancellable and pausable: while paused the loop waits
    /// without reading, on cancel it removes the partial file and returns `Cancelled`.
    /// `on_paused` is called with `true`/`false` when the transfer enters/leaves the paused state.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_to_file(
        &self,
        url: &str,
        allow: &[&str],
        dest: &Path,
        headers: DownloadHeaders<'_>,
        control: Option<&ControlFlags>,
        mut on_progress: impl FnMut(u64, Option<u64>),
        mut on_paused: impl FnMut(bool),
    ) -> AppResult<u64> {
        if control.is_some_and(|flags| flags.job_cancelled()) {
            return Err(AppError::new(ErrorCode::Cancelled));
        }
        let response = self
            .get_following(
                url,
                allow,
                Some(DOWNLOAD_TIMEOUT),
                headers.user_agent,
                headers.referer,
                &[],
                false,
            )
            .await?;
        // Never save an HTML page (for example a vendor "download incomplete" help page) as if it
        // were an installer: fail early with the final URL in the detail.
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        if is_html_content_type(&content_type) {
            return Err(AppError::with_detail(
                ErrorCode::DownloadFailed,
                format!(
                    "expected the installer file, but {} returned an HTML page (Content-Type: {content_type})",
                    response.url()
                ),
            ));
        }
        let total = response.content_length();
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = tokio::fs::File::create(dest).await.map_err(|err| {
            AppError::with_detail(
                ErrorCode::DownloadFailed,
                format!("cannot create {}: {err}", dest.display()),
            )
        })?;
        let mut stream = response.bytes_stream();
        let mut downloaded: u64 = 0;
        let mut last_reported: u64 = 0;
        let mut paused_reported = false;
        loop {
            if let Some(flags) = control {
                if flags.job_cancelled() {
                    if paused_reported {
                        on_paused(false);
                    }
                    drop(file);
                    let _ = tokio::fs::remove_file(dest).await;
                    return Err(AppError::new(ErrorCode::Cancelled));
                }
                if flags.job_paused() {
                    if !paused_reported {
                        paused_reported = true;
                        on_paused(true);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                if paused_reported {
                    paused_reported = false;
                    on_paused(false);
                }
            }
            let next = tokio::time::timeout(Duration::from_millis(250), stream.next()).await;
            let chunk = match next {
                Err(_) => continue,
                Ok(None) => break,
                Ok(Some(chunk)) => chunk.map_err(|err| {
                    AppError::with_detail(ErrorCode::DownloadFailed, err.to_string())
                })?,
            };
            if DownloadedWrite::write(&mut file, &chunk).await.is_err() {
                let _ = tokio::fs::remove_file(dest).await;
                return Err(AppError::with_detail(
                    ErrorCode::DownloadFailed,
                    format!("cannot write {}", dest.display()),
                ));
            }
            downloaded += chunk.len() as u64;
            let done = total.map(|t| downloaded >= t).unwrap_or(false);
            if downloaded - last_reported >= 512 * 1024 || done {
                on_progress(downloaded, total);
                last_reported = downloaded;
            }
        }
        if paused_reported {
            on_paused(false);
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await.ok();
        on_progress(downloaded, total);
        Ok(downloaded)
    }
}

/// Small helper to keep the download loop readable.
struct DownloadedWrite;

impl DownloadedWrite {
    async fn write(file: &mut tokio::fs::File, chunk: &[u8]) -> std::io::Result<()> {
        tokio::io::AsyncWriteExt::write_all(file, chunk).await
    }
}

async fn read_body_limited(
    response: reqwest::Response,
    max_bytes: usize,
    url: &str,
) -> AppResult<Vec<u8>> {
    if let Some(length) = response.content_length() {
        if length > max_bytes as u64 {
            return Err(AppError::with_detail(
                ErrorCode::DownloadTooLarge,
                format!("{url} is {length} bytes, limit is {max_bytes}"),
            ));
        }
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| AppError::with_detail(ErrorCode::HttpFailed, err.to_string()))?;
        if body.len() + chunk.len() > max_bytes {
            return Err(AppError::with_detail(
                ErrorCode::DownloadTooLarge,
                format!("{url} exceeds the {max_bytes} byte limit"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Extra request headers for downloads. AMD's download CDN redirects requests to a
/// "Download-Incomplete" FAQ page unless a same-site `Referer` is sent.
#[derive(Debug, Clone, Copy, Default)]
pub struct DownloadHeaders<'a> {
    pub user_agent: Option<&'a str>,
    pub referer: Option<&'a str>,
}

/// True for HTML responses, which are never valid installer downloads.
pub fn is_html_content_type(content_type: &str) -> bool {
    content_type
        .trim()
        .to_ascii_lowercase()
        .starts_with("text/html")
}

/// Maps an HTTP status to a coarse error code.
pub fn status_is_not_found(status: u16) -> bool {
    status == StatusCode::NOT_FOUND.as_u16()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_uses_exponential_backoff_and_retry_after() {
        assert_eq!(retry_delay(1, None), Duration::from_millis(300));
        assert_eq!(retry_delay(2, None), Duration::from_millis(600));
        assert_eq!(retry_delay(3, None), Duration::from_millis(1200));
        // Retry-After is capped and 0 seconds is respected as "retry now".
        assert_eq!(retry_delay(1, Some(2)), Duration::from_secs(2));
        assert_eq!(retry_delay(1, Some(120)), Duration::from_secs(5));
        assert_eq!(retry_delay(1, Some(0)), Duration::from_secs(0));
    }

    #[test]
    fn retryable_statuses_are_transient_only() {
        assert!(status_is_retryable(429));
        assert!(status_is_retryable(500));
        assert!(status_is_retryable(503));
        assert!(status_is_retryable(408));
        assert!(!status_is_retryable(400));
        assert!(!status_is_retryable(404));
        assert!(!status_is_retryable(200));
        assert!(!status_is_retryable(304));
    }

    #[test]
    fn cache_keys_are_stable_and_distinct_per_url() {
        let a = cache_key("https://example.com/a");
        let b = cache_key("https://example.com/b");
        assert_eq!(a, cache_key("https://example.com/a"));
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn cached_bodies_round_trip_and_respect_url() {
        let dir = std::env::temp_dir().join(format!(
            "drivyn-http-cache-test-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let key = cache_key("https://example.com/data");
        let meta = CacheMeta {
            url: "https://example.com/data".into(),
            etag: Some("\"abc\"".into()),
            last_modified: None,
            fetched_at: 123,
        };
        write_cached(&dir, &key, &meta, b"payload");
        let entry = read_cached(&dir, &key).expect("cached entry");
        assert_eq!(entry.meta.url, "https://example.com/data");
        assert_eq!(entry.meta.etag.as_deref(), Some("\"abc\""));
        assert_eq!(entry.body, b"payload");
        assert!(read_cached(&dir, &cache_key("https://example.com/other")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn allowlist_matches_exact_hosts_and_subdomains() {
        let allow = [
            "*.nvidia.com",
            "gfwsl.geforce.com",
            "downloadmirror.intel.com",
        ];
        assert!(host_allowed("us.download.nvidia.com", &allow));
        assert!(host_allowed("nvidia.com", &allow));
        assert!(host_allowed("gfwsl.geforce.com", &allow));
        assert!(host_allowed("downloadmirror.intel.com", &allow));
        assert!(host_allowed("DOWNLOADMIRROR.INTEL.COM", &allow));
    }

    #[test]
    fn allowlist_rejects_lookalike_hosts() {
        let allow = ["*.nvidia.com", "drivers.amd.com"];
        assert!(!host_allowed("evilnvidia.com", &allow));
        assert!(!host_allowed("nvidia.com.evil.example", &allow));
        assert!(!host_allowed("download.nvidia.com.evil.example", &allow));
        assert!(!host_allowed("drivers.amd.com.evil.example", &allow));
        assert!(!host_allowed("www.amd.com", &allow));
        assert!(!host_allowed("", &allow));
    }

    #[test]
    fn html_responses_are_detected_as_non_installers() {
        assert!(is_html_content_type("text/html"));
        assert!(is_html_content_type("Text/HTML; charset=utf-8"));
        assert!(!is_html_content_type("application/octet-stream"));
        assert!(!is_html_content_type("application/x-msdownload"));
        assert!(!is_html_content_type(""));
    }

    #[test]
    fn browser_links_are_restricted_to_allowed_hosts() {
        let allow = |raw: &str| {
            let url = Url::parse(raw).unwrap();
            url.scheme() == "https" && host_allowed(url.host_str().unwrap(), ALLOWED_OPEN_HOSTS)
        };
        assert!(allow("https://www.nvidia.com/en-us/drivers/details/123/"));
        assert!(allow(
            "https://www.amd.com/en/support/download/drivers.html"
        ));
        assert!(allow(
            "https://www.intel.com/content/www/us/en/download/934965/"
        ));
        assert!(allow(
            "https://github.com/korovagg/drivyn/releases/tag/v0.1.0"
        ));
        assert!(!allow("https://example.com/"));
        assert!(!allow("http://www.nvidia.com/"));
        assert!(!allow("javascript:alert(1)"));
    }

    #[tokio::test]
    async fn form_posts_require_https_and_an_allowlisted_host() {
        let http = Http::new().unwrap();
        let allow = ["www.catalog.update.microsoft.com"];
        let form = [("updateIDs", "[]")];
        for url in [
            "http://www.catalog.update.microsoft.com/DownloadDialog.aspx",
            "https://example.com/DownloadDialog.aspx",
            "not a url",
        ] {
            let err = http
                .post_form_bytes(url, &allow, 1024, &form, None)
                .await
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::UrlNotAllowed, "{url}");
        }
    }

    #[test]
    fn validate_url_requires_https_and_allowlisted_host() {
        let allow = ["*.amd.com"];
        assert!(validate_url(
            &Url::parse("https://www.amd.com/en/support").unwrap(),
            &allow
        )
        .is_ok());
        assert_eq!(
            validate_url(
                &Url::parse("http://www.amd.com/en/support").unwrap(),
                &allow
            )
            .unwrap_err()
            .code,
            ErrorCode::UrlNotAllowed
        );
        assert_eq!(
            validate_url(&Url::parse("https://example.com/file.exe").unwrap(), &allow)
                .unwrap_err()
                .code,
            ErrorCode::UrlNotAllowed
        );
    }
}
