//! Blocking Miniflux 2.3.6 API client.
//!
//! This module is the only place in the Fokus client that talks to Miniflux.
//! It implements the calls listed in `docs/07-API-Spec.md` with a small,
//! explicit public surface for the controller layer. The API surface mirrors
//! the Miniflux 2.3.6 handlers:
//!
//! - `/v1/me`, `/v1/feeds`, `/v1/feeds/counters`, `/v1/categories`
//! - `/v1/entries`, `/v1/feeds/{id}/entries`, `/v1/entries/{id}`
//! - `PUT /v1/entries` for read state and starred state
//! - feed/category CRUD, single feed refresh, OPML export/import
//! - `/v1/feeds/{id}/icon` (2.3.6 returns a JSON envelope containing a
//!   `mime;base64,...` data string; see [`MinifluxClient::feed_icon`])
//!
//! # Security boundaries
//!
//! - The API token is sent only in the `X-Auth-Token` header and only to
//!   `base_url + /v1/...`. It is never put in a URL, an error message, or a
//!   `Debug` representation (see [`MinifluxClient`]'s manual `Debug` impl).
//! - Automatic redirects are disabled (`reqwest::redirect::Policy::none()`),
//!   so the token can never be forwarded to another origin or downgraded to
//!   plain HTTP by a 3xx response. Redirect responses become
//!   [`MinifluxError::Http`] errors with `is_redirect() == true`.
//! - Upstream feed credentials (`cookie`, `username`, `password`) are not
//!   declared in the shared DTOs and are dropped during deserialization.
//!   Only the safe feed fields in [`crate::model::Feed`] are retained.
//! - `http://` base URLs are accepted so local mock servers can be used in
//!   tests. The connection layer is responsible for requiring `https://` for
//!   real servers; [`MinifluxClient::is_https`] and
//!   [`MinifluxClient::base_url`] are provided for that check.
//!
//! # Android TLS note
//!
//! The client sets `tls_certs_only` with the Mozilla root store bundled by
//! `webpki-root-certs`, so certificate verification uses rustls/webpki and
//! never touches the platform-verifier Android runtime component. This keeps
//! HTTPS working in the cargo-apk2 build without a Gradle/Kotlin dependency.
//! The trade-off is that only publicly trusted roots are accepted (a
//! self-signed or user-installed CA needs a local build with an extra root);
//! the production Miniflux certificate is a public Let's Encrypt IP
//! certificate, which chains to ISRG Root X1.
//!
//! # Error handling
//!
//! Every fallible call returns [`MinifluxError`]:
//!
//! - [`MinifluxError::Network`] with a [`NetworkErrorKind`] for transport
//!   failures (DNS, connect, timeout, TLS, certificate verification, ...).
//! - [`MinifluxError::Http`] for any non-2xx status, including the server's
//!   `{"error_message": "..."}` text when it is present.
//! - [`MinifluxError::InvalidResponse`] when a 2xx body cannot be parsed.
//! - [`MinifluxError::InvalidRequest`] when the request cannot be built from
//!   the local configuration or arguments (never a server response).
//!
//! No logging is performed here, and error messages never contain the token
//! or the configured endpoint URL.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use reqwest::{Certificate, Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;

pub use crate::model::Scope as EntryFilter;
use crate::model::{
    Category, CreateFeedResult, Enclosure, EntriesPage, Entry, Feed, FeedsCounters, ImportResult,
    User,
};

/// `User-Agent` sent with every request.
pub const USER_AGENT: &str = "Fokus/0.1.0";

const API_PREFIX: &str = "/v1/";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Read/sync/write calls (including one page of entries and feed/category CRUD).
const NORMAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Calls that make Miniflux do slow work: feed creation/refresh (server-side
/// fetch), OPML import/export.
const SLOW_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ERROR_MESSAGE_CHARS: usize = 512;
const MAX_ERROR_CHAIN_DEPTH: usize = 16;
const EXPORT_ACCEPT: &str = "application/xml, text/xml;q=0.9, */*;q=0.1";
const IMPORT_CONTENT_TYPE: &str = "text/xml; charset=utf-8";

/// Classification of a transport-level failure, with certificate failures
/// kept separate from generic connection and TLS errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkErrorKind {
    /// DNS resolution failed.
    Dns,
    /// The connection could not be established (refused, reset, unreachable,
    /// proxy failure, early EOF, ...).
    Connect,
    /// The configured Miniflux server's TLS certificate could not be verified
    /// (untrusted root, expired, revoked, wrong host name, invalid EKU, ...).
    Certificate,
    /// The TLS handshake failed for a non-certificate reason.
    Tls,
    /// The request (including connecting and reading the body) timed out.
    Timeout,
    /// Any other transport or response-body failure.
    Other,
}

impl fmt::Display for NetworkErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NetworkErrorKind::Dns => "dns",
            NetworkErrorKind::Connect => "connect",
            NetworkErrorKind::Certificate => "certificate",
            NetworkErrorKind::Tls => "tls",
            NetworkErrorKind::Timeout => "timeout",
            NetworkErrorKind::Other => "other",
        })
    }
}

/// Unified error type for every Miniflux request.
///
/// The token never appears in `Display`/`Debug` output. The error does not
/// retain the underlying `reqwest::Error`, so no request URL or headers leak
/// through it either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MinifluxError {
    /// Transport-level failure: DNS, connect, timeout, TLS, certificate, body.
    Network {
        kind: NetworkErrorKind,
        message: String,
    },
    /// The server answered with a non-2xx status. `message` holds the trimmed
    /// server `error_message` when the body had one, otherwise a safe fallback
    /// derived from the status code.
    Http { status: u16, message: String },
    /// A 2xx response body was missing, malformed, or not in the shape the
    /// endpoint promises.
    InvalidResponse(String),
    /// The request was rejected locally before any network I/O (invalid base
    /// URL, invalid token header, invalid argument combination, ...).
    InvalidRequest(String),
}

impl MinifluxError {
    /// HTTP status code, for [`MinifluxError::Http`] only.
    pub fn status(&self) -> Option<u16> {
        match self {
            MinifluxError::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Diagnostic message. For HTTP errors this is the server's
    /// `error_message` when available.
    pub fn message(&self) -> &str {
        match self {
            MinifluxError::Network { message, .. } => message,
            MinifluxError::Http { message, .. } => message,
            MinifluxError::InvalidResponse(message) => message,
            MinifluxError::InvalidRequest(message) => message,
        }
    }

    /// Transport kind, for [`MinifluxError::Network`] only.
    pub fn network_kind(&self) -> Option<NetworkErrorKind> {
        match self {
            MinifluxError::Network { kind, .. } => Some(*kind),
            _ => None,
        }
    }

    /// `401 Unauthorized`: the token is missing, invalid, or revoked.
    pub fn is_unauthorized(&self) -> bool {
        self.status() == Some(401)
    }

    /// `403 Forbidden`.
    pub fn is_forbidden(&self) -> bool {
        self.status() == Some(403)
    }

    /// `404 Not Found`.
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }

    /// `429 Too Many Requests` (usually from the reverse proxy).
    pub fn is_rate_limited(&self) -> bool {
        self.status() == Some(429)
    }

    /// A redirect answer (`301`, `302`, `303`, `307`, `308`). Redirects are
    /// never followed; inspect `status()` for the exact code.
    pub fn is_redirect(&self) -> bool {
        matches!(self.status(), Some(301 | 302 | 303 | 307 | 308))
    }

    /// Any 4xx answer.
    pub fn is_client_error(&self) -> bool {
        matches!(self.status(), Some(400..=499))
    }

    /// Any 5xx answer.
    pub fn is_server_error(&self) -> bool {
        matches!(self.status(), Some(500..=599))
    }

    /// True for any transport-level failure (including certificate and TLS
    /// failures).
    pub fn is_network_error(&self) -> bool {
        matches!(self, MinifluxError::Network { .. })
    }

    /// True when the server certificate could not be verified. Callers must
    /// stop and report a certificate problem rather than retrying.
    pub fn is_certificate_error(&self) -> bool {
        matches!(
            self,
            MinifluxError::Network {
                kind: NetworkErrorKind::Certificate,
                ..
            }
        )
    }

    /// True when the request timed out.
    pub fn is_timeout(&self) -> bool {
        matches!(
            self,
            MinifluxError::Network {
                kind: NetworkErrorKind::Timeout,
                ..
            }
        )
    }

    /// True for a malformed/unexpected 2xx response.
    pub fn is_invalid_response(&self) -> bool {
        matches!(self, MinifluxError::InvalidResponse(_))
    }

    /// True when the request was rejected locally before any network I/O.
    pub fn is_invalid_request(&self) -> bool {
        matches!(self, MinifluxError::InvalidRequest(_))
    }
}

impl fmt::Display for MinifluxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MinifluxError::Network { kind, message } => {
                write!(f, "network error ({kind}): {message}")
            }
            MinifluxError::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            MinifluxError::InvalidResponse(message) => write!(f, "invalid response: {message}"),
            MinifluxError::InvalidRequest(message) => write!(f, "invalid request: {message}"),
        }
    }
}

impl std::error::Error for MinifluxError {}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    connect: Duration,
    normal: Duration,
    slow: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: CONNECT_TIMEOUT,
            normal: NORMAL_TIMEOUT,
            slow: SLOW_TIMEOUT,
        }
    }
}

/// Blocking Miniflux API client.
///
/// Cheap to clone and safe to share across threads (`Clone + Send + Sync`).
/// Clones reuse the same underlying connection pool and default headers.
///
/// The token is held only inside the HTTP client's default headers; it is not
/// stored as a separate field and is never exposed by `Debug`.
#[derive(Clone)]
pub struct MinifluxClient {
    base_url: String,
    /// `Err` when the client could not be built (empty token, token with
    /// characters illegal in an HTTP header, TLS backend init failure). Every
    /// request returns that error; no retry or panic.
    http: Result<Client, MinifluxError>,
    timeouts: Timeouts,
}

impl fmt::Debug for MinifluxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MinifluxClient")
            .field("base_url", &self.debug_base_url())
            .field("token", &"<redacted>")
            .field("is_https", &self.is_https())
            .finish()
    }
}

