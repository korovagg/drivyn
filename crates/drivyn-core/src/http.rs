//! HTTP client for vendor metadata and installer downloads.
//!
//! Security rules: https only, every host (including each redirect hop) must be in the
//! caller's allowlist, responses are size-limited, and a User-Agent identifies Drivyn.

use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{CONTENT_TYPE, LOCATION, REFERER};
use reqwest::StatusCode;
use url::Url;

use crate::errors::{AppError, AppResult, ErrorCode};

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
}

impl Http {
    pub fn new() -> AppResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| AppError::with_detail(ErrorCode::HttpFailed, err.to_string()))?;
        Ok(Self { client })
    }

    async fn get_following(
        &self,
        url: &str,
        allow: &[&str],
        timeout: Option<Duration>,
        user_agent: Option<&str>,
        referer: Option<&str>,
    ) -> AppResult<reqwest::Response> {
        let mut current = Url::parse(url).map_err(|err| {
            AppError::with_detail(
                ErrorCode::UrlNotAllowed,
                format!("invalid URL {url}: {err}"),
            )
        })?;
        for _ in 0..=MAX_REDIRECTS {
            validate_url(&current, allow)?;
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
            let response = request.send().await.map_err(|err| {
                AppError::with_detail(ErrorCode::HttpFailed, format!("{current}: {err}"))
            })?;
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
            .get_following(url, allow, None, user_agent, None)
            .await?;
        read_body_limited(response, max_bytes, url).await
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
    pub async fn download_to_file(
        &self,
        url: &str,
        allow: &[&str],
        dest: &Path,
        headers: DownloadHeaders<'_>,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> AppResult<u64> {
        let response = self
            .get_following(
                url,
                allow,
                Some(DOWNLOAD_TIMEOUT),
                headers.user_agent,
                headers.referer,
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
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|err| AppError::with_detail(ErrorCode::DownloadFailed, err.to_string()))?;
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                .await
                .map_err(|err| AppError::with_detail(ErrorCode::DownloadFailed, err.to_string()))?;
            downloaded += chunk.len() as u64;
            let done = total.map(|t| downloaded >= t).unwrap_or(false);
            if downloaded - last_reported >= 512 * 1024 || done {
                on_progress(downloaded, total);
                last_reported = downloaded;
            }
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await.ok();
        on_progress(downloaded, total);
        Ok(downloaded)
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