impl MinifluxClient {
    /// Creates a client for `base_url` and an API token.
    ///
    /// `base_url` is trimmed of surrounding whitespace and trailing slashes; a
    /// trailing `/v1` is also removed so `/v1/...` is only ever appended once.
    /// A base path (for example `https://host/miniflux`) is preserved.
    ///
    /// `http://` is accepted for tests against a local mock server. The
    /// connection layer must enforce `https://` for real accounts.
    ///
    /// Construction never panics. Configuration problems (empty or illegal
    /// token, invalid base URL) are reported by the first request as
    /// [`MinifluxError::InvalidRequest`] without touching the network.
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::build(base_url, token, Timeouts::default())
    }

    fn build(
        base_url: impl Into<String>,
        token: impl Into<String>,
        timeouts: Timeouts,
    ) -> Self {
        let base_url = normalize_base_url(&base_url.into());
        let token = token.into();
        let http = build_http_client(&token, timeouts);
        Self {
            base_url,
            http,
            timeouts,
        }
    }

    #[cfg(test)]
    fn with_timeouts_for_tests(
        base_url: &str,
        token: &str,
        normal: Duration,
        slow: Duration,
    ) -> Self {
        Self::build(
            base_url,
            token,
            Timeouts {
                connect: Duration::from_secs(2),
                normal,
                slow,
            },
        )
    }

    /// Normalized base URL (no trailing slash, no trailing `/v1`, no
    /// credentials, query, or fragment when valid).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Whether the configured base URL uses HTTPS. Returns `false` for an
    /// invalid or `http://` base URL. The connection layer can use this to
    /// refuse plain HTTP before calling any API method.
    pub fn is_https(&self) -> bool {
        Url::parse(&self.base_url)
            .map(|url| url.scheme() == "https")
            .unwrap_or(false)
    }

    /// Base URL for `Debug` output with any embedded credentials removed.
    /// Userinfo is rejected before any request is sent, but a client built
    /// with such a URL must still not print it.
    fn debug_base_url(&self) -> String {
        match Url::parse(&self.base_url) {
            Ok(mut url) if !url.username().is_empty() || url.password().is_some() => {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url.to_string()
            }
            _ => self.base_url.clone(),
        }
    }

    // ------------------------------------------------------------------
    // Account and read-only endpoints
    // ------------------------------------------------------------------

    /// `GET /v1/me`: the account that owns the token. Used to confirm a
    /// connection and to scope local data by `User::id`.
    pub fn me(&self) -> Result<User, MinifluxError> {
        self.get_json(Method::GET, "/v1/me", self.timeouts.normal)
    }

    /// `GET /v1/feeds`: all subscriptions. Only the safe fields declared in
    /// [`Feed`] are retained; upstream `cookie`/`username`/`password` are
    /// discarded at the serde boundary.
    pub fn feeds(&self) -> Result<Vec<Feed>, MinifluxError> {
        let feeds: Option<Vec<Feed>> =
            self.get_json(Method::GET, "/v1/feeds", self.timeouts.normal)?;
        Ok(feeds.unwrap_or_default())
    }

    /// `GET /v1/categories` (or `?counts=true`): categories, optionally with
    /// `feed_count` and `total_unread`.
    pub fn categories(&self, counts: bool) -> Result<Vec<Category>, MinifluxError> {
        let path = if counts {
            "/v1/categories?counts=true"
        } else {
            "/v1/categories"
        };
        let categories: Option<Vec<Category>> =
            self.get_json(Method::GET, path, self.timeouts.normal)?;
        Ok(categories.unwrap_or_default())
    }

    /// Entries for a scope, newest first (Miniflux default order), one page
    /// at a time.
    ///
    /// - [`EntryFilter::All`] → `GET /v1/entries?limit=..&offset=..`
    ///   (no `status` filter: read and unread are mixed, as required by the
    ///   home list)
    /// - [`EntryFilter::Feed`] → `GET /v1/feeds/{id}/entries?limit=..&offset=..`
    /// - [`EntryFilter::Starred`] → `GET /v1/entries?starred=true&limit=..&offset=..`
    ///   (read and unread starred entries)
    ///
    /// [`EntryFilter`] is a re-export of [`crate::model::Scope`], so either
    /// name works. `limit` and `offset` are passed through unchanged; the
    /// Miniflux 2.3.6 limit is `0..=1000` and larger values are rejected by
    /// the server with 400.
    pub fn entries(
        &self,
        filter: impl Borrow<EntryFilter>,
        limit: u32,
        offset: u32,
    ) -> Result<EntriesPage, MinifluxError> {
        let path = entries_path(filter.borrow(), limit, offset);
        let page: EntriesPageWire = self.get_json(Method::GET, &path, self.timeouts.normal)?;
        Ok(page.into_page())
    }

    /// `GET /v1/entries/{id}`: a single entry, including its content.
    pub fn entry(&self, id: i64) -> Result<Entry, MinifluxError> {
        let path = format!("/v1/entries/{id}");
        let wire: EntryWire = self.get_json(Method::GET, &path, self.timeouts.normal)?;
        Ok(wire.into_entry())
    }

    /// `GET /v1/feeds/counters`: per-feed `reads` and `unreads` maps.
    pub fn feed_counters(&self) -> Result<FeedsCounters, MinifluxError> {
        let wire: FeedsCountersWire =
            self.get_json(Method::GET, "/v1/feeds/counters", self.timeouts.normal)?;
        Ok(FeedsCounters {
            reads: wire.reads.unwrap_or_default(),
            unreads: wire.unreads.unwrap_or_default(),
        })
    }

    // ------------------------------------------------------------------
    // Entry state writes
    // ------------------------------------------------------------------

    /// Marks entries as read: `PUT /v1/entries` with exactly
    /// `{"entry_ids":[...],"status":"read"}`. The server replies 204.
    ///
    /// An empty slice is a no-op and sends no request (the server rejects an
    /// empty `entry_ids` list with 400). The call is idempotent; retrying is
    /// safe.
    pub fn mark_read(&self, entry_ids: &[i64]) -> Result<(), MinifluxError> {
        if entry_ids.is_empty() {
            return Ok(());
        }
        let body = ReadUpdateBody {
            entry_ids,
            status: "read",
        };
        self.send_json_no_content(
            Method::PUT,
            "/v1/entries",
            &body,
            self.timeouts.normal,
        )
    }

    /// Sets the starred flag to an explicit target value:
    /// `PUT /v1/entries` with `{"entry_ids":[...],"starred":true|false}`.
    /// `false` is serialized explicitly; the field is never omitted. Only the
    /// `starred` field is sent (no `status`), so retries cannot flip the flag.
    ///
    /// An empty slice is a no-op and sends no request.
    pub fn set_starred(&self, entry_ids: &[i64], starred: bool) -> Result<(), MinifluxError> {
        if entry_ids.is_empty() {
            return Ok(());
        }
        let body = StarredUpdateBody {
            entry_ids,
            starred,
        };
        self.send_json_no_content(
            Method::PUT,
            "/v1/entries",
            &body,
            self.timeouts.normal,
        )
    }

    // ------------------------------------------------------------------
    // Feed management
    // ------------------------------------------------------------------

    /// `POST /v1/feeds`: subscribes to `feed_url`, optionally in
    /// `category_id` (`None` lets Miniflux pick its first category).
    ///
    /// Miniflux fetches the feed synchronously inside this request, so the
    /// call uses the 60 s slow timeout. Duplicate/invalid URLs return 400;
    /// fetch/parse failures return 500.
    pub fn create_feed(
        &self,
        feed_url: &str,
        category_id: Option<i64>,
    ) -> Result<CreateFeedResult, MinifluxError> {
        let body = CreateFeedBody {
            feed_url,
            category_id,
        };
        self.send_json(Method::POST, "/v1/feeds", &body, self.timeouts.slow)
    }

    /// `PUT /v1/feeds/{id}`: partial update of `title` and/or `category_id`.
    /// Only the provided fields are serialized; `None` leaves a field
    /// untouched. At least one field must be provided (a `{}` body would make
    /// Miniflux reset the feed's error counter as a side effect), otherwise
    /// [`MinifluxError::InvalidRequest`] is returned without a request.
    /// Returns the full updated [`Feed`] from the 201 response.
    pub fn update_feed(
        &self,
        id: i64,
        title: Option<&str>,
        category_id: Option<i64>,
    ) -> Result<Feed, MinifluxError> {
        if title.is_none() && category_id.is_none() {
            return Err(MinifluxError::InvalidRequest(
                "update_feed requires a title or a category_id".into(),
            ));
        }
        let body = UpdateFeedBody { title, category_id };
        let path = format!("/v1/feeds/{id}");
        self.send_json(Method::PUT, &path, &body, self.timeouts.normal)
    }

    /// `DELETE /v1/feeds/{id}`: removes the feed and, on the server,
    /// cascades to its entries and enclosures (including starred ones).
    pub fn delete_feed(&self, id: i64) -> Result<(), MinifluxError> {
        let path = format!("/v1/feeds/{id}");
        self.send_no_content(Method::DELETE, &path, self.timeouts.normal)
    }

    /// `PUT /v1/feeds/{id}/refresh`: asks Miniflux to fetch this feed now,
    /// synchronously. `force = true` adds `?force=true`, which bypasses the
    /// HTTP cache and reprocesses stored entries. Uses the 60 s slow timeout;
    /// a fetch/parse failure is reported as 500 and success as 204.
    pub fn refresh_feed(&self, id: i64, force: bool) -> Result<(), MinifluxError> {
        let path = if force {
            format!("/v1/feeds/{id}/refresh?force=true")
        } else {
            format!("/v1/feeds/{id}/refresh")
        };
        self.send_no_content(Method::PUT, &path, self.timeouts.slow)
    }

    // ------------------------------------------------------------------
    // Category management
    // ------------------------------------------------------------------

    /// `POST /v1/categories` with `{"title":"..."}`. Returns the new category.
    pub fn create_category(&self, title: &str) -> Result<Category, MinifluxError> {
        let body = CategoryTitleBody { title };
        self.send_json(Method::POST, "/v1/categories", &body, self.timeouts.normal)
    }

    /// `PUT /v1/categories/{id}` with `{"title":"..."}`. Returns the updated
    /// category. Only `title` is sent; other category settings are untouched.
    pub fn update_category(&self, id: i64, title: &str) -> Result<Category, MinifluxError> {
        let body = CategoryTitleBody { title };
        let path = format!("/v1/categories/{id}");
        self.send_json(Method::PUT, &path, &body, self.timeouts.normal)
    }

    /// `DELETE /v1/categories/{id}`. On Miniflux 2.3.6 this cascades to the
    /// category's feeds and entries; callers must only delete empty
    /// categories (and keep at least one category).
    pub fn delete_category(&self, id: i64) -> Result<(), MinifluxError> {
        let path = format!("/v1/categories/{id}");
        self.send_no_content(Method::DELETE, &path, self.timeouts.normal)
    }

    // ------------------------------------------------------------------
    // OPML
    // ------------------------------------------------------------------

    /// `GET /v1/export`: returns the raw OPML 2.0 XML document as text. Uses
    /// the 60 s slow timeout. A 2xx body that is empty or does not start like
    /// XML/OPML (for example an HTML proxy page) becomes
    /// [`MinifluxError::InvalidResponse`].
    pub fn export_opml(&self) -> Result<String, MinifluxError> {
        let builder = self
            .request(Method::GET, "/v1/export", self.timeouts.slow)?
            .header(ACCEPT, EXPORT_ACCEPT);
        let response = self.send(builder)?;
        let response = ensure_success(response)?;
        let text = response
            .text()
            .map_err(|error| classify_reqwest_error(&error))?;
        ensure_opml_document(&text)?;
        Ok(text)
    }

    /// `POST /v1/import`: sends `xml` as the raw request body (not JSON and not
    /// multipart) with `Content-Type: text/xml; charset=utf-8`.
    ///
    /// Miniflux 2.3.6 replies 201 with `{"message":"Feeds imported
    /// successfully"}`; an existing `feed_url` is skipped; existing categories
    /// are reused by title and new ones created; the import is not
    /// transactional. Uses the 60 s slow timeout. The body bytes are sent
    /// exactly as provided.
    pub fn import_opml(&self, xml: &str) -> Result<ImportResult, MinifluxError> {
        let builder = self
            .request(Method::POST, "/v1/import", self.timeouts.slow)?
            .header(CONTENT_TYPE, IMPORT_CONTENT_TYPE)
            .body(xml.to_owned());
        let response = self.send(builder)?;
        let response = ensure_success(response)?;
        parse_json_response(response, "POST /v1/import")
    }

    // ------------------------------------------------------------------
    // Feed icon
    // ------------------------------------------------------------------

    /// `GET /v1/feeds/{id}/icon` with the API token: returns the icon bytes.
    ///
    /// Miniflux 2.3.6 does not return raw image bytes from this endpoint. Its
    /// handler responds with JSON:
    ///
    /// ```json
    /// {"id": 1, "mime_type": "image/png", "data": "image/png;base64,iVBOR..."}
    /// ```
    ///
    /// where `data` is `mime_type + ";base64," + base64` (no `data:` prefix)
    /// because the server calls `Icon.DataURL()`. This method decodes that
    /// string to raw bytes. It also accepts a `data:image/...;base64,...`
    /// prefix and, defensively, a response that is already an `image/*` body
    /// (for proxies or future server versions that serve bytes directly).
    ///
    /// A missing icon is a 404 ([`MinifluxError::Http`]); malformed/empty icon
    /// data is [`MinifluxError::InvalidResponse`]. The raw icon download is
    /// authenticated only to the configured Miniflux server; displaying or
    /// fetching third-party image URLs must use the separate unauthenticated
    /// channel, not this method.
    pub fn feed_icon(&self, feed_id: i64) -> Result<Vec<u8>, MinifluxError> {
        let path = format!("/v1/feeds/{feed_id}/icon");
        let response = self.send(self.request(Method::GET, &path, self.timeouts.normal)?)?;
        let response = ensure_success(response)?;
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let bytes = response
            .bytes()
            .map_err(|error| classify_reqwest_error(&error))?;
        if bytes.is_empty() {
            return Err(MinifluxError::InvalidResponse(format!(
                "empty response body from GET {path}"
            )));
        }
        let looks_like_json = bytes
            .iter()
            .find(|byte| !byte.is_ascii_whitespace())
            .map(|byte| *byte == b'{')
            .unwrap_or(false);
        // Defensive fallback: some proxies/deployments might serve the image
        // directly instead of Miniflux's JSON envelope.
        if content_type.starts_with("image/") && !looks_like_json {
            return Ok(bytes.to_vec());
        }
        let icon: FeedIconWire = serde_json::from_slice(&bytes).map_err(|error| {
            MinifluxError::InvalidResponse(format!("invalid JSON from GET {path}: {error}"))
        })?;
        decode_feed_icon_data(&icon.data)
    }

    // ------------------------------------------------------------------
    // Internals
    // ------------------------------------------------------------------

    fn http(&self) -> Result<&Client, MinifluxError> {
        self.http.as_ref().map_err(|error| error.clone())
    }

    /// Validates the base URL and rejects query/fragment/credentials so the
    /// token can only ever go to the configured origin.
    fn parsed_base(&self) -> Result<Url, MinifluxError> {
        let parsed = Url::parse(&self.base_url).map_err(|_| {
            MinifluxError::InvalidRequest("base URL is not a valid absolute URL".into())
        })?;
        match parsed.scheme() {
            "http" | "https" => {}
            _ => {
                return Err(MinifluxError::InvalidRequest(
                    "base URL must use the http or https scheme".into(),
                ));
            }
        }
        if parsed.host_str().map(str::is_empty).unwrap_or(true) {
            return Err(MinifluxError::InvalidRequest(
                "base URL must include a host".into(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(MinifluxError::InvalidRequest(
                "base URL must not include credentials".into(),
            ));
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(MinifluxError::InvalidRequest(
                "base URL must not contain a query string or fragment".into(),
            ));
        }
        Ok(parsed)
    }

    /// Builds a request for `base_url + path`, where `path` must be a `/v1/`
    /// path. The final URL is checked to have the same origin as the base URL.
    fn request(
        &self,
        method: Method,
        path: &str,
        timeout: Duration,
    ) -> Result<RequestBuilder, MinifluxError> {
        let client = self.http()?;
        let base = self.parsed_base()?;
        if !path.starts_with(API_PREFIX)
            || path.contains("..")
            || path.contains('#')
            || path.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(MinifluxError::InvalidRequest(
                "refusing to send a request outside the Miniflux /v1 API".into(),
            ));
        }
        let url = Url::parse(&format!("{}{}", self.base_url, path)).map_err(|_| {
            MinifluxError::InvalidRequest("could not construct the request URL".into())
        })?;
        if url.scheme() != base.scheme()
            || url.host_str() != base.host_str()
            || url.port_or_known_default() != base.port_or_known_default()
        {
            return Err(MinifluxError::InvalidRequest(
                "refusing to send a request to a different origin than the configured base URL"
                    .into(),
            ));
        }
        Ok(client.request(method, url).timeout(timeout))
    }

    fn send(&self, builder: RequestBuilder) -> Result<Response, MinifluxError> {
        builder
            .send()
            .map_err(|error| classify_reqwest_error(&error))
    }

    fn get_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        timeout: Duration,
    ) -> Result<T, MinifluxError> {
        let context = format!("{} {}", method.as_str(), path);
        let response = self.send(self.request(method, path, timeout)?)?;
        let response = ensure_success(response)?;
        parse_json_response(response, &context)
    }

    fn send_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &B,
        timeout: Duration,
    ) -> Result<T, MinifluxError> {
        let context = format!("{} {}", method.as_str(), path);
        let builder = self.request(method, path, timeout)?.json(body);
        let response = self.send(builder)?;
        let response = ensure_success(response)?;
        parse_json_response(response, &context)
    }

    fn send_json_no_content<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: &B,
        timeout: Duration,
    ) -> Result<(), MinifluxError> {
        let builder = self.request(method, path, timeout)?.json(body);
        let response = self.send(builder)?;
        ensure_success(response).map(|_| ())
    }

    fn send_no_content(
        &self,
        method: Method,
        path: &str,
        timeout: Duration,
    ) -> Result<(), MinifluxError> {
        let builder = self.request(method, path, timeout)?;
        let response = self.send(builder)?;
        ensure_success(response).map(|_| ())
    }
}

// ----------------------------------------------------------------------
// Request bodies
// ----------------------------------------------------------------------

#[derive(Serialize)]
struct ReadUpdateBody<'a> {
    entry_ids: &'a [i64],
    status: &'static str,
}

#[derive(Serialize)]
struct StarredUpdateBody<'a> {
    entry_ids: &'a [i64],
    starred: bool,
}

#[derive(Serialize)]
struct CreateFeedBody<'a> {
    feed_url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    category_id: Option<i64>,
}

#[derive(Serialize)]
struct UpdateFeedBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category_id: Option<i64>,
}

#[derive(Serialize)]
struct CategoryTitleBody<'a> {
    title: &'a str,
}

// ----------------------------------------------------------------------
// Wire shapes
// ----------------------------------------------------------------------

/// Miniflux 2.3.6 returns `enclosures` (an array) on entries, while
/// [`crate::model::Entry`] currently has a single `enclosure` field. This
/// wire type accepts both the 2.3.6 array and a legacy singular field so the
/// shared model does not need to change. Only the first enclosure is kept
/// until the model grows a list.
#[derive(Debug, Deserialize)]
struct EntryWire {
    id: i64,
    #[serde(default)]
    feed_id: i64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    changed_at: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    starred: bool,
    #[serde(default)]
    reading_time: i64,
    #[serde(default)]
    enclosure: Option<Enclosure>,
    #[serde(default)]
    enclosures: Option<Vec<Enclosure>>,
    #[serde(default)]
    feed: Option<Feed>,
}

impl EntryWire {
    fn into_entry(self) -> Entry {
        let enclosure = self
            .enclosure
            .or_else(|| self.enclosures.and_then(|list| list.into_iter().next()));
        Entry {
            id: self.id,
            feed_id: self.feed_id,
            status: self.status,
            title: self.title,
            url: self.url,
            published_at: self.published_at,
            created_at: self.created_at,
            changed_at: self.changed_at,
            content: self.content,
            author: self.author,
            starred: self.starred,
            reading_time: self.reading_time,
            enclosure,
            feed: self.feed,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct EntriesPageWire {
    #[serde(default)]
    total: i64,
    #[serde(default)]
    entries: Option<Vec<EntryWire>>,
}

impl EntriesPageWire {
    fn into_page(self) -> EntriesPage {
        EntriesPage {
            total: self.total,
            entries: self
                .entries
                .unwrap_or_default()
                .into_iter()
                .map(EntryWire::into_entry)
                .collect(),
        }
    }
}

/// Wire shape for `/v1/feeds/counters`; Go marshals nil maps as `null`, so the
/// maps are optional here and normalized to empty maps for the shared DTO.
#[derive(Debug, Deserialize, Default)]
struct FeedsCountersWire {
    #[serde(default)]
    reads: Option<HashMap<String, i64>>,
    #[serde(default)]
    unreads: Option<HashMap<String, i64>>,
}

#[derive(Debug, Deserialize)]
struct FeedIconWire {
    #[serde(default)]
    data: String,
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error_message: String,
}

// ----------------------------------------------------------------------
// Free helpers: URL, response, errors
// ----------------------------------------------------------------------

fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut base = trimmed.trim_end_matches('/');
    // The documented base address is the server root, but tolerate a pasted
    // base that already ends in /v1 so the API path is only appended once.
    if let Some(stripped) = base.strip_suffix("/v1") {
        base = stripped.trim_end_matches('/');
    }
    base.to_string()
}

fn entries_path(filter: &EntryFilter, limit: u32, offset: u32) -> String {
    match filter {
        EntryFilter::All => format!("/v1/entries?limit={limit}&offset={offset}"),
        EntryFilter::Feed(feed_id) => {
            format!("/v1/feeds/{feed_id}/entries?limit={limit}&offset={offset}")
        }
        EntryFilter::Starred => {
            format!("/v1/entries?starred=true&limit={limit}&offset={offset}")
        }
    }
}

fn build_http_client(token: &str, timeouts: Timeouts) -> Result<Client, MinifluxError> {
    if token.is_empty() {
        return Err(MinifluxError::InvalidRequest("API token is empty".into()));
    }
    let token_header = HeaderValue::from_str(token).map_err(|_| {
        MinifluxError::InvalidRequest(
            "API token contains characters that cannot be sent in an HTTP header".into(),
        )
    })?;
    let mut default_headers = HeaderMap::new();
    default_headers.insert(HeaderName::from_static("x-auth-token"), token_header);
    default_headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    // Validate the server against Mozilla's root store instead of
    // rustls-platform-verifier. The latter needs an Android AAR/JNI runtime
    // that cargo-apk2 cannot package; the bundled roots keep HTTPS working
    // and are sufficient for the public Let's Encrypt certificate.
    let roots: Vec<Certificate> = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter_map(|der| Certificate::from_der(der.as_ref()).ok())
        .collect();
    if roots.is_empty() {
        return Err(MinifluxError::InvalidRequest(
            "could not load the built-in TLS root certificates".into(),
        ));
    }
    Client::builder()
        .user_agent(USER_AGENT)
        .default_headers(default_headers)
        // Never follow redirects: the token must not be forwarded to another
        // origin and an HTTPS base URL must not be downgraded by a 3xx.
        .redirect(Policy::none())
        .tls_certs_only(roots)
        .connect_timeout(timeouts.connect)
        .timeout(timeouts.normal)
        .build()
        .map_err(|_| MinifluxError::InvalidRequest("could not initialise the HTTP client".into()))
}

fn ensure_success(response: Response) -> Result<Response, MinifluxError> {
    let status = response.status();
    if status.is_success() {
        Ok(response)
    } else {
        Err(error_from_response(status, response))
    }
}

/// Turns a non-2xx response into [`MinifluxError::Http`], preferring the
/// server's JSON `error_message` and falling back to a safe status reason.
fn error_from_response(status: StatusCode, response: Response) -> MinifluxError {
    let body = response.text().unwrap_or_default();
    let message = parse_error_message(&body).unwrap_or_else(|| default_http_message(status.as_u16()));
    MinifluxError::Http {
        status: status.as_u16(),
        message,
    }
}

fn parse_error_message(body: &str) -> Option<String> {
    let envelope: ErrorEnvelope = serde_json::from_str(body).ok()?;
    let cleaned = sanitize_message_text(&envelope.error_message);
    if cleaned.is_empty() {
        None
    } else {
        Some(truncate_chars(&cleaned, MAX_ERROR_MESSAGE_CHARS))
    }
}

fn default_http_message(status: u16) -> String {
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        return "unexpected redirect (redirects are disabled)".to_string();
    }
    match StatusCode::from_u16(status)
        .ok()
        .and_then(|code| code.canonical_reason())
    {
        Some(reason) => reason.to_string(),
        None => format!("unexpected HTTP status {status}"),
    }
}

fn parse_json_response<T: DeserializeOwned>(
    response: Response,
    context: &str,
) -> Result<T, MinifluxError> {
    let bytes = response
        .bytes()
        .map_err(|error| classify_reqwest_error(&error))?;
    if bytes.is_empty() {
        return Err(MinifluxError::InvalidResponse(format!(
            "empty response body from {context}"
        )));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        MinifluxError::InvalidResponse(format!("invalid JSON from {context}: {error}"))
    })
}

fn ensure_opml_document(text: &str) -> Result<(), MinifluxError> {
    let body = text.trim_start_matches('\u{feff}').trim_start();
    if body.is_empty() {
        return Err(MinifluxError::InvalidResponse(
            "OPML export response was empty".into(),
        ));
    }
    // Miniflux 2.3.6 starts the export with the XML declaration followed by
    // <opml>. Reject obvious non-OPML 2xx bodies such as an HTML login page.
    let head: String = body.chars().take(64).collect::<String>().to_ascii_lowercase();
    if !(head.starts_with("<?xml") || head.starts_with("<opml")) {
        return Err(MinifluxError::InvalidResponse(
            "OPML export response was not an OPML/XML document".into(),
        ));
    }
    Ok(())
}

/// Decodes the `data` field of Miniflux's feed-icon JSON envelope.
///
/// 2.3.6 produces `image/png;base64,<base64>` (no `data:` prefix). A
/// `data:image/png;base64,<base64>` prefix and bare base64 are accepted too.
/// Whitespace inside the payload is ignored. The payload is never echoed in
/// error messages.
fn decode_feed_icon_data(data: &str) -> Result<Vec<u8>, MinifluxError> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Err(MinifluxError::InvalidResponse(
            "feed icon response contains no image data".into(),
        ));
    }
    let lowered = trimmed.to_ascii_lowercase();
    let payload = if let Some(index) = lowered.find(";base64,") {
        let start = index + ";base64,".len();
        &trimmed[start..]
    } else if lowered.starts_with("data:") {
        return Err(MinifluxError::InvalidResponse(
            "feed icon uses an unsupported data URL encoding".into(),
        ));
    } else {
        trimmed
    };
    let compact: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if compact.is_empty() {
        return Err(MinifluxError::InvalidResponse(
            "feed icon response contains no image data".into(),
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| {
            MinifluxError::InvalidResponse("feed icon data is not valid base64".into())
        })?;
    if bytes.is_empty() {
        return Err(MinifluxError::InvalidResponse(
            "feed icon data is empty".into(),
        ));
    }
    Ok(bytes)
}

fn sanitize_message_text(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("...");
    out
}

// ----------------------------------------------------------------------
// Transport error classification
// ----------------------------------------------------------------------

/// Markers that identify a server-certificate verification failure across
/// rustls, rustls-platform-verifier (Windows/Android), and certificate alerts.
const CERTIFICATE_ERROR_MARKERS: &[&str] = &[
    "certificate",
    "invalidcertificate",
    "certificateerror",
    "unknownissuer",
    "notvalidforname",
    "invalidpurpose",
    "x509",
    "webpki",
    "unknownca",
    "unknown ca",
    "badcertificate",
    "trust store",
    "native verifier",
];

/// Concatenated `Display | Debug` text of the error chain, lowercased.
///
/// The outermost `reqwest::Error` is skipped because its `Display`/`Debug`
/// only repeat the request URL; all classification decisions are made from
/// the underlying causes so a hostname or path can never confuse them.
fn error_chain_text(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = String::new();
    let mut current = Some(error);
    let mut depth = 0;
    while let Some(err) = current {
        let is_outer_reqwest = depth == 0 && err.downcast_ref::<reqwest::Error>().is_some();
        if !is_outer_reqwest {
            text.push_str(&format!("{err} | {err:?}\n"));
        }
        current = err.source();
        depth += 1;
        if depth >= MAX_ERROR_CHAIN_DEPTH {
            break;
        }
    }
    text.to_ascii_lowercase()
}

/// Heuristic used for [`MinifluxError::is_certificate_error`]. It is exposed
/// to tests through the module and covers rustls `InvalidCertificate`, platform
/// verifier failures, and certificate-related TLS alerts.
fn chain_is_certificate_error(error: &(dyn std::error::Error + 'static)) -> bool {
    let text = error_chain_text(error);
    CERTIFICATE_ERROR_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
}

fn chain_looks_like_tls(chain_text: &str) -> bool {
    ["tls", "rustls", "handshake", "ssl"]
        .iter()
        .any(|marker| chain_text.contains(marker))
}

/// Removes a trailing ` for url (...)` annotation from an error message so
/// transport errors never echo the configured endpoint.
fn strip_url_annotation(text: &str) -> String {
    let trimmed = text.trim();
    match trimmed.rfind(" for url (") {
        Some(index) => trimmed[..index].trim_end().to_string(),
        None => trimmed.to_string(),
    }
}

fn transport_detail(error: &(dyn std::error::Error + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut current = Some(error);
    let mut depth = 0;
    while let Some(err) = current {
        let text = strip_url_annotation(&err.to_string());
        if !text.is_empty() && parts.last().map(|last| last != &text).unwrap_or(true) {
            parts.push(text);
        }
        current = err.source();
        depth += 1;
        if depth >= MAX_ERROR_CHAIN_DEPTH {
            break;
        }
    }
    let detail = if parts.is_empty() {
        "request failed".to_string()
    } else {
        parts.join(": ")
    };
    truncate_chars(&sanitize_message_text(&detail), MAX_ERROR_MESSAGE_CHARS)
}

/// Maps a `reqwest` failure to [`MinifluxError`] without retaining or echoing
/// the request URL or headers.
fn classify_reqwest_error(error: &reqwest::Error) -> MinifluxError {
    let chain_text = error_chain_text(error);
    let detail = transport_detail(error);

    if chain_is_certificate_error(error) {
        let message = if chain_text.contains("certificate") {
            detail
        } else {
            format!("certificate verification failed: {detail}")
        };
        return MinifluxError::Network {
            kind: NetworkErrorKind::Certificate,
            message,
        };
    }
    if error.is_timeout() {
        let lower = detail.to_ascii_lowercase();
        let message = if lower.contains("timed out") || lower.contains("timeout") {
            detail
        } else {
            format!("request timed out: {detail}")
        };
        return MinifluxError::Network {
            kind: NetworkErrorKind::Timeout,
            message,
        };
    }
    if error.is_dns() {
        return MinifluxError::Network {
            kind: NetworkErrorKind::Dns,
            message: detail,
        };
    }
    if error.is_connect() {
        let kind = if chain_looks_like_tls(&chain_text) {
            NetworkErrorKind::Tls
        } else {
            NetworkErrorKind::Connect
        };
        return MinifluxError::Network {
            kind,
            message: detail,
        };
    }
    if error.is_builder() {
        return MinifluxError::InvalidRequest(format!("could not build request: {detail}"));
    }
    if error.is_decode() {
        return MinifluxError::InvalidResponse(format!("could not decode response: {detail}"));
    }
    if chain_looks_like_tls(&chain_text) {
        return MinifluxError::Network {
            kind: NetworkErrorKind::Tls,
            message: detail,
        };
    }
    MinifluxError::Network {
        kind: NetworkErrorKind::Other,
        message: detail,
    }
}

// ======================================================================
// Tests
// ======================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Scope;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    const TEST_TOKEN: &str = "test-token-do-not-log-7f3a9c";

    /// Serializes loopback binds. The refused-connection test drops a listener
    /// and connects immediately; holding this lock across that sequence stops
    /// another test's mock server from claiming the released ephemeral port.
    static BIND_LOCK: Mutex<()> = Mutex::new(());

    // ------------------------------------------------------------------
    // Minimal local HTTP mock server (loopback only, no external network)
    // ------------------------------------------------------------------

    #[derive(Debug, Clone)]
    struct MockRequest {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl MockRequest {
        fn header(&self, name: &str) -> Option<&str> {
            let wanted = name.to_ascii_lowercase();
            self.headers
                .iter()
                .find(|(key, _)| *key == wanted)
                .map(|(_, value)| value.as_str())
        }

        fn path(&self) -> &str {
            self.target.split('?').next().unwrap_or(&self.target)
        }

        fn query(&self) -> Vec<(String, String)> {
            match self.target.split_once('?') {
                Some((_, query)) => url::form_urlencoded::parse(query.as_bytes())
                    .into_owned()
                    .collect(),
                None => Vec::new(),
            }
        }

        fn query_value(&self, name: &str) -> Option<String> {
            self.query()
                .into_iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value)
        }

        fn body_text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }

        fn json_body(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).expect("request body should be valid JSON")
        }
    }

    #[derive(Debug, Clone, Default)]
    struct MockResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl MockResponse {
        fn new(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: Vec::new(),
            }
        }

        fn json(status: u16, body: &str) -> Self {
            Self {
                status,
                headers: vec![(
                    "Content-Type".to_string(),
                    "application/json".to_string(),
                )],
                body: body.as_bytes().to_vec(),
            }
        }

        fn text(status: u16, content_type: &str, body: &str) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".to_string(), content_type.to_string())],
                body: body.as_bytes().to_vec(),
            }
        }

        fn bytes(status: u16, content_type: &str, body: &[u8]) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".to_string(), content_type.to_string())],
                body: body.to_vec(),
            }
        }

        fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }
    }

    fn reason_phrase(status: u16) -> &'static str {
        match status {
            200 => "OK",
            201 => "Created",
            202 => "Accepted",
            204 => "No Content",
            301 => "Moved Permanently",
            302 => "Found",
            303 => "See Other",
            307 => "Temporary Redirect",
            308 => "Permanent Redirect",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            408 => "Request Timeout",
            409 => "Conflict",
            429 => "Too Many Requests",
            500 => "Internal Server Error",
            502 => "Bad Gateway",
            503 => "Service Unavailable",
            _ => "Unknown",
        }
    }

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn read_mock_request(stream: &mut TcpStream) -> Option<MockRequest> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 2048];
        let header_end;
        loop {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
                header_end = position;
                break;
            }
            if buffer.len() > 128 * 1024 {
                return None;
            }
        }
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let mut lines = head.split("\r\n");
        let request_line = lines.next()?;
        let mut parts = request_line.split_whitespace();
        let method = parts.next()?.to_string();
        let target = parts.next()?.to_string();
        let mut headers = Vec::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        let content_length = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = buffer[header_end + 4..].to_vec();
        while body.len() < content_length {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(content_length);
        Some(MockRequest {
            method,
            target,
            headers,
            body,
        })
    }

    fn write_mock_response(stream: &mut TcpStream, response: &MockResponse) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n",
            response.status,
            reason_phrase(response.status)
        );
        for (name, value) in &response.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        if response.status == 204 || response.status == 304 {
            head.push_str("Connection: close\r\n\r\n");
            stream.write_all(head.as_bytes())?;
            return stream.flush();
        }
        head.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            response.body.len()
        ));
        stream.write_all(head.as_bytes())?;
        stream.write_all(&response.body)?;
        stream.flush()
    }

    struct MockServer {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<MockRequest>>>,
        shutdown: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl MockServer {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
        {
            let listener = {
                let _guard = BIND_LOCK
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                TcpListener::bind(("127.0.0.1", 0)).expect("bind mock server")
            };
            let addr = listener.local_addr().expect("mock server address");
            listener
                .set_nonblocking(true)
                .expect("nonblocking mock listener");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let shutdown = Arc::new(AtomicBool::new(false));
            let thread_requests = Arc::clone(&requests);
            let thread_shutdown = Arc::clone(&shutdown);
            let join = thread::spawn(move || {
                let handler = Arc::new(handler);
                while !thread_shutdown.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // Accepted sockets can inherit nonblocking mode on
                            // Windows; force blocking reads so a request that is
                            // still in flight is never mistaken for EOF.
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let Some(request) = read_mock_request(&mut stream) else {
                                continue;
                            };
                            thread_requests
                                .lock()
                                .expect("request log poisoned")
                                .push(request.clone());
                            let response = handler(&request);
                            let _ = write_mock_response(&mut stream, &response);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                requests,
                shutdown,
                join: Some(join),
            }
        }

        fn start_with(responses: Vec<MockResponse>) -> Self {
            let queue = Arc::new(Mutex::new(responses.into_iter()));
            Self::start(move |_request| {
                queue
                    .lock()
                    .expect("response queue poisoned")
                    .next()
                    .unwrap_or_else(|| {
                        MockResponse::json(
                            500,
                            r#"{"error_message":"mock response queue exhausted"}"#,
                        )
                    })
            })
        }

        fn url(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn client(&self) -> MinifluxClient {
            MinifluxClient::new(self.url(), TEST_TOKEN)
        }

        fn requests(&self) -> Vec<MockRequest> {
            self.requests.lock().expect("request log poisoned").clone()
        }

        fn request_count(&self) -> usize {
            self.requests.lock().expect("request log poisoned").len()
        }

        fn only_request(&self) -> MockRequest {
            let requests = self.requests();
            assert_eq!(
                requests.len(),
                1,
                "expected exactly one request, got {}",
                requests.len()
            );
            requests.into_iter().next().expect("one request")
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn assert_auth_and_ua(request: &MockRequest) {
        assert_eq!(
            request.header("x-auth-token"),
            Some(TEST_TOKEN),
            "X-Auth-Token header"
        );
        assert_eq!(
            request.header("user-agent"),
            Some(USER_AGENT),
            "User-Agent header"
        );
        assert_eq!(USER_AGENT, "Fokus/0.1.0");
        assert!(
            request.header("authorization").is_none(),
            "must not send Authorization"
        );
        assert!(
            request.header("cookie").is_none(),
            "must not send cookies to Miniflux"
        );
        assert!(
            !request.target.contains(TEST_TOKEN),
            "token must never appear in the request target"
        );
        assert!(
            !request.target.to_ascii_lowercase().contains("token="),
            "token must never be sent as a query parameter"
        );
    }

    // ------------------------------------------------------------------
    // Construction, normalization, redaction, Send + Sync
    // ------------------------------------------------------------------

    fn assert_send_sync<T: Send + Sync + Clone + 'static>() {}

    #[test]
    fn client_is_send_sync_and_cloneable() {
        assert_send_sync::<MinifluxClient>();
        let client = MinifluxClient::new("https://203.0.113.10:8443/", TEST_TOKEN);
        let clone = client.clone();
        assert_eq!(clone.base_url(), client.base_url());
        assert!(clone.is_https());
    }

    #[test]
    fn base_url_normalization_handles_slashes_and_v1_suffix() {
        assert_eq!(
            normalize_base_url("https://203.0.113.10:8443/"),
            "https://203.0.113.10:8443"
        );
        assert_eq!(
            normalize_base_url("https://203.0.113.10:8443///"),
            "https://203.0.113.10:8443"
        );
        assert_eq!(
            normalize_base_url(" https://203.0.113.10:8443/v1/ "),
            "https://203.0.113.10:8443"
        );
        assert_eq!(
            normalize_base_url("https://example.test/miniflux/"),
            "https://example.test/miniflux"
        );
        assert_eq!(
            normalize_base_url("https://example.test/miniflux/v1/"),
            "https://example.test/miniflux"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn base_url_accessors_expose_https_state() {
        let secure = MinifluxClient::new("https://203.0.113.10:8443/", TEST_TOKEN);
        assert_eq!(secure.base_url(), "https://203.0.113.10:8443");
        assert!(secure.is_https());

        let local = MinifluxClient::new("http://127.0.0.1:8080/", TEST_TOKEN);
        assert_eq!(local.base_url(), "http://127.0.0.1:8080");
        assert!(!local.is_https());

        let invalid = MinifluxClient::new("not a url", TEST_TOKEN);
        assert!(!invalid.is_https());
    }

    #[test]
    fn debug_output_redacts_token() {
        let client = MinifluxClient::new("http://127.0.0.1:9/base/", TEST_TOKEN);
        let debug = format!("{client:?}");
        assert!(!debug.contains(TEST_TOKEN), "Debug leaked token: {debug}");
        assert!(debug.contains("<redacted>"), "Debug should mark redaction");
        assert!(debug.contains("http://127.0.0.1:9/base"));
    }

    #[test]
    fn debug_output_redacts_base_url_credentials() {
        let client = MinifluxClient::new("http://user:secret-pass@127.0.0.1:9/", TEST_TOKEN);
        let debug = format!("{client:?}");
        assert!(
            !debug.contains("secret-pass"),
            "Debug leaked base URL password: {debug}"
        );
        assert!(!debug.contains("user:"), "Debug leaked base URL userinfo: {debug}");
        assert!(!debug.contains(TEST_TOKEN), "Debug leaked token: {debug}");

        let error = client
            .me()
            .expect_err("credentials in base URL must be rejected");
        assert!(error.is_invalid_request(), "error={error:?}");
        assert!(!error.message().contains("secret-pass"));
        assert!(!format!("{error:?}").contains("secret-pass"));
    }

    #[test]
    fn base_url_with_trailing_slash_or_v1_is_normalized_before_request() {
        for suffix in ["/", "/v1/", "///"] {
            let server = MockServer::start_with(vec![MockResponse::json(
                200,
                r#"{"id":1,"username":"fokus"}"#,
            )]);
            let client = MinifluxClient::new(format!("{}{suffix}", server.url()), TEST_TOKEN);
            let user = client.me().expect("me should succeed");
            assert_eq!(user.id, 1);
            let request = server.only_request();
            assert_eq!(request.target, "/v1/me");
        }
    }

    #[test]
    fn invalid_token_headers_are_rejected_without_network_or_leak() {
        let server = MockServer::start_with(vec![MockResponse::json(200, r#"{"id":1}"#)]);
        for token in ["", "line1\nline2", "token with\r\ninjection", "密钥"] {
            let client = MinifluxClient::new(server.url(), token);
            let error = client.me().expect_err("invalid token must be rejected");
            assert!(error.is_invalid_request(), "token={token:?} error={error:?}");
            if !token.is_empty() {
                assert!(
                    !error.message().contains(token),
                    "error message leaked token: {}",
                    error.message()
                );
                assert!(
                    !format!("{error:?}").contains(token),
                    "Debug leaked token: {error:?}"
                );
            }
        }
        assert_eq!(
            server.request_count(),
            0,
            "invalid tokens must never reach the network"
        );
    }

    #[test]
    fn invalid_base_urls_are_rejected_without_network() {
        let cases = [
            ("not a url", "not a valid absolute URL"),
            ("", "not a valid absolute URL"),
            ("ftp://example.test", "must use the http or https scheme"),
            (
                "http://user:pass@127.0.0.1:9",
                "must not include credentials",
            ),
            (
                "https://example.test/base?x=1",
                "must not contain a query string or fragment",
            ),
            (
                "https://example.test/#frag",
                "must not contain a query string or fragment",
            ),
        ];
        for (base, expected) in cases {
            let client = MinifluxClient::new(base, TEST_TOKEN);
            let error = client.me().expect_err("invalid base URL must be rejected");
            assert!(
                error.is_invalid_request(),
                "base={base:?} error={error:?}"
            );
            assert!(
                error.message().contains(expected),
                "base={base:?} message={}",
                error.message()
            );
            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains(TEST_TOKEN), "error leaked token");
            assert!(!rendered.contains(base) || base.is_empty());
        }
    }

    #[test]
    fn request_builder_refuses_paths_outside_v1() {
        let server = MockServer::start_with(vec![]);
        let client = server.client();
        for path in ["/v2/me", "/me", "/v1/../v2/me", "/v1/me#frag", "/v1/me x"] {
            let error = client
                .request(Method::GET, path, Duration::from_secs(1))
                .expect_err("path outside /v1 must be rejected");
            assert!(error.is_invalid_request(), "path={path:?} error={error:?}");
        }
        assert_eq!(server.request_count(), 0);
    }

    // ------------------------------------------------------------------
    // Read-only endpoints
    // ------------------------------------------------------------------

    #[test]
    fn me_parses_user_and_sends_auth_headers() {
        let server = MockServer::start_with(vec![MockResponse::json(
            200,
            r#"{"id":7,"username":"fokus","is_admin":true,"theme":"light","language":"zh_CN"}"#,
        )]);
        let client = server.client();
        let user = client.me().expect("me should succeed");
        assert_eq!(
            user,
            User {
                id: 7,
                username: "fokus".to_string(),
                is_admin: true,
            }
        );
        let request = server.only_request();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/v1/me");
        assert_eq!(request.header("accept"), Some("application/json"));
        assert!(request.body.is_empty());
        assert_auth_and_ua(&request);
    }

    #[test]
    fn feeds_parse_and_discard_upstream_credentials() {
        let server = MockServer::start_with(vec![
            MockResponse::json(
                200,
                r#"[
                    {"id":7,"title":"Example Feed","site_url":"https://example.test","feed_url":"https://example.test/feed.xml","disabled":false,
                     "category":{"id":2,"title":"Tech","user_id":1,"hide_globally":false},
                     "cookie":"session=TOP-SECRET-COOKIE","username":"SECRET-UPSTREAM-USER","password":"SECRET-UPSTREAM-PASSWORD","user_id":1},
                    {"id":8,"title":"Disabled","feed_url":"https://example.test/other.xml","disabled":true,"category":null,
                     "cookie":"","username":"","password":""}
                ]"#,
            ),
            MockResponse::json(200, "null"),
        ]);
        let client = server.client();

        let feeds = client.feeds().expect("feeds should parse");
        assert_eq!(feeds.len(), 2);
        assert_eq!(feeds[0].id, 7);
        assert_eq!(feeds[0].title, "Example Feed");
        assert_eq!(feeds[0].site_url, "https://example.test");
        assert_eq!(feeds[0].feed_url, "https://example.test/feed.xml");
        assert!(!feeds[0].disabled);
        let category = feeds[0].category.as_ref().expect("category");
        assert_eq!(category.id, 2);
        assert_eq!(category.title, "Tech");
        assert_eq!(category.feed_count, None);
        assert_eq!(category.total_unread, None);
        assert!(feeds[1].disabled);
        assert!(feeds[1].category.is_none());

        let debug = format!("{feeds:?}");
        assert!(!debug.contains("TOP-SECRET-COOKIE"), "cookie leaked: {debug}");
        assert!(!debug.contains("SECRET-UPSTREAM-USER"), "username leaked: {debug}");
        assert!(!debug.contains("SECRET-UPSTREAM-PASSWORD"), "password leaked: {debug}");

        // Go marshals a nil slice as null; treat it as an empty feed list.
        let empty = client.feeds().expect("null feeds should be empty");
        assert!(empty.is_empty());

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "GET");
            assert_eq!(request.target, "/v1/feeds");
            assert_auth_and_ua(request);
        }
    }

    #[test]
    fn categories_send_counts_query_only_when_requested() {
        let server = MockServer::start(|request| match request.target.as_str() {
            "/v1/categories?counts=true" => MockResponse::json(
                200,
                r#"[{"id":1,"title":"All","feed_count":3,"total_unread":5},{"id":2,"title":"Empty","feed_count":0,"total_unread":0}]"#,
            ),
            "/v1/categories" => {
                MockResponse::json(200, r#"[{"id":1,"title":"All"},{"id":2,"title":"Empty"}]"#)
            }
            _ => MockResponse::json(404, r#"{"error_message":"unexpected path"}"#),
        });
        let client = server.client();

        let with_counts = client.categories(true).expect("counts=true");
        assert_eq!(with_counts.len(), 2);
        assert_eq!(with_counts[0].id, 1);
        assert_eq!(with_counts[0].title, "All");
        assert_eq!(with_counts[0].feed_count, Some(3));
        assert_eq!(with_counts[0].total_unread, Some(5));
        assert_eq!(with_counts[1].feed_count, Some(0));

        let without_counts = client.categories(false).expect("counts=false");
        assert_eq!(without_counts.len(), 2);
        assert_eq!(without_counts[0].feed_count, None);
        assert_eq!(without_counts[0].total_unread, None);

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/v1/categories?counts=true");
        assert_eq!(requests[1].target, "/v1/categories");
        for request in &requests {
            assert_eq!(request.method, "GET");
            assert_auth_and_ua(request);
        }
    }

    #[test]
    fn entries_query_parameters_and_entry_mapping() {
        let server = MockServer::start(|request| {
            let starred = request.query_value("starred");
            match (request.path(), starred.as_deref()) {
                ("/v1/entries", Some("true")) => MockResponse::json(
                    200,
                    r#"{"total":1,"entries":[{
                        "id":42,"feed_id":7,"status":"read","title":"Starred entry",
                        "url":"https://example.test/42","published_at":"2026-12-15T10:00:00Z",
                        "created_at":"2026-12-15T10:01:00Z","changed_at":"2026-12-15T10:02:00Z",
                        "content":"<p>Body</p>","author":"Ada","starred":true,"reading_time":2,
                        "enclosures":[
                            {"id":5,"user_id":1,"entry_id":42,"url":"https://example.test/audio.mp3","mime_type":"audio/mpeg","size":1234,"media_progression":0},
                            {"id":6,"user_id":1,"entry_id":42,"url":"https://example.test/image.png","mime_type":"image/png","size":99,"media_progression":0}
                        ],
                        "feed":{"id":7,"title":"Example Feed","site_url":"https://example.test","feed_url":"https://example.test/feed.xml",
                                "disabled":false,"category":{"id":2,"title":"Tech"},"cookie":"SECRET-COOKIE","username":"SECRET-USER","password":"SECRET-PASS"}
                    }]}"#,
                ),
                ("/v1/entries", None) => MockResponse::json(
                    200,
                    r#"{"total":2,"entries":[{"id":44,"title":"All A"},{"id":45,"title":"All B","enclosures":null}]}"#,
                ),
                ("/v1/feeds/7/entries", None) => MockResponse::json(
                    200,
                    r#"{"total":1,"entries":[{"id":46,"title":"Feed A","enclosure":{"url":"https://example.test/legacy.mp3","mime_type":"audio/mpeg","size":10}}]}"#,
                ),
                _ => MockResponse::json(404, r#"{"error_message":"unexpected path"}"#),
            }
        });
        let client = server.client();

        let all_filter = Scope::All;
        let all = client
            .entries(&all_filter, 30, 0)
            .expect("all entries should parse");
        assert_eq!(all.total, 2);
        assert_eq!(all.entries.len(), 2);
        assert_eq!(all.entries[0].id, 44);
        assert_eq!(all.entries[0].title, "All A");
        assert!(all.entries[1].enclosure.is_none());

        let starred = client
            .entries(EntryFilter::Starred, 15, 45)
            .expect("starred entries should parse");
        assert_eq!(starred.total, 1);
        let entry = &starred.entries[0];
        assert_eq!(entry.id, 42);
        assert_eq!(entry.feed_id, 7);
        assert!(entry.is_read());
        assert_eq!(entry.title, "Starred entry");
        assert_eq!(entry.content, "<p>Body</p>");
        assert_eq!(entry.author, "Ada");
        assert!(entry.starred);
        assert_eq!(entry.reading_time, 2);
        assert_eq!(
            entry.enclosure,
            Some(Enclosure {
                url: "https://example.test/audio.mp3".to_string(),
                mime_type: "audio/mpeg".to_string(),
                size: Some(1234),
            })
        );
        let feed = entry.feed.as_ref().expect("embedded feed");
        assert_eq!(feed.id, 7);
        assert_eq!(feed.title, "Example Feed");
        assert_eq!(
            feed.category.as_ref().map(|category| category.title.as_str()),
            Some("Tech")
        );
        let debug = format!("{starred:?}");
        assert!(!debug.contains("SECRET-COOKIE"));
        assert!(!debug.contains("SECRET-USER"));
        assert!(!debug.contains("SECRET-PASS"));

        let feed_entries = client
            .entries(EntryFilter::Feed(7), 30, 60)
            .expect("feed entries should parse");
        assert_eq!(feed_entries.total, 1);
        assert_eq!(feed_entries.entries[0].id, 46);
        assert_eq!(
            feed_entries.entries[0].enclosure.as_ref().map(|e| e.url.as_str()),
            Some("https://example.test/legacy.mp3")
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].target, "/v1/entries?limit=30&offset=0");
        assert_eq!(
            requests[0].query(),
            vec![("limit".to_string(), "30".to_string()), ("offset".to_string(), "0".to_string())]
        );
        assert_eq!(
            requests[1].target,
            "/v1/entries?starred=true&limit=15&offset=45"
        );
        assert_eq!(
            requests[1].query(),
            vec![
                ("starred".to_string(), "true".to_string()),
                ("limit".to_string(), "15".to_string()),
                ("offset".to_string(), "45".to_string()),
            ]
        );
        assert_eq!(
            requests[2].target,
            "/v1/feeds/7/entries?limit=30&offset=60"
        );
        assert_eq!(
            requests[2].query(),
            vec![("limit".to_string(), "30".to_string()), ("offset".to_string(), "60".to_string())]
        );
        for request in &requests {
            assert_eq!(request.method, "GET");
            assert_auth_and_ua(request);
            assert!(
                request.query_value("status").is_none(),
                "home/starred/feed lists must not add a status filter: {}",
                request.target
            );
        }
    }

    #[test]
    fn entries_with_null_list_is_empty() {
        let server = MockServer::start_with(vec![MockResponse::json(
            200,
            r#"{"total":0,"entries":null}"#,
        )]);
        let page = server
            .client()
            .entries(EntryFilter::All, 30, 0)
            .expect("null entries should be empty");
        assert_eq!(page.total, 0);
        assert!(page.entries.is_empty());
    }

    #[test]
    fn entry_parses_single_entry_with_enclosure_and_feed() {
        let server = MockServer::start_with(vec![MockResponse::json(
            200,
            r#"{
                "id":42,"user_id":1,"feed_id":7,"status":"read","hash":"abc",
                "title":"Hello","url":"https://example.test/post/42","comments_url":"",
                "published_at":"2026-12-15T10:00:00Z","created_at":"2026-12-15T10:01:00Z","changed_at":"2026-12-15T10:02:00Z",
                "content":"<p>Body</p>","author":"Ada","starred":true,"reading_time":3,
                "enclosures":[{"id":5,"entry_id":42,"url":"https://example.test/a.mp3","mime_type":"audio/mpeg","size":1234}],
                "feed":{"id":7,"title":"Example Feed","site_url":"https://example.test","feed_url":"https://example.test/feed.xml",
                        "disabled":false,"cookie":"SECRET-COOKIE","username":"SECRET-USER","password":"SECRET-PASS",
                        "category":{"id":2,"title":"Tech"}}
            }"#,
        )]);
        let client = server.client();
        let entry = client.entry(42).expect("entry should parse");
        assert_eq!(entry.id, 42);
        assert_eq!(entry.feed_id, 7);
        assert_eq!(entry.status, "read");
        assert!(entry.is_read());
        assert_eq!(entry.title, "Hello");
        assert_eq!(entry.url, "https://example.test/post/42");
        assert_eq!(entry.published_at, "2026-12-15T10:00:00Z");
        assert_eq!(entry.created_at, "2026-12-15T10:01:00Z");
        assert_eq!(entry.changed_at, "2026-12-15T10:02:00Z");
        assert_eq!(entry.content, "<p>Body</p>");
        assert_eq!(entry.author, "Ada");
        assert!(entry.starred);
        assert_eq!(entry.reading_time, 3);
        assert_eq!(
            entry.enclosure,
            Some(Enclosure {
                url: "https://example.test/a.mp3".to_string(),
                mime_type: "audio/mpeg".to_string(),
                size: Some(1234),
            })
        );
        let feed = entry.effective_feed().expect("feed should be preserved");
        assert_eq!(feed.id, 7);
        assert_eq!(feed.title, "Example Feed");
        assert_eq!(
            feed.category.as_ref().map(|category| category.title.as_str()),
            Some("Tech")
        );
        let debug = format!("{entry:?}");
        assert!(!debug.contains("SECRET-COOKIE"));
        assert!(!debug.contains("SECRET-USER"));
        assert!(!debug.contains("SECRET-PASS"));

        let request = server.only_request();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/v1/entries/42");
        assert_auth_and_ua(&request);
    }

    #[test]
    fn feed_counters_parses_maps_and_tolerates_null() {
        let server = MockServer::start_with(vec![
            MockResponse::json(
                200,
                r#"{"reads":{"1":10,"2":0,"3":7},"unreads":{"1":2,"2":0}}"#,
            ),
            MockResponse::json(200, r#"{"reads":null,"unreads":null}"#),
        ]);
        let client = server.client();

        let counters = client.feed_counters().expect("counters should parse");
        assert_eq!(counters.reads.len(), 3);
        assert_eq!(counters.reads.get("1"), Some(&10));
        assert_eq!(counters.reads.get("2"), Some(&0));
        assert_eq!(counters.reads.get("3"), Some(&7));
        assert_eq!(counters.unreads.len(), 2);
        assert_eq!(counters.unreads.get("1"), Some(&2));
        assert_eq!(counters.unreads.get("2"), Some(&0));

        let empty = client.feed_counters().expect("null maps should be empty");
        assert!(empty.reads.is_empty());
        assert!(empty.unreads.is_empty());

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "GET");
            assert_eq!(request.target, "/v1/feeds/counters");
            assert_auth_and_ua(request);
        }
    }

    // ------------------------------------------------------------------
    // Entry state writes
    // ------------------------------------------------------------------

    #[test]
    fn mark_read_sends_only_entry_ids_and_read_status() {
        let server = MockServer::start_with(vec![MockResponse::new(204)]);
        let client = server.client();

        client
            .mark_read(&[42, 43])
            .expect("204 should be treated as success");

        let request = server.only_request();
        assert_eq!(request.method, "PUT");
        assert_eq!(request.target, "/v1/entries");
        let content_type = request.header("content-type").expect("Content-Type");
        assert!(
            content_type.starts_with("application/json"),
            "content-type: {content_type}"
        );
        let body = request.json_body();
        assert_eq!(
            body,
            json!({"entry_ids": [42, 43], "status": "read"}),
            "read update body"
        );
        assert_eq!(body.as_object().expect("object").len(), 2);
        assert!(body.get("starred").is_none(), "read update must not send starred");
        assert_auth_and_ua(&request);
    }

    #[test]
    fn mark_read_single_entry_matches_documented_body() {
        let server = MockServer::start_with(vec![MockResponse::new(204)]);
        server.client().mark_read(&[42]).expect("mark_read");
        let request = server.only_request();
        assert_eq!(
            request.body_text(),
            r#"{"entry_ids":[42],"status":"read"}"#
        );
    }

    #[test]
    fn set_starred_sends_explicit_true_and_false_without_status() {
        let server = MockServer::start_with(vec![
            MockResponse::new(204),
            MockResponse::new(204),
        ]);
        let client = server.client();

        client.set_starred(&[42], true).expect("star");
        client.set_starred(&[42], false).expect("unstar");

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "PUT");
            assert_eq!(request.target, "/v1/entries");
            assert_eq!(request.header("x-auth-token"), Some(TEST_TOKEN));
            assert_auth_and_ua(request);
            let content_type = request.header("content-type").expect("Content-Type");
            assert!(content_type.starts_with("application/json"));
        }

        let starred_body = requests[0].json_body();
        assert_eq!(
            starred_body,
            json!({"entry_ids": [42], "starred": true})
        );
        assert!(starred_body.get("status").is_none());

        let unstarred_body = requests[1].json_body();
        assert_eq!(
            unstarred_body,
            json!({"entry_ids": [42], "starred": false})
        );
        assert_eq!(
            unstarred_body.get("starred"),
            Some(&serde_json::Value::Bool(false)),
            "starred=false must be serialized explicitly"
        );
        assert!(
            requests[1].body_text().contains(r#""starred":false"#),
            "raw body must keep false: {}",
            requests[1].body_text()
        );
        assert!(unstarred_body.get("status").is_none());
    }

    #[test]
    fn empty_entry_id_slices_do_not_send_requests() {
        let server = MockServer::start_with(vec![]);
        let client = server.client();
        client.mark_read(&[]).expect("empty mark_read is a no-op");
        client
            .set_starred(&[], true)
            .expect("empty set_starred is a no-op");
        client
            .set_starred(&[], false)
            .expect("empty set_starred is a no-op");
        assert_eq!(server.request_count(), 0);
    }

    // ------------------------------------------------------------------
    // Feed and category management
    // ------------------------------------------------------------------

    #[test]
    fn create_feed_sends_feed_url_and_optional_category() {
        let server = MockServer::start_with(vec![
            MockResponse::json(201, r#"{"feed_id": 9}"#),
            MockResponse::json(201, r#"{"feed_id": 10}"#),
            MockResponse::json(400, r#"{"error_message":"this feed already exists"}"#),
        ]);
        let client = server.client();

        let created = client
            .create_feed("https://example.test/feed.xml", Some(3))
            .expect("create feed");
        assert_eq!(created.feed_id, 9);

        let created = client
            .create_feed("https://example.test/feed2.xml", None)
            .expect("create feed without category");
        assert_eq!(created.feed_id, 10);

        let error = client
            .create_feed("https://example.test/feed.xml", Some(3))
            .expect_err("duplicate feed should be a 400");
        assert_eq!(error.status(), Some(400));
        assert_eq!(error.message(), "this feed already exists");

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert_eq!(request.method, "POST");
            assert_eq!(request.path(), "/v1/feeds");
            assert_auth_and_ua(request);
            let body = request.json_body();
            assert!(body.get("title").is_none(), "must not send title");
            assert!(body.get("site_url").is_none(), "must not send site_url");
            assert!(body.get("fetch_interval").is_none());
        }
        assert_eq!(
            requests[0].json_body(),
            json!({"feed_url": "https://example.test/feed.xml", "category_id": 3})
        );
        assert_eq!(
            requests[1].json_body(),
            json!({"feed_url": "https://example.test/feed2.xml"})
        );
        assert!(
            requests[1].json_body().get("category_id").is_none(),
            "None category_id should be omitted"
        );
    }

    #[test]
    fn update_feed_sends_only_provided_fields_and_returns_feed() {
        let feed_json = |title: &str, category_id: i64| {
            format!(
                r#"{{"id":7,"title":"{title}","site_url":"https://example.test","feed_url":"https://example.test/feed.xml","disabled":false,"category":{{"id":{category_id},"title":"Cat"}},"cookie":"SECRET-COOKIE"}}"#
            )
        };
        let server = MockServer::start_with(vec![
            MockResponse::json(201, &feed_json("Renamed", 1)),
            MockResponse::json(201, &feed_json("Original", 2)),
            MockResponse::json(201, &feed_json("Renamed", 3)),
        ]);
        let client = server.client();

        let updated = client
            .update_feed(7, Some("Renamed"), None)
            .expect("update title");
        assert_eq!(updated.id, 7);
        assert_eq!(updated.title, "Renamed");
        assert!(!format!("{updated:?}").contains("SECRET-COOKIE"));

        let updated = client
            .update_feed(7, None, Some(2))
            .expect("update category");
        assert_eq!(
            updated.category.as_ref().map(|c| c.id),
            Some(2)
        );

        let updated = client
            .update_feed(7, Some("Renamed"), Some(3))
            .expect("update both");
        assert_eq!(updated.title, "Renamed");
        assert_eq!(
            updated.category.as_ref().map(|c| c.id),
            Some(3)
        );

        let error = client
            .update_feed(7, None, None)
            .expect_err("empty update must be rejected locally");
        assert!(error.is_invalid_request());

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert_eq!(request.method, "PUT");
            assert_eq!(request.target, "/v1/feeds/7");
            assert_auth_and_ua(request);
        }
        assert_eq!(requests[0].json_body(), json!({"title": "Renamed"}));
        assert!(
            requests[0].json_body().get("category_id").is_none(),
            "None category_id must be omitted"
        );
        assert_eq!(requests[1].json_body(), json!({"category_id": 2}));
        assert!(
            requests[1].json_body().get("title").is_none(),
            "None title must be omitted"
        );
        assert_eq!(
            requests[2].json_body(),
            json!({"title": "Renamed", "category_id": 3})
        );
    }

    #[test]
    fn delete_feed_and_refresh_feed_use_expected_methods_and_paths() {
        let server = MockServer::start(|request| {
            match (request.method.as_str(), request.target.as_str()) {
                ("DELETE", "/v1/feeds/7") => MockResponse::new(204),
                ("PUT", "/v1/feeds/7/refresh") => MockResponse::new(204),
                ("PUT", "/v1/feeds/7/refresh?force=true") => MockResponse::new(204),
                _ => MockResponse::json(404, r#"{"error_message":"unexpected"}"#),
            }
        });
        let client = server.client();

        client.delete_feed(7).expect("delete feed");
        client.refresh_feed(7, false).expect("refresh feed");
        client.refresh_feed(7, true).expect("force refresh feed");

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            (requests[0].method.as_str(), requests[0].target.as_str()),
            ("DELETE", "/v1/feeds/7")
        );
        assert_eq!(
            (requests[1].method.as_str(), requests[1].target.as_str()),
            ("PUT", "/v1/feeds/7/refresh")
        );
        assert_eq!(
            (requests[2].method.as_str(), requests[2].target.as_str()),
            ("PUT", "/v1/feeds/7/refresh?force=true")
        );
        for request in &requests {
            assert!(request.body.is_empty(), "no body expected for delete/refresh");
            assert_auth_and_ua(request);
        }
    }

    #[test]
    fn refresh_feed_uses_the_long_timeout_while_normal_calls_use_the_default() {
        let server = MockServer::start(|_request| {
            thread::sleep(Duration::from_millis(250));
            MockResponse::new(204)
        });
        let client = MinifluxClient::with_timeouts_for_tests(
            &server.url(),
            TEST_TOKEN,
            Duration::from_millis(80),
            Duration::from_millis(1500),
        );

        client
            .refresh_feed(7, true)
            .expect("refresh must use the 60s-class slow timeout");
        let error = client
            .me()
            .expect_err("normal requests must use the short timeout");
        assert!(error.is_timeout(), "expected timeout, got {error:?}");

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/v1/feeds/7/refresh?force=true");
    }

    #[test]
    fn category_crud_uses_expected_bodies_and_paths() {
        let server = MockServer::start(|request| {
            match (request.method.as_str(), request.target.as_str()) {
                ("POST", "/v1/categories") => {
                    MockResponse::json(201, r#"{"id":5,"title":"Tech","user_id":1,"hide_globally":false}"#)
                }
                ("PUT", "/v1/categories/5") => {
                    MockResponse::json(201, r#"{"id":5,"title":"Tech 2","user_id":1}"#)
                }
                ("DELETE", "/v1/categories/5") => MockResponse::new(204),
                _ => MockResponse::json(404, r#"{"error_message":"unexpected"}"#),
            }
        });
        let client = server.client();

        let created = client.create_category("Tech").expect("create category");
        assert_eq!(created.id, 5);
        assert_eq!(created.title, "Tech");

        let updated = client
            .update_category(5, "Tech 2")
            .expect("update category");
        assert_eq!(updated.id, 5);
        assert_eq!(updated.title, "Tech 2");

        client.delete_category(5).expect("delete category");

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            (requests[0].method.as_str(), requests[0].target.as_str()),
            ("POST", "/v1/categories")
        );
        assert_eq!(requests[0].json_body(), json!({"title": "Tech"}));
        assert_eq!(
            (requests[1].method.as_str(), requests[1].target.as_str()),
            ("PUT", "/v1/categories/5")
        );
        assert_eq!(requests[1].json_body(), json!({"title": "Tech 2"}));
        assert_eq!(
            requests[1].json_body().as_object().expect("object").len(),
            1,
            "update_category must send only title"
        );
        assert_eq!(
            (requests[2].method.as_str(), requests[2].target.as_str()),
            ("DELETE", "/v1/categories/5")
        );
        for request in &requests {
            assert_auth_and_ua(request);
        }
    }

    // ------------------------------------------------------------------
    // OPML
    // ------------------------------------------------------------------

    #[test]
    fn export_opml_returns_the_raw_xml_document() {
        let opml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"2.0\" xmlns:miniflux=\"https://miniflux.app/opml\"><head><title>Miniflux</title></head><body><outline text=\"Tech\" title=\"Tech\"><outline type=\"rss\" text=\"Example\" title=\"Example\" xmlUrl=\"https://example.test/feed.xml\"/></outline></body></opml>\n";
        let server = MockServer::start_with(vec![MockResponse::text(
            200,
            "text/xml; charset=utf-8",
            opml,
        )]);
        let client = server.client();

        let exported = client.export_opml().expect("export should succeed");
        assert_eq!(exported, opml);

        let request = server.only_request();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/v1/export");
        assert!(request.body.is_empty());
        let accept = request.header("accept").expect("Accept");
        assert!(accept.contains("xml"), "Accept should prefer XML: {accept}");
        assert_auth_and_ua(&request);
    }

    #[test]
    fn export_opml_rejects_non_xml_and_empty_bodies() {
        let server = MockServer::start_with(vec![
            MockResponse::text(200, "text/html; charset=utf-8", "<html><body>login</body></html>"),
            MockResponse::new(200),
        ]);
        let client = server.client();

        let error = client.export_opml().expect_err("HTML is not OPML");
        assert!(error.is_invalid_response(), "error={error:?}");
        assert!(error.message().contains("not an OPML/XML document"));

        let error = client.export_opml().expect_err("empty is not OPML");
        assert!(error.is_invalid_response(), "error={error:?}");
        assert!(error.message().contains("empty"));
    }

    #[test]
    fn import_opml_posts_raw_xml_not_json() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"2.0\">\n  <head><title>导入测试</title></head>\n  <body><outline text=\"中文分类\" title=\"中文分类\"><outline type=\"rss\" text=\"示例订阅\" title=\"示例订阅\" xmlUrl=\"https://example.test/feed.xml\"/></outline></body>\n</opml>\n";
        let server = MockServer::start_with(vec![
            MockResponse::json(201, r#"{"message":"Feeds imported successfully"}"#),
            MockResponse::json(400, r#"{"error_message":"feed category not found"}"#),
            MockResponse::json(500, r#"{"error_message":"opml: unable to parse the document"}"#),
        ]);
        let client = server.client();

        let result = client.import_opml(xml).expect("import should succeed");
        assert_eq!(result.message, "Feeds imported successfully");

        let error = client.import_opml("<opml/>").expect_err("400");
        assert_eq!(error.status(), Some(400));
        assert_eq!(error.message(), "feed category not found");

        let error = client.import_opml("not xml").expect_err("500");
        assert_eq!(error.status(), Some(500));
        assert_eq!(error.message(), "opml: unable to parse the document");

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert_eq!(request.method, "POST");
            assert_eq!(request.target, "/v1/import");
            assert_auth_and_ua(request);
            let content_type = request.header("content-type").expect("Content-Type");
            assert_eq!(content_type, "text/xml; charset=utf-8");
            assert!(
                !content_type.contains("application/json"),
                "import must not be sent as JSON"
            );
            assert_eq!(request.header("accept"), Some("application/json"));
        }
        assert_eq!(
            requests[0].body.as_slice(),
            xml.as_bytes(),
            "raw XML bytes must be sent unchanged"
        );
        assert!(requests[0].body_text().starts_with("<?xml"));
        assert!(!requests[0].body_text().starts_with('"'), "must not be JSON-quoted");
        assert_eq!(requests[1].body.as_slice(), b"<opml/>");
        assert_eq!(requests[2].body.as_slice(), b"not xml");
    }

    // ------------------------------------------------------------------
    // Feed icon
    // ------------------------------------------------------------------

    #[test]
    fn decode_feed_icon_data_handles_miniflux_and_data_url_forms() {
        let bytes = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xde, 0xad, 0xbe, 0xef];
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);

        assert_eq!(
            decode_feed_icon_data(&format!("image/png;base64,{encoded}")).expect("2.3.6 form"),
            bytes
        );
        assert_eq!(
            decode_feed_icon_data(&format!("data:image/png;base64,{encoded}")).expect("data URL"),
            bytes
        );
        assert_eq!(
            decode_feed_icon_data(&format!("  {encoded}\n")).expect("bare base64"),
            bytes
        );
        assert_eq!(
            decode_feed_icon_data(&format!("IMAGE/PNG;BASE64,{encoded}")).expect("uppercase marker"),
            bytes
        );

        assert!(decode_feed_icon_data("").unwrap_err().is_invalid_response());
        assert!(decode_feed_icon_data("   ").unwrap_err().is_invalid_response());
        assert!(
            decode_feed_icon_data("image/png;base64,")
                .unwrap_err()
                .is_invalid_response()
        );
        assert!(
            decode_feed_icon_data("image/png;base64,@@@")
                .unwrap_err()
                .is_invalid_response()
        );
        assert!(
            decode_feed_icon_data("data:image/svg+xml,%3Csvg%3E%3C/svg%3E")
                .unwrap_err()
                .is_invalid_response()
        );

        let error = decode_feed_icon_data("image/png;base64,@@@SECRET@@@").unwrap_err();
        assert!(!error.message().contains("SECRET"));
    }

    #[test]
    fn feed_icon_requests_with_auth_and_decodes_json_envelope() {
        let icon_bytes = vec![
            0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xde, 0xad, 0xbe, 0xef,
        ];
        let encoded = base64::engine::general_purpose::STANDARD.encode(&icon_bytes);
        let raw_icon = icon_bytes.clone();
        let server = MockServer::start(move |request| match request.target.as_str() {
            "/v1/feeds/7/icon" => MockResponse::json(
                200,
                &format!(
                    r#"{{"id":1,"mime_type":"image/png","data":"image/png;base64,{encoded}"}}"#
                ),
            ),
            "/v1/feeds/8/icon" => MockResponse::json(
                200,
                &format!(
                    r#"{{"id":2,"mime_type":"image/png","data":"data:image/png;base64,{encoded}"}}"#
                ),
            ),
            // Defensive fallback for deployments that serve the image directly.
            "/v1/feeds/9/icon" => MockResponse::bytes(200, "image/png", &raw_icon),
            "/v1/feeds/10/icon" => {
                MockResponse::json(404, r#"{"error_message":"resource not found"}"#)
            }
            "/v1/feeds/11/icon" => {
                MockResponse::json(200, r#"{"id":3,"mime_type":"image/png","data":""}"#)
            }
            _ => MockResponse::json(404, r#"{"error_message":"unexpected path"}"#),
        });
        let client = server.client();

        assert_eq!(client.feed_icon(7).expect("icon JSON"), icon_bytes);
        assert_eq!(client.feed_icon(8).expect("data URL icon"), icon_bytes);
        assert_eq!(client.feed_icon(9).expect("raw image fallback"), icon_bytes);

        let error = client.feed_icon(10).expect_err("404");
        assert!(error.is_not_found(), "error={error:?}");
        assert_eq!(error.message(), "resource not found");

        let error = client.feed_icon(11).expect_err("empty icon data");
        assert!(error.is_invalid_response(), "error={error:?}");

        let requests = server.requests();
        assert_eq!(requests.len(), 5);
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(request.method, "GET");
            assert_eq!(request.target, format!("/v1/feeds/{}/icon", index + 7));
            assert_auth_and_ua(request);
            assert!(request.body.is_empty());
        }
    }

    // ------------------------------------------------------------------
    // HTTP error mapping
    // ------------------------------------------------------------------

    #[test]
    fn http_errors_map_status_and_server_error_message() {
        let server = MockServer::start(|request| match request.path() {
            "/v1/me" => MockResponse::json(401, r#"{"error_message":"access unauthorized"}"#),
            "/v1/feeds" => {
                MockResponse::json(500, r#"{"error_message":"database is unavailable"}"#)
            }
            "/v1/categories" => MockResponse::text(
                502,
                "text/html; charset=utf-8",
                "<html><body>Bad Gateway</body></html>",
            ),
            "/v1/feeds/counters" => MockResponse::json(503, r#"{"error_message":"   "}"#),
            "/v1/entries/42" => MockResponse::json(404, r#"{"error_message":"resource not found"}"#),
            "/v1/entries/43" => {
                MockResponse::json(429, r#"{"error_message":"rate limit exceeded"}"#)
            }
            "/v1/feeds/7/icon" => MockResponse::json(400, r#"{"error_message": 42}"#),
            _ => MockResponse::json(500, r#"{"error_message":"unexpected"}"#),
        });
        let client = server.client();

        let error = client.me().expect_err("401");
        assert!(error.is_unauthorized());
        assert!(error.is_client_error());
        assert_eq!(error.status(), Some(401));
        assert_eq!(error.message(), "access unauthorized");
        assert!(!error.is_server_error());
        assert!(!error.is_network_error());
        assert!(!error.is_certificate_error());
        assert_eq!(error.network_kind(), None);
        let rendered = format!("{error} {error:?}");
        assert!(rendered.contains("401"));
        assert!(!rendered.contains(TEST_TOKEN));
        assert!(!rendered.contains(TEST_TOKEN), "token must not leak");
        assert!(rendered.contains("HTTP 401: access unauthorized"));

        let error = client.feeds().expect_err("500");
        assert!(error.is_server_error());
        assert!(!error.is_client_error());
        assert_eq!(error.status(), Some(500));
        assert_eq!(error.message(), "database is unavailable");

        let error = client.categories(true).expect_err("502 HTML");
        assert_eq!(error.status(), Some(502));
        assert_eq!(error.message(), "Bad Gateway");
        assert!(!error.message().contains("<html>"));

        let error = client.feed_counters().expect_err("503 blank message");
        assert_eq!(error.status(), Some(503));
        assert_eq!(error.message(), "Service Unavailable");

        let error = client.entry(42).expect_err("404");
        assert!(error.is_not_found());
        assert_eq!(error.status(), Some(404));
        assert_eq!(error.message(), "resource not found");

        let error = client.entry(43).expect_err("429");
        assert!(error.is_rate_limited());
        assert_eq!(error.status(), Some(429));
        assert_eq!(error.message(), "rate limit exceeded");

        // Non-string error_message falls back to the status reason.
        let error = client.feed_icon(7).expect_err("400");
        assert_eq!(error.status(), Some(400));
        assert_eq!(error.message(), "Bad Request");
    }

    #[test]
    fn redirects_are_not_followed() {
        let target = MockServer::start_with(vec![MockResponse::json(
            200,
            r#"{"id":99,"username":"should-not-be-reached"}"#,
        )]);
        let location = format!("{}/v1/me", target.url());
        let server =
            MockServer::start_with(vec![MockResponse::new(302).header("Location", &location)]);
        let client = server.client();

        let error = client.me().expect_err("redirect must surface as an error");
        assert_eq!(error.status(), Some(302));
        assert!(error.is_redirect());
        assert!(!error.is_network_error());
        assert!(
            error.message().contains("redirect"),
            "message: {}",
            error.message()
        );
        assert_eq!(server.request_count(), 1);
        assert_eq!(
            target.request_count(),
            0,
            "redirect target must never be contacted with the token"
        );
        assert_auth_and_ua(&server.only_request());
    }

    #[test]
    fn malformed_or_empty_2xx_bodies_are_invalid_responses() {
        let server = MockServer::start(|request| match request.target.as_str() {
            "/v1/me" => MockResponse::text(200, "text/html", "<html>login</html>"),
            "/v1/feeds" => MockResponse::new(200),
            "/v1/categories" => MockResponse::json(200, r#"{"unexpected":"shape"}"#),
            "/v1/entries/42" => MockResponse::json(200, r#"{"total":1}"#),
            "/v1/feeds/7/icon" => MockResponse::new(200),
            "/v1/import" => MockResponse::new(201),
            _ => MockResponse::json(500, r#"{"error_message":"unexpected"}"#),
        });
        let client = server.client();

        let error = client.me().expect_err("HTML body is not a user");
        assert!(error.is_invalid_response(), "error={error:?}");
        assert_eq!(error.status(), None);
        assert!(!error.is_network_error());
        assert!(error.message().contains("invalid JSON"));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(TEST_TOKEN));
        assert!(!rendered.contains("login"), "body must not be echoed");

        let error = client.feeds().expect_err("empty feeds body");
        assert!(error.is_invalid_response(), "error={error:?}");
        assert!(error.message().contains("empty"));

        let error = client.categories(false).expect_err("wrong JSON shape");
        assert!(error.is_invalid_response(), "error={error:?}");

        let error = client.entry(42).expect_err("missing entry id");
        assert!(error.is_invalid_response(), "error={error:?}");

        let error = client.feed_icon(7).expect_err("empty icon body");
        assert!(error.is_invalid_response(), "error={error:?}");

        let error = client.import_opml("<opml/>").expect_err("empty 201 body");
        assert!(error.is_invalid_response(), "error={error:?}");
        assert!(error.message().contains("POST /v1/import"));
    }

    // ------------------------------------------------------------------
    // Transport failure and certificate classification
    // ------------------------------------------------------------------

    #[test]
    fn connection_refused_is_a_network_error_not_a_certificate_error() {
        // Hold BIND_LOCK across bind → drop → connect so no other test's mock
        // server can claim the released ephemeral port in between.
        let guard = BIND_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind temporary port");
        let addr = listener.local_addr().expect("temporary address");
        drop(listener);

        let base = format!("http://{addr}");
        let client = MinifluxClient::new(&base, TEST_TOKEN);
        let error = client.me().expect_err("connection should be refused");
        drop(guard);

        assert!(error.is_network_error(), "error={error:?}");
        assert!(!error.is_certificate_error(), "error={error:?}");
        assert!(!error.is_unauthorized());
        assert!(!error.is_timeout(), "error={error:?}");
        assert_eq!(error.status(), None);
        assert!(
            matches!(
                error.network_kind(),
                Some(NetworkErrorKind::Connect | NetworkErrorKind::Other)
            ),
            "unexpected kind: {error:?}"
        );
        assert!(!error.message().is_empty());
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(TEST_TOKEN), "token leaked: {rendered}");
        assert!(
            !rendered.contains(&base),
            "base URL leaked into error: {rendered}"
        );
    }

    #[test]
    fn timed_out_requests_are_classified_as_timeout() {
        let server = MockServer::start(|_request| {
            thread::sleep(Duration::from_millis(400));
            MockResponse::new(204)
        });
        let client = MinifluxClient::with_timeouts_for_tests(
            &server.url(),
            TEST_TOKEN,
            Duration::from_millis(100),
            Duration::from_millis(100),
        );
        let started = Instant::now();
        let error = client
            .entries(EntryFilter::All, 30, 0)
            .expect_err("request should time out");

        assert!(error.is_timeout(), "error={error:?}");
        assert!(error.is_network_error());
        assert!(!error.is_certificate_error());
        assert_eq!(error.status(), None);
        assert_eq!(error.network_kind(), Some(NetworkErrorKind::Timeout));
        let message = error.message().to_ascii_lowercase();
        assert!(
            message.contains("timed out") || message.contains("timeout"),
            "message: {}",
            error.message()
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "client should give up quickly with the test timeout"
        );
        assert_eq!(server.request_count(), 1);
    }

    /// Minimal error chain used to exercise the certificate classifier without
    /// standing up a real TLS server (no TLS server crate is available here).
    #[derive(Debug)]
    struct ChainError {
        message: &'static str,
        source: Option<Box<ChainError>>,
    }

    impl std::fmt::Display for ChainError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.message)
        }
    }

    impl std::error::Error for ChainError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.source
                .as_deref()
                .map(|error| error as &(dyn std::error::Error + 'static))
        }
    }

    fn error_chain(parts: &[&'static str]) -> ChainError {
        let mut iter = parts.iter().rev();
        let mut current = ChainError {
            message: iter.next().copied().unwrap_or("request failed"),
            source: None,
        };
        for part in iter {
            current = ChainError {
                message: part,
                source: Some(Box::new(current)),
            };
        }
        current
    }

    #[test]
    fn certificate_failures_are_detected_across_verifier_backends() {
        // rustls InvalidCertificate (host test on Windows/Linux).
        let rustls_chain = error_chain(&[
            "error sending request for url (https://203.0.113.10:8443/v1/me)",
            "client error (Connect)",
            "invalid peer certificate: UnknownIssuer",
        ]);
        assert!(chain_is_certificate_error(&rustls_chain));

        let hostname_chain = error_chain(&[
            "error sending request for url (https://203.0.113.10:8443/v1/me)",
            "client error (Connect)",
            "invalid peer certificate: NotValidForName",
        ]);
        assert!(chain_is_certificate_error(&hostname_chain));

        let expired_chain = error_chain(&[
            "error sending request",
            "client error (Connect)",
            "invalid peer certificate: Expired",
        ]);
        assert!(chain_is_certificate_error(&expired_chain));

        // rustls-platform-verifier on Windows.
        let windows_chain = error_chain(&[
            "error sending request",
            "client error (Connect)",
            "TLS certificate verification was unavailable on the system!",
        ]);
        assert!(chain_is_certificate_error(&windows_chain));

        // rustls-platform-verifier on Android.
        let android_trust_chain = error_chain(&[
            "error sending request",
            "client error (Connect)",
            "No system trust stores available",
        ]);
        assert!(chain_is_certificate_error(&android_trust_chain));

        let android_verifier_chain = error_chain(&[
            "error sending request",
            "client error (Connect)",
            "failed to call native verifier: JNI error",
        ]);
        assert!(chain_is_certificate_error(&android_verifier_chain));

        // A certificate-related TLS alert from the peer.
        let alert_chain = error_chain(&[
            "error sending request",
            "client error (Connect)",
            "received fatal alert: BadCertificate",
        ]);
        assert!(chain_is_certificate_error(&alert_chain));

        // Non-certificate failures must not be misclassified.
        let refused_chain = error_chain(&[
            "error sending request for url (http://127.0.0.1:1/v1/me)",
            "client error (Connect)",
            "tcp connect error: Connection refused (os error 10061)",
        ]);
        assert!(!chain_is_certificate_error(&refused_chain));

        let handshake_chain = error_chain(&[
            "error sending request",
            "client error (Connect)",
            "received fatal alert: HandshakeFailure",
        ]);
        assert!(!chain_is_certificate_error(&handshake_chain));

        let timeout_chain = error_chain(&[
            "error sending request for url (https://203.0.113.10:8443/v1/me)",
            "operation timed out",
        ]);
        assert!(!chain_is_certificate_error(&timeout_chain));

        let body_chain = error_chain(&[
            "error sending request for url (https://203.0.113.10:8443/v1/me)",
            "connection closed before message completed",
        ]);
        assert!(!chain_is_certificate_error(&body_chain));
    }

    #[test]
    fn error_chain_urls_are_stripped_from_details() {
        let chain = error_chain(&[
            "error sending request for url (https://203.0.113.10:8443/v1/me)",
            "client error (Connect)",
            "tcp connect error: Connection refused (os error 10061)",
        ]);
        let detail = transport_detail(&chain);
        assert!(!detail.contains("203.0.113.10"), "detail leaked URL: {detail}");
        assert!(!detail.contains("https://"), "detail leaked URL: {detail}");
        assert!(detail.contains("Connection refused"), "detail: {detail}");
        assert!(detail.contains("client error (Connect)"), "detail: {detail}");
    }
}
