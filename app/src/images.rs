//! Remote image fetching, on-disk image cache and placeholder generation.
//!
//! [`ImageStore`] is a pure-Rust, blocking helper intended to be used from
//! worker threads. It is deliberately independent from Miniflux and from
//! Slint:
//!
//! * [`ImageStore::external`] downloads an image over a dedicated,
//!   unauthenticated HTTP client. No Miniflux token, cookie or other caller
//!   header can be attached. Only `http`/`https` URLs are accepted, redirects
//!   are capped and may only point at `http`/`https` URLs without embedded
//!   credentials, and responses are limited to [`MAX_IMAGE_BYTES`].
//! * [`ImageStore::cache_bytes`] stores image bytes that the caller obtained
//!   through an authenticated API (for example a Miniflux feed icon). The
//!   caller performs authentication; this module never accepts headers or
//!   tokens.
//! * [`ImageStore::placeholder_icon`] and [`ImageStore::placeholder_thumb`]
//!   generate deterministic PNG placeholders.
//! * [`ImageStore::stats`], [`ImageStore::clear`] and
//!   [`ImageStore::enforce_limit`] support the settings cache UI.
//!
//! # Cache layout
//!
//! Every file lives below the directory passed to [`ImageStore::new`], which is
//! treated as an image-cache root owned by this type:
//!
//! ```text
//! <cache_dir>/
//!   external/<sha256(trimmed url)>.img   downloaded external images
//!   keys/<sha256(key)>.img               cached bytes (feed icons, ...)
//!   placeholders/icon-<sha256>.png       generated initial avatars
//!   placeholders/thumb.png               generated 330x222 thumbnail placeholder
//! ```
//!
//! `ImageStore` only ever reads, writes or deletes inside those three
//! subdirectories, so passing an account's cache root still leaves unrelated
//! files (article cache, settings, ...) alone. The storage layer owns account
//! directories and removes them when an account signs out.
//!
//! Downloaded and keyed files use the `.img` extension on purpose: their real
//! format is sniffed from the bytes and validated by a full decode. Slint's
//! `Image::load_from_path` falls back to content sniffing when a path has no
//! known image extension (verified against Slint 1.19.1), so a server sending
//! a misleading `Content-Type` or a caller passing a wrong extension hint can
//! never make the loader pick the wrong decoder. Placeholders are known PNGs
//! and use `.png`.
//!
//! # Supported formats and limits
//!
//! Only PNG and JPEG are accepted. That matches the image decoders compiled
//! into both this crate and Slint (`image` features `png` + `jpeg`), so a file
//! accepted here can always be displayed by the UI. WebP, GIF, SVG, ICO and
//! everything else are rejected with [`ImageError::UnsupportedImage`]; in
//! particular SVG is never written to disk or handed to a renderer.
//!
//! Each image is capped at [`MAX_IMAGE_BYTES`] (8 MiB) on the wire and on
//! disk, at 8192 pixels per side and at 128 MiB of decoder allocation. A full
//! decode validates the payload; a broken or truncated image is rejected
//! before anything is written. Writes go to a uniquely named temporary file in
//! the destination directory and are then renamed into place, so readers only
//! ever observe a complete old file or a complete new file. Failed
//! downloads/writes leave no cache file and no temporary file behind.
//!
//! # Privacy
//!
//! Nothing in this module logs. Errors never include the URL, its host, its
//! query string or credentials; only error categories, HTTP status codes and
//! local I/O messages are surfaced. Cache file names are SHA-256 hashes, so
//! URLs (and any tokens embedded in their query strings) are not stored in
//! file names either. External requests go directly to the target (`no_proxy`)
//! with the `Fokus/0.1.0` user agent and without `Authorization`, cookies or
//! `Referer` headers. Server headers (including `Content-Type`) are not
//! trusted: only the decoded bytes decide whether a response is an image.
//!
//! # Placeholders
//!
//! Placeholder avatars are 96x96 PNGs: a filled rounded square in a color
//! from a fixed, contrast-safe palette selected by `seed`, with a white
//! monogram. There is no font rasterizer in this crate's dependency set, so
//! the monogram uses a built-in 5x7 bitmap font for `A-Z` and `0-9`; labels
//! without any ASCII letter or digit (for example pure CJK source names) get
//! a neutral RSS-style mark instead of a glyph. Rendering CJK initials needs a
//! font crate or platform text drawing and is intentionally left out here.
//! [`ImageStore::placeholder_thumb`] is a 330x222 neutral landscape PNG.
//! Both are deterministic and idempotent: the same inputs always resolve to
//! the same file, and an existing valid placeholder is never rewritten.
//!
//! # Blocking
//!
//! [`ImageStore::external`] performs blocking network I/O. Call it from a
//! worker thread, never directly from the UI thread.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::imageops::{resize, FilterType};
use image::{ImageFormat, ImageReader, Limits, Rgba, RgbaImage};
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use sha2::{Digest, Sha256};
use url::Url;

/// User agent sent on every external image request.
///
/// Tracks the package version in `app/Cargo.toml` (currently `0.1.0`).
pub const USER_AGENT: &str = concat!("Fokus/", env!("CARGO_PKG_VERSION"));

/// Maximum accepted image size, on the wire and in the cache (8 MiB).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Edge length of generated placeholder avatars in pixels.
pub const PLACEHOLDER_ICON_SIZE: u32 = 96;

/// Width of the generated thumbnail placeholder in pixels.
pub const PLACEHOLDER_THUMB_WIDTH: u32 = 330;

/// Height of the generated thumbnail placeholder in pixels.
pub const PLACEHOLDER_THUMB_HEIGHT: u32 = 222;

/// Longest accepted external URL in bytes, after trimming surrounding
/// whitespace.
pub const MAX_URL_LEN: usize = 8192;

/// Maximum number of redirects followed for one external request.
pub const MAX_REDIRECTS: usize = 4;

/// Maximum accepted image width or height in pixels.
pub const MAX_IMAGE_DIMENSION: u32 = 8192;

/// Maximum memory the image decoder may allocate while validating one image.
/// Kept conservative for mobile heaps: a full decode is performed before an
/// image is cached, and Slint will decode it again when displaying it.
pub const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

/// Timeout for an external image request (waiting for the response and each
/// body read).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout for establishing the TCP/TLS connection of an external request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Prefix of in-progress temporary files. Ignored by stats and eviction.
const TEMP_PREFIX: &str = ".tmp-";

/// PNG file signature (8 bytes).
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// JPEG start-of-image marker (`FF D8 FF`).
const JPEG_SIGNATURE: [u8; 3] = [0xFF, 0xD8, 0xFF];

/// Errors returned by the image cache. No variant carries a URL, host, query
/// string or credential, so formatting an error can never leak request data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// The URL is malformed, longer than [`MAX_URL_LEN`], uses a scheme other
    /// than `http`/`https`, has no host, or embeds a username/password.
    InvalidUrl,
    /// A cache key passed to [`ImageStore::cache_bytes`] was empty or blank.
    InvalidKey,
    /// The request failed before a usable response was received (DNS,
    /// connect, TLS, timeout, body read). The string is a short category such
    /// as `"timeout"`, `"connect"` or `"body"`, never a URL.
    Network(String),
    /// A redirect was rejected: too many hops, a target scheme other than
    /// `http`/`https`, a target without a host, or a target with embedded
    /// credentials.
    RedirectRejected,
    /// The server answered with a non-2xx HTTP status.
    Http { status: u16 },
    /// The image exceeds [`MAX_IMAGE_BYTES`].
    TooLarge { limit: usize },
    /// The bytes are not a PNG or JPEG image, or cannot be decoded within the
    /// configured limits. This also covers WebP/GIF/SVG/ICO, which are not
    /// supported by the decoders compiled into the app.
    UnsupportedImage,
    /// A local cache operation (mkdir/write/rename/read/remove) failed.
    Io(String),
    /// Encoding a generated placeholder PNG failed.
    Encode(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::InvalidUrl => f.write_str("invalid or unsupported image URL"),
            ImageError::InvalidKey => f.write_str("invalid image cache key"),
            ImageError::Network(kind) => write!(f, "image request failed ({kind})"),
            ImageError::RedirectRejected => f.write_str("image redirect rejected"),
            ImageError::Http { status } => write!(f, "image request returned HTTP {status}"),
            ImageError::TooLarge { limit } => {
                write!(f, "image exceeds the {limit} byte limit")
            }
            ImageError::UnsupportedImage => {
                f.write_str("data is not a supported PNG or JPEG image")
            }
            ImageError::Io(message) => write!(f, "image cache I/O error: {message}"),
            ImageError::Encode(message) => write!(f, "placeholder encoding failed: {message}"),
        }
    }
}

impl std::error::Error for ImageError {}

/// Number and total size of files in the image cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImageStats {
    /// Number of cached files (excluding in-progress temporary files).
    pub files: u64,
    /// Total size of those files in bytes.
    pub bytes: u64,
}

/// On-disk image cache plus placeholder generator.
///
/// `ImageStore` is `Send + Sync`; share it behind an `Arc` if several worker
/// threads fetch images for the same cache directory. It is not `Clone`
/// because it lazily owns one unauthenticated HTTP client.
pub struct ImageStore {
    cache_dir: PathBuf,
    client: OnceLock<Result<Client, ImageError>>,
}

impl fmt::Debug for ImageStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageStore")
            .field("cache_dir", &self.cache_dir)
            .finish_non_exhaustive()
    }
}

impl ImageStore {
    /// Opens (or creates) the image cache rooted at `cache_dir`.
    ///
    /// The root and its `external/`, `keys/` and `placeholders/`
    /// subdirectories are created eagerly on a best-effort basis; every write
    /// retries directory creation and reports failures as [`ImageError::Io`].
    /// `cache_dir` should be a dedicated image-cache directory (for example
    /// `<account-cache>/images`), because [`Self::clear`] removes everything
    /// inside the three managed subdirectories. Files the store does not know
    /// about directly under `cache_dir` are left untouched.
    pub fn new(cache_dir: PathBuf) -> Self {
        let store = Self {
            cache_dir,
            client: OnceLock::new(),
        };
        // `new` is infallible by contract; operations report I/O errors later.
        let _ = store.ensure_dirs();
        store
    }

    /// Returns the image cache root passed to [`Self::new`].
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    // ------------------------------------------------------------------
    // External (unauthenticated) image fetching
    // ------------------------------------------------------------------

    /// Returns the deterministic cache path for an external image URL.
    ///
    /// The key is the URL after trimming surrounding whitespace; the file name
    /// is the SHA-256 hex digest of that string. The returned path is where
    /// [`Self::external`] stores (or has stored) the image; use
    /// [`Self::external`] to make sure it actually exists.
    pub fn external_path(&self, url: &str) -> PathBuf {
        let key = sha256_hex(url.trim().as_bytes());
        self.external_dir().join(format!("{key}.img"))
    }

    /// Downloads an external image without credentials and caches it on disk.
    ///
    /// * The URL must be an absolute `http`/`https` URL without embedded
    ///   credentials. `data:`, `file:`, `ftp:`, `javascript:` and relative
    ///   URLs are rejected with [`ImageError::InvalidUrl`] before any network
    ///   activity.
    /// * A valid cached file is returned immediately without any request.
    /// * External requests use a dedicated blocking client (created lazily,
    ///   one per store) with the [`USER_AGENT`] header, a 15 s request timeout,
    ///   a 5 s connect timeout, no proxy, no cookie jar and no
    ///   `Authorization`/`Cookie`/`Referer` headers. It never shares the
    ///   Miniflux client or its token.
    /// * At most [`MAX_REDIRECTS`] redirects are followed, and only to
    ///   `http`/`https` targets with a host and no embedded credentials. A
    ///   redirect that is not followed (for example a `Location: file:` or
    ///   `data:` target, which the HTTP layer refuses to resolve) is rejected
    ///   with [`ImageError::RedirectRejected`] instead of being treated as a
    ///   successful response.
    /// * The body is read with a hard [`MAX_IMAGE_BYTES`] cap. A declared
    ///   `Content-Length` above the cap rejects the response before reading.
    /// * The bytes are sniffed and fully decoded as PNG or JPEG before
    ///   anything is written. Server `Content-Type` is ignored; a mislabeled
    ///   but valid image is accepted, while HTML, SVG, WebP, GIF and corrupt
    ///   PNG/JPEG data are rejected with [`ImageError::UnsupportedImage`].
    /// * On success the bytes are written to a temporary file in
    ///   `external/` and atomically renamed to [`Self::external_path`].
    ///   On failure no cache file or temporary file is left behind.
    ///
    /// This function blocks; call it from a worker thread. If the cached file
    /// is corrupt (invalid signature), it is removed and re-downloaded.
    pub fn external(&self, url: &str) -> Result<PathBuf, ImageError> {
        let parsed = validate_external_url(url)?;
        let path = self.external_path(url);
        if is_usable_image_file(&path) {
            return Ok(path);
        }
        // Drop a corrupt cache entry (best effort; a failed removal is retried
        // implicitly by the atomic rename below if the download succeeds).
        let _ = fs::remove_file(&path);

        let client = self.http_client()?;
        let response = client
            .get(parsed)
            .send()
            .map_err(|error| map_send_error(&error))?;
        let status = response.status();
        if !status.is_success() {
            // reqwest only hands back a redirect response unfollowed when the
            // Location could not be resolved to an http(s) URI (for example a
            // `file:` or `data:` target) or was missing. Treat redirect status
            // codes as rejected redirects; everything else is an HTTP error.
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Err(ImageError::RedirectRejected);
            }
            return Err(ImageError::Http {
                status: status.as_u16(),
            });
        }
        // Defense in depth: the redirect policy already enforces this.
        if !matches!(response.url().scheme(), "http" | "https") {
            return Err(ImageError::RedirectRejected);
        }
        let bytes = read_limited_body(response)?;
        validate_image_bytes(&bytes)?;
        self.atomic_write(&path, &bytes)?;
        Ok(path)
    }

    // ------------------------------------------------------------------
    // Keyed byte cache (authenticated feed icons and similar)
    // ------------------------------------------------------------------

    /// Returns the deterministic cache path for a keyed byte entry.
    ///
    /// `key` is hashed with SHA-256, so arbitrary strings are safe and can
    /// never escape `keys/`. This is the path [`Self::cache_bytes`] writes.
    pub fn cached_path(&self, key: &str) -> PathBuf {
        let hashed = sha256_hex(key.as_bytes());
        self.keys_dir().join(format!("{hashed}.img"))
    }

    /// Stores caller-supplied image bytes in the keyed cache and returns the
    /// cached path.
    ///
    /// This is intended for bytes fetched over an authenticated channel, such
    /// as a Miniflux feed icon (`GET /v1/feeds/{id}/icon`). Authentication is
    /// entirely the caller's responsibility: this API takes no headers or
    /// tokens and stores nothing but the image bytes.
    ///
    /// * `key` must not be empty or blank; it is hashed, so any other string
    ///   is accepted and cannot traverse directories.
    /// * The bytes must be a decodable PNG or JPEG within the same size,
    ///   dimension and allocation limits as [`Self::external`]; the full
    ///   payload is decoded before anything is written.
    /// * The file is written atomically; an existing entry for the same key is
    ///   replaced. If validation or writing fails, the previous file (if any)
    ///   is left untouched and no temporary file remains.
    /// * `ext` is an advisory hint from the caller (for example the server's
    ///   content type extension) and is intentionally **not** used for the
    ///   file name or decoder: the real format is sniffed from the bytes and
    ///   files are stored as `.img`. Passing a wrong or hostile `ext` therefore
    ///   cannot poison the cache or influence the path.
    pub fn cache_bytes(&self, key: &str, bytes: &[u8], ext: &str) -> Result<PathBuf, ImageError> {
        // Advisory only: the path is extension-independent and the decoder is
        // chosen by sniffing the validated bytes.
        let _ = ext;
        if key.trim().is_empty() {
            return Err(ImageError::InvalidKey);
        }
        validate_image_bytes(bytes)?;
        let path = self.cached_path(key);
        self.atomic_write(&path, bytes)?;
        Ok(path)
    }

    /// Returns the cache key used for a feed icon.
    ///
    /// Feed icons are regular keyed entries: [`Self::cache_feed_icon`],
    /// [`Self::feed_icon_path`] and
    /// `cache_bytes(&ImageStore::feed_icon_key(id), ..)` all agree on the same
    /// key and path.
    pub fn feed_icon_key(feed_id: i64) -> String {
        format!("feed-icon-{feed_id}")
    }

    /// Returns the deterministic cache path for a feed icon.
    ///
    /// The file may not exist yet; check with `exists()` or call
    /// [`Self::cache_feed_icon`] first. A feed icon whose bytes change keeps
    /// the same path (the file is atomically replaced).
    pub fn feed_icon_path(&self, feed_id: i64) -> PathBuf {
        self.cached_path(&Self::feed_icon_key(feed_id))
    }

    /// Stores a feed icon's bytes (already fetched through the authenticated
    /// Miniflux API) and returns [`Self::feed_icon_path`].
    ///
    /// Equivalent to
    /// `cache_bytes(&ImageStore::feed_icon_key(feed_id), bytes, "")`.
    /// Authentication stays with the caller; no token or header is accepted
    /// or stored here.
    pub fn cache_feed_icon(&self, feed_id: i64, bytes: &[u8]) -> Result<PathBuf, ImageError> {
        self.cache_bytes(&Self::feed_icon_key(feed_id), bytes, "")
    }

    // ------------------------------------------------------------------
    // Placeholders
    // ------------------------------------------------------------------

    /// Returns the deterministic cache path for a placeholder avatar.
    ///
    /// The path depends on what is actually drawn: the uppercase ASCII
    /// monogram (or the neutral fallback mark) and the palette entry selected
    /// by `seed`. Labels that resolve to the same glyph and color share one
    /// file. The file may not exist yet.
    pub fn placeholder_icon_path(&self, label: &str, seed: usize) -> PathBuf {
        let key = avatar_cache_key(label, seed);
        self.placeholders_dir()
            .join(format!("icon-{}.png", sha256_hex(key.as_bytes())))
    }

    /// Generates (or reuses) a 96x96 PNG avatar for `label`.
    ///
    /// The background is picked from the fixed [`ICON_PALETTE`] by
    /// `seed % 12`, with a white monogram: the first ASCII letter/digit in
    /// `label` (preferring the first character), uppercased, drawn with a
    /// built-in 5x7 font. Labels without any ASCII letter/digit get a neutral
    /// RSS-style mark instead (see the module docs). The result is
    /// deterministic and idempotent: an existing valid PNG at
    /// [`Self::placeholder_icon_path`] is returned without rewriting it.
    pub fn placeholder_icon(&self, label: &str, seed: usize) -> Result<PathBuf, ImageError> {
        let path = self.placeholder_icon_path(label, seed);
        if is_usable_png_file(&path) {
            return Ok(path);
        }
        let bytes = render_placeholder_icon(label, seed)?;
        self.atomic_write(&path, &bytes)?;
        Ok(path)
    }

    /// Returns the cache path of the neutral thumbnail placeholder.
    pub fn placeholder_thumb_path(&self) -> PathBuf {
        self.placeholders_dir().join("thumb.png")
    }

    /// Generates (or reuses) the 330x222 neutral thumbnail placeholder PNG.
    ///
    /// The image is an opaque, muted landscape (sun and two mountains) that
    /// works as an empty image/thumbnail slot. It is deterministic and
    /// idempotent: an existing valid PNG at [`Self::placeholder_thumb_path`]
    /// is returned without rewriting it.
    pub fn placeholder_thumb(&self) -> Result<PathBuf, ImageError> {
        let path = self.placeholder_thumb_path();
        if is_usable_png_file(&path) {
            return Ok(path);
        }
        let bytes = encode_png(&draw_thumbnail())?;
        self.atomic_write(&path, &bytes)?;
        Ok(path)
    }

    // ------------------------------------------------------------------
    // Cache management
    // ------------------------------------------------------------------

    /// Counts the files and bytes in the image cache.
    ///
    /// Only the managed `external/`, `keys/` and `placeholders/`
    /// subdirectories are counted. In-progress `.tmp-*` files and entries
    /// that cannot be read are ignored, so this method is infallible.
    pub fn stats(&self) -> ImageStats {
        let mut stats = ImageStats::default();
        for file in self.cache_files() {
            stats.files += 1;
            stats.bytes = stats.bytes.saturating_add(file.len);
        }
        stats
    }

    /// Removes all cached images and placeholders.
    ///
    /// The managed subdirectories are removed and recreated empty; files
    /// directly under `cache_dir` that the store does not own are left alone.
    /// In-progress temporary files are removed as well. The operation is
    /// idempotent and safe on an empty or missing cache. Placeholders are
    /// regenerated on their next request.
    pub fn clear(&self) -> Result<(), ImageError> {
        for dir in self.owned_dirs() {
            match fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error(error)),
            }
            fs::create_dir_all(&dir).map_err(io_error)?;
        }
        Ok(())
    }

    /// Evicts the oldest cached files (by modification time, then path) until
    /// the cache occupies at most `max_bytes` bytes.
    ///
    /// * `max_bytes == 0` means “no limit” and removes nothing, so the
    ///   settings screen's “不限” option can be passed through as `0` without
    ///   any risk of wiping the cache. Use [`Self::clear`] to empty it.
    /// * All managed files are eligible, including placeholders (they are
    ///   regenerated on demand). In-progress `.tmp-*` files are neither
    ///   counted nor evicted.
    /// * Returns the number of files removed. A file that disappears
    ///   concurrently counts as removed. A local removal error stops the
    ///   sweep and is returned as [`ImageError::Io`]; files already removed
    ///   stay removed.
    ///
    /// Ties in modification time are broken by path so repeated calls are
    /// deterministic.
    pub fn enforce_limit(&self, max_bytes: u64) -> Result<usize, ImageError> {
        if max_bytes == 0 {
            return Ok(0);
        }
        let mut files = self.cache_files();
        let mut total: u64 = files.iter().map(|file| file.len).sum();
        if total <= max_bytes {
            return Ok(0);
        }
        files.sort_by(|left, right| {
            left.modified
                .cmp(&right.modified)
                .then_with(|| left.path.cmp(&right.path))
        });
        let mut removed = 0usize;
        for file in files {
            if total <= max_bytes {
                break;
            }
            match fs::remove_file(&file.path) {
                Ok(()) => {
                    total = total.saturating_sub(file.len);
                    removed += 1;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    total = total.saturating_sub(file.len);
                    removed += 1;
                }
                Err(error) => return Err(io_error(error)),
            }
        }
        Ok(removed)
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    fn external_dir(&self) -> PathBuf {
        self.cache_dir.join("external")
    }

    fn keys_dir(&self) -> PathBuf {
        self.cache_dir.join("keys")
    }

    fn placeholders_dir(&self) -> PathBuf {
        self.cache_dir.join("placeholders")
    }

    fn owned_dirs(&self) -> [PathBuf; 3] {
        [self.external_dir(), self.keys_dir(), self.placeholders_dir()]
    }

    fn ensure_dirs(&self) -> Result<(), ImageError> {
        for dir in self.owned_dirs() {
            fs::create_dir_all(&dir).map_err(io_error)?;
        }
        Ok(())
    }

    fn http_client(&self) -> Result<&Client, ImageError> {
        let slot = self.client.get_or_init(build_http_client);
        slot.as_ref().map_err(|error| error.clone())
    }

    /// Writes `bytes` to a uniquely named temporary file in the destination
    /// directory and renames it over `final_path`. On any failure the
    /// temporary file is removed and the previous file, if any, is untouched.
    fn atomic_write(&self, final_path: &Path, bytes: &[u8]) -> Result<(), ImageError> {
        let parent = final_path
            .parent()
            .ok_or_else(|| ImageError::Io("cache path has no parent directory".into()))?;
        fs::create_dir_all(parent).map_err(io_error)?;

        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let temp_name = format!(
            "{TEMP_PREFIX}{}-{}-{nonce}.part",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let temp_path = parent.join(temp_name);

        let write_result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(bytes)?;
            file.flush()?;
            // Close before renaming so Windows can replace the destination.
            drop(file);
            fs::rename(&temp_path, final_path)?;
            Ok(())
        })();

        match write_result {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                Err(io_error(error))
            }
        }
    }

    /// Lists regular files in the managed directories, ignoring temporary
    /// files. Unreadable directories/entries are skipped.
    fn cache_files(&self) -> Vec<CacheFile> {
        let mut files = Vec::new();
        for dir in self.owned_dirs() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(TEMP_PREFIX) {
                    continue;
                }
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if !file_type.is_file() {
                    continue;
                }
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
                files.push(CacheFile {
                    path: entry.path(),
                    len: metadata.len(),
                    modified,
                });
            }
        }
        files
    }
}

/// One cached file discovered by [`ImageStore::cache_files`].
struct CacheFile {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

// ----------------------------------------------------------------------
// HTTP client, URL and response handling
// ----------------------------------------------------------------------

/// Builds the dedicated, credential-free client used for external images.
fn build_http_client() -> Result<Client, ImageError> {
    Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(redirect_policy())
        .no_proxy()
        .build()
        .map_err(|_| ImageError::Network("client init".into()))
}

/// Redirect policy: cap the hop count and only follow plain `http`/`https`
/// targets that have a host and no embedded credentials.
fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let target = attempt.url();
        if !matches!(target.scheme(), "http" | "https") {
            return attempt.error("redirect scheme rejected");
        }
        if target.host_str().is_none()
            || !target.username().is_empty()
            || target.password().is_some()
        {
            return attempt.error("redirect target rejected");
        }
        attempt.follow()
    })
}

/// Validates an external image URL before any network or cache activity.
fn validate_external_url(raw: &str) -> Result<Url, ImageError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LEN {
        return Err(ImageError::InvalidUrl);
    }
    let url = Url::parse(trimmed).map_err(|_| ImageError::InvalidUrl)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ImageError::InvalidUrl);
    }
    if url.host_str().is_none() {
        return Err(ImageError::InvalidUrl);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ImageError::InvalidUrl);
    }
    Ok(url)
}

/// Maps a reqwest error to a sanitized category without the request URL.
fn map_send_error(error: &reqwest::Error) -> ImageError {
    if error.is_redirect() || error.is_builder() {
        // A custom redirect rejection, or an unparseable/invalid Location.
        ImageError::RedirectRejected
    } else if error.is_timeout() {
        ImageError::Network("timeout".into())
    } else if error.is_connect() {
        ImageError::Network("connect".into())
    } else if error.is_body() || error.is_decode() {
        ImageError::Network("body".into())
    } else {
        ImageError::Network("request".into())
    }
}

/// Reads a response body up to [`MAX_IMAGE_BYTES`], rejecting anything larger.
fn read_limited_body(response: Response) -> Result<Vec<u8>, ImageError> {
    // `content_length()` is body-aware but can be `None` with decompression;
    // also inspect the raw header so an oversized declared body is rejected
    // before it is read.
    let declared = response.content_length().or_else(|| {
        response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
    });
    if let Some(length) = declared {
        if length > MAX_IMAGE_BYTES as u64 {
            return Err(ImageError::TooLarge {
                limit: MAX_IMAGE_BYTES,
            });
        }
    }

    let mut body = Vec::with_capacity(declared.unwrap_or(0).min(MAX_IMAGE_BYTES as u64) as usize);
    let mut limited = response.take(MAX_IMAGE_BYTES as u64 + 1);
    limited.read_to_end(&mut body).map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut {
            ImageError::Network("timeout".into())
        } else {
            ImageError::Network("body".into())
        }
    })?;
    if body.len() > MAX_IMAGE_BYTES {
        return Err(ImageError::TooLarge {
            limit: MAX_IMAGE_BYTES,
        });
    }
    Ok(body)
}

// ----------------------------------------------------------------------
// Image validation and small file helpers
// ----------------------------------------------------------------------

/// Sniffs and fully decodes `bytes`, accepting only PNG and JPEG images.
///
/// The decode is bounded by [`MAX_IMAGE_DIMENSION`] and
/// [`MAX_DECODE_ALLOC_BYTES`] so a tiny compressed image cannot allocate
/// unbounded memory. The decoded pixels are discarded; only validation
/// matters here.
fn validate_image_bytes(bytes: &[u8]) -> Result<ImageFormat, ImageError> {
    if bytes.is_empty() {
        return Err(ImageError::UnsupportedImage);
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ImageError::TooLarge {
            limit: MAX_IMAGE_BYTES,
        });
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ImageError::UnsupportedImage)?;
    let format = reader.format().ok_or(ImageError::UnsupportedImage)?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err(ImageError::UnsupportedImage);
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);
    reader.decode().map_err(|_| ImageError::UnsupportedImage)?;
    Ok(format)
}

/// Returns the first eight bytes of a regular file.
///
/// Symlinks are not followed and non-regular files are rejected, so a cache
/// entry can never point outside the cache. A missing file, a file shorter
/// than eight bytes and an unreadable file all yield `None`.
fn read_file_head(path: &Path) -> Option<[u8; 8]> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() < 8 {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut head = [0u8; 8];
    file.read_exact(&mut head).ok()?;
    Some(head)
}

/// True when the file name matches our PNG signature. Used for placeholders.
fn is_usable_png_file(path: &Path) -> bool {
    matches!(read_file_head(path), Some(head) if head == PNG_SIGNATURE)
}

/// True when the file starts like a PNG or JPEG. Used for downloaded images.
fn is_usable_image_file(path: &Path) -> bool {
    match read_file_head(path) {
        Some(head) => head.starts_with(&PNG_SIGNATURE) || head.starts_with(&JPEG_SIGNATURE),
        None => false,
    }
}

fn io_error(error: std::io::Error) -> ImageError {
    ImageError::Io(error.to_string())
}

/// Lowercase hex SHA-256 digest.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// ----------------------------------------------------------------------
// Placeholder rendering
// ----------------------------------------------------------------------

/// Supersampling factor for antialiased avatar rendering.
const AVATAR_SUPERSAMPLE: u32 = 4;

/// Supersampling factor for the thumbnail placeholder.
const THUMB_SUPERSAMPLE: u32 = 3;

/// Fixed avatar palette. Every entry is dark enough for white text (at least
/// roughly 4.5:1 contrast); colors are picked by `seed % ICON_PALETTE.len()`.
pub const ICON_PALETTE: [[u8; 3]; 12] = [
    [0x26, 0x5C, 0xE8], // #265CE8 — design accent blue
    [0x0F, 0x76, 0x6E], // #0F766E — teal
    [0x18, 0x79, 0x4E], // #18794E — green
    [0xB4, 0x23, 0x18], // #B42318 — red
    [0x69, 0x41, 0xC6], // #6941C6 — purple
    [0xB4, 0x53, 0x09], // #B45309 — amber
    [0x0E, 0x74, 0x90], // #0E7490 — cyan
    [0xBE, 0x18, 0x5D], // #BE185D — pink
    [0x47, 0x55, 0x69], // #475569 — slate
    [0x37, 0x30, 0xA3], // #3730A3 — indigo
    [0x4D, 0x7C, 0x0F], // #4D7C0F — olive
    [0x9A, 0x34, 0x12], // #9A3412 — burnt orange
];

/// Avatar foreground: white on every palette entry.
const AVATAR_FOREGROUND: Rgba<u8> = Rgba([0xFF, 0xFF, 0xFF, 0xFF]);

/// Thumbnail placeholder colors: muted, cool neutrals that read as an empty
/// image slot on the light UI.
const THUMB_BACKGROUND: [u8; 3] = [0xEC, 0xEF, 0xF4];
const THUMB_SUN: [u8; 3] = [0xD9, 0xDF, 0xE7];
const THUMB_FAR_MOUNTAIN: [u8; 3] = [0xD5, 0xDB, 0xE4];
const THUMB_NEAR_MOUNTAIN: [u8; 3] = [0xC5, 0xCD, 0xD8];

/// Picks the monogram character for `label`, or `None` when there is no ASCII
/// letter or digit to draw.
///
/// The first character wins when it is an ASCII letter/digit; otherwise the
/// first ASCII letter/digit anywhere in the label is used (so `"@fokus"` and
/// `"IT之家"` still yield `F` and `I`). Labels consisting only of non-ASCII
/// characters (for example a pure Chinese source name) have no glyph without
/// a font rasterizer and use the fallback mark instead.
fn avatar_glyph(label: &str) -> Option<char> {
    let trimmed = label.trim();
    if let Some(first) = trimmed.chars().next() {
        if first.is_ascii_alphanumeric() {
            return Some(first.to_ascii_uppercase());
        }
    }
    trimmed
        .chars()
        .find(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_uppercase())
}

/// Cache key for a placeholder avatar: derived from what is actually drawn
/// (glyph and palette entry), so identical images share one file.
fn avatar_cache_key(label: &str, seed: usize) -> String {
    let palette_index = seed % ICON_PALETTE.len();
    match avatar_glyph(label) {
        Some(glyph) => format!("glyph-{glyph}-{palette_index}"),
        None => format!("rss-{palette_index}"),
    }
}

fn render_placeholder_icon(label: &str, seed: usize) -> Result<Vec<u8>, ImageError> {
    let palette_index = seed % ICON_PALETTE.len();
    let background = ICON_PALETTE[palette_index];
    let image = draw_avatar(background, avatar_glyph(label));
    encode_png(&image)
}

fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, ImageError> {
    let mut cursor = Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|error| ImageError::Encode(error.to_string()))?;
    Ok(cursor.into_inner())
}

/// Renders the avatar at [`AVATAR_SUPERSAMPLE`]x and downscales it for
/// antialiased rounded corners.
fn draw_avatar(background: [u8; 3], glyph: Option<char>) -> RgbaImage {
    let scale = AVATAR_SUPERSAMPLE;
    let size = PLACEHOLDER_ICON_SIZE * scale;
    // Transparent corners keep the background RGB so downscaling does not
    // produce a dark fringe around the rounded square.
    let mut image = RgbaImage::from_pixel(
        size,
        size,
        Rgba([background[0], background[1], background[2], 0]),
    );

    let half = size as f32 / 2.0;
    let radius = PLACEHOLDER_ICON_SIZE as f32 * 0.23 * scale as f32;
    let inner = half - radius;
    let opaque = Rgba([background[0], background[1], background[2], 255]);
    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) - half;
            let py = (y as f32 + 0.5) - half;
            let qx = (px.abs() - inner).max(0.0);
            let qy = (py.abs() - inner).max(0.0);
            if qx * qx + qy * qy <= radius * radius {
                image.put_pixel(x, y, opaque);
            }
        }
    }

    match glyph {
        Some(glyph) => draw_glyph(&mut image, glyph, AVATAR_FOREGROUND),
        None => draw_rss_mark(&mut image, AVATAR_FOREGROUND),
    }

    resize(
        &image,
        PLACEHOLDER_ICON_SIZE,
        PLACEHOLDER_ICON_SIZE,
        FilterType::Triangle,
    )
}

/// Draws a centered white monogram from the built-in 5x7 bitmap font.
///
/// Each font cell is 6 target pixels (24 high-resolution pixels), giving a
/// 30x42 glyph inside the 96x96 avatar.
fn draw_glyph(image: &mut RgbaImage, glyph: char, color: Rgba<u8>) {
    let Some(rows) = glyph_rows(glyph) else {
        draw_rss_mark(image, color);
        return;
    };
    const CELL: u32 = 6 * AVATAR_SUPERSAMPLE;
    let width = 5 * CELL;
    let height = 7 * CELL;
    let size = image.width();
    let x0 = (size - width) / 2;
    let y0 = (size - height) / 2;
    for (row, line) in rows.iter().enumerate() {
        for (column, cell) in line.bytes().enumerate() {
            if cell != b'#' {
                continue;
            }
            let px = x0 + column as u32 * CELL;
            let py = y0 + row as u32 * CELL;
            for yy in py..py + CELL {
                for xx in px..px + CELL {
                    image.put_pixel(xx, yy, color);
                }
            }
        }
    }
}

/// Draws the neutral fallback mark used when a label has no ASCII glyph: a
/// dot with two arcs in the lower-left corner, resembling an RSS/source icon.
fn draw_rss_mark(image: &mut RgbaImage, color: Rgba<u8>) {
    let scale = AVATAR_SUPERSAMPLE as f32;
    let center_x = 34.0 * scale;
    let center_y = 62.0 * scale;
    let dot_radius = 5.5 * scale;
    let inner_radius = 16.0 * scale;
    let outer_radius = 30.0 * scale;
    let half_stroke = 2.75 * scale;
    for y in 0..image.height() {
        for x in 0..image.width() {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - center_x;
            let dy = fy - center_y;
            let distance = (dx * dx + dy * dy).sqrt();
            let in_dot = distance <= dot_radius;
            let in_quadrant = dx >= 0.0 && dy <= 0.0;
            let on_arc = in_quadrant
                && ((distance - inner_radius).abs() <= half_stroke
                    || (distance - outer_radius).abs() <= half_stroke);
            if in_dot || on_arc {
                image.put_pixel(x, y, color);
            }
        }
    }
}

/// Returns the seven rows (top to bottom, five cells each, `#` = ink) of the
/// built-in monogram font for `glyph` (`A-Z`, `0-9`; lowercase is folded to
/// uppercase). Returns `None` for characters the font does not cover.
fn glyph_rows(glyph: char) -> Option<[&'static str; 7]> {
    let raw = match glyph.to_ascii_uppercase() {
        'A' => ".###./#...#/#...#/#####/#...#/#...#/#...#",
        'B' => "####./#...#/#...#/####./#...#/#...#/####.",
        'C' => ".###./#...#/#..../#..../#..../#...#/.###.",
        'D' => "####./#...#/#...#/#...#/#...#/#...#/####.",
        'E' => "#####/#..../#..../####./#..../#..../#####",
        'F' => "#####/#..../#..../####./#..../#..../#....",
        'G' => ".###./#...#/#..../#.###/#...#/#...#/.###.",
        'H' => "#...#/#...#/#...#/#####/#...#/#...#/#...#",
        'I' => "#####/..#../..#../..#../..#../..#../#####",
        'J' => "..###/....#/....#/....#/....#/#...#/.###.",
        'K' => "#...#/#..#./#.#../##.../#.#../#..#./#...#",
        'L' => "#..../#..../#..../#..../#..../#..../#####",
        'M' => "#...#/##.##/#.#.#/#.#.#/#...#/#...#/#...#",
        'N' => "#...#/##..#/#.#.#/#..##/#...#/#...#/#...#",
        'O' => ".###./#...#/#...#/#...#/#...#/#...#/.###.",
        'P' => "####./#...#/#...#/####./#..../#..../#....",
        'Q' => ".###./#...#/#...#/#...#/#.#.#/#..#./.##.#",
        'R' => "####./#...#/#...#/####./#.#../#..#./#...#",
        'S' => ".####/#..../#..../.###./....#/....#/####.",
        'T' => "#####/..#../..#../..#../..#../..#../..#..",
        'U' => "#...#/#...#/#...#/#...#/#...#/#...#/.###.",
        'V' => "#...#/#...#/#...#/#...#/#...#/.#.#./..#..",
        'W' => "#...#/#...#/#...#/#.#.#/#.#.#/##.##/#...#",
        'X' => "#...#/#...#/.#.#./..#../.#.#./#...#/#...#",
        'Y' => "#...#/#...#/.#.#./..#../..#../..#../..#..",
        'Z' => "#####/....#/...#./..#../.#.../#..../#####",
        '0' => ".###./#...#/#..##/#.#.#/##..#/#...#/.###.",
        '1' => "..#../.##../..#../..#../..#../..#../.###.",
        '2' => ".###./#...#/....#/...#./..#../.#.../#####",
        '3' => "####./....#/....#/.###./....#/....#/####.",
        '4' => "...#./..##./.#.#./#..#./#####/...#./...#.",
        '5' => "#####/#..../####./....#/....#/#...#/.###.",
        '6' => ".###./#..../#..../####./#...#/#...#/.###.",
        '7' => "#####/....#/...#./..#../.#.../.#.../.#...",
        '8' => ".###./#...#/#...#/.###./#...#/#...#/.###.",
        '9' => ".###./#...#/#...#/.####/....#/....#/.###.",
        _ => return None,
    };
    let mut rows = [""; 7];
    let mut split = raw.split('/');
    for row in &mut rows {
        *row = split.next()?;
    }
    if split.next().is_some() || rows.iter().any(|row| row.len() != 5) {
        return None;
    }
    Some(rows)
}

/// Renders the 330x222 neutral thumbnail placeholder at
/// [`THUMB_SUPERSAMPLE`]x and downscales it for antialiased edges.
fn draw_thumbnail() -> RgbaImage {
    let scale = THUMB_SUPERSAMPLE;
    let width = PLACEHOLDER_THUMB_WIDTH * scale;
    let height = PLACEHOLDER_THUMB_HEIGHT * scale;
    let background = Rgba([
        THUMB_BACKGROUND[0],
        THUMB_BACKGROUND[1],
        THUMB_BACKGROUND[2],
        255,
    ]);
    let mut image = RgbaImage::from_pixel(width, height, background);

    // Landscape in 330x222 target coordinates.
    let far = [(0.0_f32, 222.0_f32), (104.0, 84.0), (220.0, 222.0)];
    let near = [(110.0_f32, 222.0_f32), (222.0, 112.0), (330.0, 222.0)];
    let sun_center = (252.0_f32, 66.0_f32);
    let sun_radius = 17.0_f32;
    let scale_f = scale as f32;

    for y in 0..height {
        for x in 0..width {
            let px = (x as f32 + 0.5) / scale_f;
            let py = (y as f32 + 0.5) / scale_f;
            let color = if point_in_triangle((px, py), &near) {
                THUMB_NEAR_MOUNTAIN
            } else if point_in_triangle((px, py), &far) {
                THUMB_FAR_MOUNTAIN
            } else {
                let dx = px - sun_center.0;
                let dy = py - sun_center.1;
                if dx * dx + dy * dy <= sun_radius * sun_radius {
                    THUMB_SUN
                } else {
                    THUMB_BACKGROUND
                }
            };
            image.put_pixel(x, y, Rgba([color[0], color[1], color[2], 255]));
        }
    }

    resize(
        &image,
        PLACEHOLDER_THUMB_WIDTH,
        PLACEHOLDER_THUMB_HEIGHT,
        FilterType::Triangle,
    )
}

/// Point-in-triangle test using half-plane signs (boundary counts as inside).
fn point_in_triangle(point: (f32, f32), triangle: &[(f32, f32); 3]) -> bool {
    let (x, y) = point;
    let (ax, ay) = triangle[0];
    let (bx, by) = triangle[1];
    let (cx, cy) = triangle[2];
    let d1 = (x - bx) * (ay - by) - (ax - bx) * (y - by);
    let d2 = (x - cx) * (by - cy) - (bx - cx) * (y - cy);
    let d3 = (x - ax) * (cy - ay) - (cx - ax) * (y - ay);
    let has_negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_negative && has_positive)
}

// ----------------------------------------------------------------------
// Tests
// ----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{BufRead, BufReader};
    use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use image::{Rgb, RgbImage};

    // ------------------------------------------------------------------
    // Test fixtures: temporary directories and a local mock HTTP server
    // ------------------------------------------------------------------

    /// Self-cleaning temporary directory under the OS temp dir (never in the
    /// repository).
    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "fokus-images-test-{}-{id}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create test directory");
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn new_store() -> (TestDir, ImageStore) {
        let dir = TestDir::new();
        let store = ImageStore::new(dir.path.join("nested").join("images"));
        (dir, store)
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// Tiny RGBA PNG fixture encoded by the `image` crate.
    fn png_bytes(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let image = RgbaImage::from_pixel(
            width,
            height,
            Rgba([color[0], color[1], color[2], 0xFF]),
        );
        let mut cursor = Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, ImageFormat::Png)
            .expect("encode PNG fixture");
        cursor.into_inner()
    }

    /// Tiny RGB JPEG fixture encoded by the `image` crate.
    fn jpeg_bytes(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let image = RgbImage::from_pixel(width, height, Rgb(color));
        let mut cursor = Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, ImageFormat::Jpeg)
            .expect("encode JPEG fixture");
        cursor.into_inner()
    }

    fn decode_bytes(bytes: &[u8]) -> image::DynamicImage {
        image::load_from_memory(bytes).expect("cached bytes must decode")
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open for set_modified");
        file.set_modified(time).expect("set_modified");
    }

    // ------------------------------------------------------------------
    // Local mock HTTP server (127.0.0.1 only, no external network)
    // ------------------------------------------------------------------

    type Handler = Arc<dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync>;

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
    }

    impl RecordedRequest {
        /// Request target without query string or fragment.
        fn path(&self) -> &str {
            self.target
                .split(['?', '#'])
                .next()
                .unwrap_or("")
        }

        /// Case-insensitive header lookup. Header names are stored lowercased.
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }

        fn host(&self) -> &str {
            self.header("host").unwrap_or("127.0.0.1")
        }
    }

    #[derive(Clone)]
    struct MockResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        /// When set, sent as `Content-Length` even if `body` is shorter
        /// (used to test early rejection of oversized declared bodies).
        declared_length: Option<usize>,
        chunked: bool,
    }

    impl MockResponse {
        fn new(status: u16, content_type: &str, body: impl AsRef<[u8]>) -> Self {
            let mut headers = Vec::new();
            if !content_type.is_empty() {
                headers.push(("Content-Type".to_string(), content_type.to_string()));
            }
            Self {
                status,
                headers,
                body: body.as_ref().to_vec(),
                declared_length: None,
                chunked: false,
            }
        }

        fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        fn content_length(mut self, length: usize) -> Self {
            self.declared_length = Some(length);
            self
        }

        fn chunked(mut self) -> Self {
            self.chunked = true;
            self
        }
    }

    struct MockServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        accept: Option<JoinHandle<()>>,
        workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    }

    impl MockServer {
        /// Starts a loopback HTTP/1.1 server. Each connection serves exactly
        /// one request and closes.
        fn start(handler: impl Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock HTTP server");
            listener
                .set_nonblocking(true)
                .expect("nonblocking mock listener");
            let addr = listener.local_addr().expect("mock server address");
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
            let handler: Handler = Arc::new(handler);

            let accept = {
                let stop = Arc::clone(&stop);
                let requests = Arc::clone(&requests);
                let workers = Arc::clone(&workers);
                thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                // On Windows an accepted socket can inherit the
                                // listener's nonblocking mode; force blocking so
                                // large chunked bodies are written completely.
                                let _ = stream.set_nonblocking(false);
                                let handler = Arc::clone(&handler);
                                let requests = Arc::clone(&requests);
                                let worker = thread::spawn(move || {
                                    let _ = handle_connection(stream, &handler, &requests);
                                });
                                if let Ok(mut guard) = workers.lock() {
                                    guard.push(worker);
                                }
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(2));
                            }
                            Err(_) => break,
                        }
                    }
                })
            };

            Self {
                addr,
                stop,
                requests,
                accept: Some(accept),
                workers,
            }
        }

        fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.requests.lock().expect("requests lock").clone()
        }

        fn count_for_path(&self, path: &str) -> usize {
            self.requests()
                .iter()
                .filter(|request| request.path() == path)
                .count()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(accept) = self.accept.take() {
                let _ = accept.join();
            }
            let workers: Vec<JoinHandle<()>> = match self.workers.lock() {
                Ok(mut guard) => std::mem::take(&mut *guard),
                Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
            };
            for worker in workers {
                let _ = worker.join();
            }
        }
    }

    fn handle_connection(
        mut stream: TcpStream,
        handler: &Handler,
        requests: &Mutex<Vec<RecordedRequest>>,
    ) -> std::io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut reader = BufReader::new(stream.try_clone()?);

        let mut request_line = String::new();
        if reader.read_line(&mut request_line)? == 0 {
            return Ok(());
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();

        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }

        let recorded = RecordedRequest {
            method,
            target,
            headers,
        };
        if let Ok(mut guard) = requests.lock() {
            guard.push(recorded.clone());
        }
        let response = handler(&recorded);
        let _ = write_response(&mut stream, &response);
        let _ = stream.shutdown(Shutdown::Both);
        Ok(())
    }

    fn write_response(stream: &mut TcpStream, response: &MockResponse) -> std::io::Result<()> {
        let reason = match response.status {
            200 => "OK",
            302 => "Found",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Status",
        };
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nConnection: close\r\n",
            response.status, reason
        );
        for (name, value) in &response.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        let length = response.declared_length.unwrap_or(response.body.len());
        if response.chunked {
            head.push_str("Transfer-Encoding: chunked\r\n");
        } else {
            head.push_str(&format!("Content-Length: {length}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        if response.chunked {
            for chunk in response.body.chunks(64 * 1024) {
                stream.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())?;
                stream.write_all(chunk)?;
                stream.write_all(b"\r\n")?;
            }
            stream.write_all(b"0\r\n\r\n")?;
        } else {
            stream.write_all(&response.body)?;
        }
        stream.flush()
    }

    fn redirect_to(request: &RecordedRequest, target: &str) -> MockResponse {
        let location = if target.starts_with('/') {
            format!("http://{}{}", request.host(), target)
        } else {
            target.to_string()
        };
        MockResponse::new(302, "text/plain", b"").header("Location", &location)
    }

    /// Routes used by most tests. Only `/chain/*` and redirect targets vary.
    fn standard_handler(request: &RecordedRequest) -> MockResponse {
        match request.path() {
            "/image.png" => MockResponse::new(200, "image/png", png_bytes(8, 6, [0x26, 0x5C, 0xE8])),
            "/photo.jpg" => MockResponse::new(200, "image/jpeg", jpeg_bytes(8, 6, [0xB4, 0x53, 0x09])),
            // Valid PNG served with a misleading / missing Content-Type.
            "/mislabeled-image" => {
                MockResponse::new(200, "text/plain", png_bytes(8, 6, [0x26, 0x5C, 0xE8]))
            }
            "/untyped-image" => {
                MockResponse::new(200, "", png_bytes(8, 6, [0x26, 0x5C, 0xE8]))
            }
            "/missing" => MockResponse::new(404, "text/plain", b"not found"),
            "/server-error" => MockResponse::new(500, "text/plain", b"boom"),
            "/not-image" => MockResponse::new(
                200,
                "text/html; charset=utf-8",
                b"<!doctype html><html><body>hello</body></html>",
            ),
            "/svg-image" => MockResponse::new(
                200,
                "image/svg+xml",
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
            ),
            "/bad-png" => {
                MockResponse::new(200, "image/png", b"\x89PNG\r\n\x1a\nnot actually a png")
            }
            "/gif-image" => MockResponse::new(
                200,
                "image/gif",
                b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;",
            ),
            "/webp-image" => MockResponse::new(
                200,
                "image/webp",
                b"RIFF\x1a\x00\x00\x00WEBPVP8 \x0e\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            ),
            "/large-length" => MockResponse::new(200, "image/png", png_bytes(8, 6, [0, 0, 0]))
                .content_length(MAX_IMAGE_BYTES + 1),
            "/large-stream" => MockResponse::new(
                200,
                "image/png",
                vec![0u8; MAX_IMAGE_BYTES + 1024],
            )
            .chunked(),
            "/junk-at-limit" => MockResponse::new(200, "image/png", vec![0u8; MAX_IMAGE_BYTES]),
            "/redirect-file" => redirect_to(request, "file:///C:/Windows/win.ini"),
            "/redirect-data" => redirect_to(request, "data:image/png;base64,iVBORw0KGgo="),
            "/redirect-ftp" => redirect_to(request, "ftp://127.0.0.1/secret.png"),
            "/redirect-loop" => redirect_to(request, "/redirect-loop"),
            "/redirect-userinfo" => {
                redirect_to(request, &format!("http://user:secret@{}/image.png", request.host()))
            }
            path if path.starts_with("/chain/") => {
                let step: u32 = path
                    .trim_start_matches("/chain/")
                    .parse()
                    .unwrap_or(u32::MAX);
                if step >= 5 {
                    MockResponse::new(200, "image/png", png_bytes(8, 6, [0x18, 0x79, 0x4E]))
                } else {
                    redirect_to(request, &format!("/chain/{}", step + 1))
                }
            }
            _ => MockResponse::new(404, "text/plain", b"unknown route"),
        }
    }

    // ------------------------------------------------------------------
    // Construction and layout
    // ------------------------------------------------------------------

    #[test]
    fn new_creates_layout_and_store_is_send_sync() {
        let dir = TestDir::new();
        let root = dir.path.join("deep").join("images");
        let store = ImageStore::new(root.clone());

        assert_eq!(store.cache_dir(), root.as_path());
        assert!(root.is_dir());
        assert!(store.external_dir().is_dir());
        assert!(store.keys_dir().is_dir());
        assert!(store.placeholders_dir().is_dir());
        assert_eq!(store.stats(), ImageStats { files: 0, bytes: 0 });
        assert_eq!(
            dir_entries(&root),
            vec!["external".to_string(), "keys".to_string(), "placeholders".to_string()]
        );

        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ImageStore>();
        assert!(format!("{store:?}").contains("ImageStore"));
    }

    // ------------------------------------------------------------------
    // External downloads
    // ------------------------------------------------------------------

    #[test]
    fn external_downloads_png_caches_and_sends_no_credentials() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();
        let url = format!("{}/image.png?token=topsecret&api_key=abc", server.base_url());

        let path = store.external(&url).expect("download PNG");
        assert_eq!(path, store.external_path(&url));
        assert_eq!(path.parent(), Some(store.external_dir().as_path()));
        assert!(path.starts_with(store.cache_dir()));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("img"));

        let names = dir_entries(&store.external_dir());
        assert_eq!(names.len(), 1, "unexpected files: {names:?}");
        let name = &names[0];
        assert_eq!(name.len(), 64 + ".img".len());
        assert!(name[..64].chars().all(|character| character.is_ascii_hexdigit()));
        assert!(!name.contains("topsecret"));
        assert!(!path.to_string_lossy().contains("topsecret"));

        let bytes = fs::read(&path).expect("read cached PNG");
        let decoded = decode_bytes(&bytes);
        assert_eq!((decoded.width(), decoded.height()), (8, 6));
        // `.img` is not a known image extension; prove that content sniffing
        // (the path Slint uses for unknown extensions) recovers the format.
        assert!(image::ImageFormat::from_path(&path).is_err());
        let sniffed = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .expect("sniff cached file")
            .decode()
            .expect("decode sniffed file");
        assert_eq!((sniffed.width(), sniffed.height()), (8, 6));

        // The request carried only the dedicated user agent: no Miniflux
        // credentials, cookies or proxy authorization, and no URL in headers.
        let requests = server.requests();
        let request = requests
            .iter()
            .find(|request| request.path() == "/image.png")
            .expect("request recorded");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/image.png?token=topsecret&api_key=abc");
        assert_eq!(request.header("user-agent"), Some(USER_AGENT));
        assert!(USER_AGENT.starts_with("Fokus/"));
        assert_eq!(request.header("authorization"), None);
        assert_eq!(request.header("cookie"), None);
        assert_eq!(request.header("proxy-authorization"), None);
        assert_eq!(request.header("referer"), None);
        assert!(request
            .headers
            .iter()
            .all(|(name, value)| !name.contains("token") && !value.contains("topsecret")));
        assert_eq!(server.count_for_path("/image.png"), 1);

        // Cache hit: same path, no second request.
        assert_eq!(store.external(&url).expect("cache hit"), path);
        assert_eq!(server.count_for_path("/image.png"), 1);

        // A corrupt cache entry is detected and re-downloaded.
        fs::write(&path, b"not an image").expect("corrupt cache entry");
        assert_eq!(store.external(&url).expect("repair cache"), path);
        assert_eq!(server.count_for_path("/image.png"), 2);
        let repaired = decode_bytes(&fs::read(&path).unwrap());
        assert_eq!((repaired.width(), repaired.height()), (8, 6));
        assert_eq!(dir_entries(&store.external_dir()).len(), 1);
    }

    #[test]
    fn external_cache_hit_returns_without_network() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();
        let url = format!("{}/image.png", server.base_url());

        let first = store.external(&url).expect("first download");
        assert_eq!(server.count_for_path("/image.png"), 1);
        assert_eq!(store.external(&url).expect("cache hit"), first);
        assert_eq!(server.count_for_path("/image.png"), 1);

        // Even with the server gone, a cache hit is served from disk.
        drop(server);
        assert_eq!(store.external(&url).expect("offline cache hit"), first);
        assert!(first.is_file());
    }

    #[test]
    fn external_accepts_jpeg_and_sniffs_content_over_misleading_headers() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();

        let jpeg_url = format!("{}/photo.jpg", server.base_url());
        let jpeg_path = store.external(&jpeg_url).expect("download JPEG");
        let decoded = decode_bytes(&fs::read(&jpeg_path).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (8, 6));
        assert_eq!(jpeg_path.extension().and_then(|ext| ext.to_str()), Some("img"));

        // Headers are not trusted: valid PNG bytes are accepted even when the
        // server labels them text/plain or omits Content-Type entirely.
        for route in ["/mislabeled-image", "/untyped-image"] {
            let url = format!("{}{route}", server.base_url());
            let cached = store.external(&url).unwrap_or_else(|error| panic!("{route}: {error}"));
            let decoded = decode_bytes(&fs::read(&cached).unwrap());
            assert_eq!((decoded.width(), decoded.height()), (8, 6), "route {route}");
        }
    }

    #[test]
    fn external_maps_http_and_content_failures_without_leaking_urls() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();
        let base = server.base_url();

        let cases = [
            ("/missing?token=topsecret", ImageError::Http { status: 404 }),
            ("/server-error", ImageError::Http { status: 500 }),
            ("/not-image", ImageError::UnsupportedImage),
            ("/svg-image", ImageError::UnsupportedImage),
            ("/bad-png", ImageError::UnsupportedImage),
            ("/gif-image", ImageError::UnsupportedImage),
            ("/webp-image", ImageError::UnsupportedImage),
        ];
        for (route, expected) in cases {
            let url = format!("{base}{route}");
            let error = store.external(&url).expect_err("request must fail");
            assert_eq!(error, expected, "route {route}");
            assert!(!store.external_path(&url).exists(), "no cache file for {route}");

            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains("topsecret"), "error leaked query: {rendered}");
            assert!(!rendered.contains(&base), "error leaked host: {rendered}");
        }

        // Failed requests never leave partial cache or temporary files.
        assert!(dir_entries(&store.external_dir()).is_empty());
        assert!(dir_entries(&store.keys_dir()).is_empty());
        assert!(dir_entries(&store.placeholders_dir()).is_empty());
        assert_eq!(store.stats(), ImageStats::default());
    }

    #[test]
    fn external_enforces_eight_mib_limit() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();
        let base = server.base_url();

        // Oversized declared Content-Length is rejected before reading the body.
        let length_url = format!("{base}/large-length");
        assert_eq!(
            store.external(&length_url).unwrap_err(),
            ImageError::TooLarge { limit: MAX_IMAGE_BYTES }
        );
        assert!(!store.external_path(&length_url).exists());

        // An oversized body without Content-Length is cut off while streaming.
        let stream_url = format!("{base}/large-stream");
        assert_eq!(
            store.external(&stream_url).unwrap_err(),
            ImageError::TooLarge { limit: MAX_IMAGE_BYTES }
        );
        assert!(!store.external_path(&stream_url).exists());

        // A body exactly at the limit passes the size check and is then
        // rejected by image validation, proving the boundary is not off by one.
        let limit_url = format!("{base}/junk-at-limit");
        assert_eq!(
            store.external(&limit_url).unwrap_err(),
            ImageError::UnsupportedImage
        );

        assert!(dir_entries(&store.external_dir()).is_empty());
        assert_eq!(store.stats(), ImageStats::default());
    }

    #[test]
    fn external_restricts_redirects() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();
        let base = server.base_url();

        // Up to four redirects are allowed, and the cache key is the original URL.
        let allowed_url = format!("{base}/chain/1");
        let path = store.external(&allowed_url).expect("four redirects allowed");
        assert_eq!(path, store.external_path(&allowed_url));
        let decoded = decode_bytes(&fs::read(&path).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (8, 6));

        let rejected_routes = [
            "/chain/0",           // five redirects: limit exceeded
            "/redirect-loop",     // loop: limit exceeded
            "/redirect-file",     // file: target
            "/redirect-data",     // data: target
            "/redirect-ftp",      // ftp: target
            "/redirect-userinfo", // target URL embeds credentials
        ];
        for route in rejected_routes {
            let url = format!("{base}{route}");
            let error = store.external(&url).expect_err("redirect must be rejected");
            assert_eq!(error, ImageError::RedirectRejected, "route {route}");
            assert!(!store.external_path(&url).exists(), "no cache file for {route}");
        }

        // A redirected target with embedded credentials must never be fetched.
        assert_eq!(server.count_for_path("/image.png"), 0);
        // Only the allowed chain produced a cache file.
        assert_eq!(store.stats().files, 1);
        assert_eq!(dir_entries(&store.external_dir()).len(), 1);
    }

    #[test]
    fn external_rejects_invalid_and_unsupported_urls() {
        let (_dir, store) = new_store();
        let long_url = format!("http://127.0.0.1/{}", "a".repeat(MAX_URL_LEN));
        let cases = [
            "",
            "   ",
            "not a url",
            "/relative/image.png",
            "image.png",
            "ftp://127.0.0.1/image.png",
            "file:///C:/Windows/win.ini",
            "data:image/png;base64,iVBORw0KGgo=",
            "javascript:alert(1)",
            "mailto:someone@example.com",
            "http://",
            "https://",
            "http://user:secret@127.0.0.1:9/image.png",
            "https://user@127.0.0.1:9/image.png",
            long_url.as_str(),
        ];
        for url in cases {
            let error = store.external(url).expect_err("URL must be rejected");
            assert_eq!(error, ImageError::InvalidUrl, "url: {url:?}");
            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains("secret"), "error leaked credentials: {rendered}");
        }
        assert!(dir_entries(&store.external_dir()).is_empty());
        assert_eq!(store.stats(), ImageStats::default());

        // The cache path query trims surrounding whitespace, matching external().
        assert_eq!(
            store.external_path("  http://example.com/a.png  "),
            store.external_path("http://example.com/a.png")
        );
    }

    // ------------------------------------------------------------------
    // Keyed byte cache and feed icons
    // ------------------------------------------------------------------

    #[test]
    fn cache_bytes_validates_overwrites_and_keeps_paths_inside_cache() {
        let (dir, store) = new_store();
        let png = png_bytes(10, 10, [0x26, 0x5C, 0xE8]);
        let jpeg = jpeg_bytes(10, 10, [0xB4, 0x53, 0x09]);

        let key = "feed-icon-42";
        let path = store.cache_bytes(key, &png, "png").expect("store PNG bytes");
        assert_eq!(path, store.cached_path(key));
        assert_eq!(path.parent(), Some(store.keys_dir().as_path()));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("img"));
        assert_eq!(fs::read(&path).unwrap(), png);
        let decoded = decode_bytes(&fs::read(&path).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (10, 10));

        // A mismatched or hostile advisory extension never affects the path or
        // the decoder; the JPEG bytes replace the PNG atomically.
        let replaced = store
            .cache_bytes(key, &jpeg, "../../escape")
            .expect("overwrite with JPEG");
        assert_eq!(replaced, path);
        assert_eq!(fs::read(&path).unwrap(), jpeg);
        let decoded = decode_bytes(&fs::read(&path).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (10, 10));
        assert_eq!(store.stats().files, 1);

        // A failed overwrite leaves the previous good file untouched.
        let error = store
            .cache_bytes(key, b"<html>not an image</html>", "png")
            .unwrap_err();
        assert_eq!(error, ImageError::UnsupportedImage);
        assert_eq!(fs::read(&path).unwrap(), jpeg);

        // Oversized and empty inputs are rejected without touching the cache.
        let too_big = vec![0u8; MAX_IMAGE_BYTES + 1];
        assert_eq!(
            store.cache_bytes(key, &too_big, "png").unwrap_err(),
            ImageError::TooLarge { limit: MAX_IMAGE_BYTES }
        );
        assert_eq!(
            store.cache_bytes(key, b"", "png").unwrap_err(),
            ImageError::UnsupportedImage
        );
        assert_eq!(fs::read(&path).unwrap(), jpeg);

        // Unsupported formats are rejected even with a plausible extension.
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
        assert_eq!(
            store.cache_bytes("gif", gif, "gif").unwrap_err(),
            ImageError::UnsupportedImage
        );
        assert_eq!(
            store.cache_bytes("svg", svg, "svg").unwrap_err(),
            ImageError::UnsupportedImage
        );
        assert!(!store.cached_path("gif").exists());
        assert!(!store.cached_path("svg").exists());

        // Empty/blank keys are rejected before any write.
        for bad_key in ["", "   "] {
            assert_eq!(
                store.cache_bytes(bad_key, &png, "png").unwrap_err(),
                ImageError::InvalidKey
            );
        }

        // Keys are hashed, so hostile keys can never escape the cache directory.
        let hostile_keys = ["../escape", "..\\..\\escape", "a/b/c", "/absolute", "图标/42", ".."];
        for hostile_key in hostile_keys {
            let cached = store
                .cache_bytes(hostile_key, &png, "png")
                .unwrap_or_else(|error| panic!("key {hostile_key}: {error}"));
            assert_eq!(
                cached.parent(),
                Some(store.keys_dir().as_path()),
                "key {hostile_key}"
            );
            assert!(cached.starts_with(store.cache_dir()));
            assert!(cached.is_file());
        }
        assert!(!dir.path.join("escape").exists());
        // Nothing was created outside the image cache root.
        assert_eq!(dir_entries(&dir.path), vec!["nested".to_string()]);
        // No temporary files remain anywhere in the managed directories.
        for dir_path in [store.external_dir(), store.keys_dir(), store.placeholders_dir()] {
            assert!(dir_entries(&dir_path)
                .iter()
                .all(|name| !name.starts_with(TEMP_PREFIX)));
        }
    }

    #[test]
    fn feed_icon_cache_paths_are_stable() {
        let (_dir, store) = new_store();
        let png = png_bytes(16, 16, [0x18, 0x79, 0x4E]);
        let jpeg = jpeg_bytes(16, 16, [0xBE, 0x18, 0x5D]);
        let feed_id = 42_i64;

        assert_eq!(ImageStore::feed_icon_key(feed_id), "feed-icon-42");
        let expected = store.feed_icon_path(feed_id);
        assert_eq!(expected, store.cached_path(&ImageStore::feed_icon_key(feed_id)));
        assert_eq!(
            store.feed_icon_path(feed_id + 1),
            store.cached_path(&ImageStore::feed_icon_key(feed_id + 1))
        );
        assert!(!expected.exists());
        assert_eq!(expected.parent(), Some(store.keys_dir().as_path()));

        let saved = store.cache_feed_icon(feed_id, &png).expect("cache feed icon");
        assert_eq!(saved, expected);
        assert_eq!(fs::read(&saved).unwrap(), png);
        assert_eq!(store.feed_icon_path(feed_id), saved);

        // The generic keyed API targets the same path.
        let via_generic = store
            .cache_bytes(&ImageStore::feed_icon_key(feed_id), &png, "png")
            .expect("store via generic key");
        assert_eq!(via_generic, expected);

        // Changing the icon bytes replaces the file without changing the path.
        let replaced = store.cache_feed_icon(feed_id, &jpeg).expect("replace feed icon");
        assert_eq!(replaced, expected);
        let decoded = decode_bytes(&fs::read(&saved).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (16, 16));
        assert_eq!(store.stats().files, 1);
    }

    // ------------------------------------------------------------------
    // Placeholders
    // ------------------------------------------------------------------

    #[test]
    fn placeholder_icon_is_deterministic_decodable_and_palette_driven() {
        let (_dir, store) = new_store();
        let path = store.placeholder_icon("Alice", 0).expect("avatar");
        assert_eq!(path, store.placeholder_icon_path("Alice", 0));
        assert_eq!(path.parent(), Some(store.placeholders_dir().as_path()));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("png"));
        assert!(path.starts_with(store.cache_dir()));

        let bytes = fs::read(&path).unwrap();
        // `.png` lets `image::open` use the extension fast path; Slint also
        // opens placeholder PNGs directly.
        let decoded = image::open(&path).expect("open placeholder PNG");
        assert_eq!(
            (decoded.width(), decoded.height()),
            (PLACEHOLDER_ICON_SIZE, PLACEHOLDER_ICON_SIZE)
        );
        let rgba = decoded.to_rgba8();

        // Fixed palette background, sampled inside the rounded square above
        // the glyph; transparent outside the rounded corner.
        let background = ICON_PALETTE[0];
        assert_eq!(
            *rgba.get_pixel(48, 6),
            Rgba([background[0], background[1], background[2], 255])
        );
        assert_eq!(rgba.get_pixel(0, 0).0[3], 0);
        // The white glyph is actually drawn: "A" covers the centre pixel.
        assert_eq!(*rgba.get_pixel(48, 48), Rgba([255, 255, 255, 255]));

        // Idempotent: a second call returns the same file without rewriting it.
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(store.placeholder_icon("Alice", 0).unwrap(), path);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_eq!(fs::read(&path).unwrap(), bytes);

        // Different seeds select different palette entries and files.
        let other = store.placeholder_icon("Alice", 1).unwrap();
        assert_ne!(other, path);
        let other_rgba = image::open(&other).unwrap().to_rgba8();
        let background_one = ICON_PALETTE[1];
        assert_eq!(
            *other_rgba.get_pixel(48, 6),
            Rgba([background_one[0], background_one[1], background_one[2], 255])
        );

        // Seeds wrapping around the palette reuse the same image.
        let wrapped = store.placeholder_icon("Alice", ICON_PALETTE.len()).unwrap();
        assert_eq!(wrapped, path);

        // Different initials produce different glyphs (and files).
        let bob = store.placeholder_icon("Bob", 0).unwrap();
        assert_ne!(bob, path);
        assert_ne!(image::open(&bob).unwrap().to_rgba8(), rgba);

        // A corrupted or truncated placeholder file is detected and regenerated.
        fs::write(&path, b"broken").unwrap();
        assert_eq!(store.placeholder_icon("Alice", 0).unwrap(), path);
        assert_eq!(fs::read(&path).unwrap(), bytes);

        assert_eq!(store.stats().files, 3);
        assert!(dir_entries(&store.placeholders_dir())
            .iter()
            .all(|name| !name.starts_with(TEMP_PREFIX)));
    }

    #[test]
    fn placeholder_icon_handles_non_latin_and_empty_labels() {
        let (_dir, store) = new_store();

        // The rendered initial and palette entry determine the file: case,
        // surrounding whitespace and leading punctuation do not matter.
        let alice = store.placeholder_icon("Alice", 3).unwrap();
        assert_eq!(alice, store.placeholder_icon("A", 3).unwrap());
        assert_eq!(alice, store.placeholder_icon("a", 3).unwrap());
        assert_eq!(alice, store.placeholder_icon("  alice  ", 3).unwrap());
        assert_eq!(
            store.placeholder_icon("@fokus", 3).unwrap(),
            store.placeholder_icon("F", 3).unwrap()
        );
        assert_eq!(
            store.placeholder_icon("IT之家", 3).unwrap(),
            store.placeholder_icon("I", 3).unwrap()
        );

        // Pure non-Latin / empty / emoji labels use the neutral fallback mark.
        let fallback = store.placeholder_icon("少数派", 3).unwrap();
        assert_eq!(fallback, store.placeholder_icon("", 3).unwrap());
        assert_eq!(fallback, store.placeholder_icon("   ", 3).unwrap());
        assert_eq!(fallback, store.placeholder_icon("🙂", 3).unwrap());
        assert_ne!(fallback, alice);

        for path in [&fallback, &alice] {
            let decoded = image::open(path).expect("open avatar PNG");
            assert_eq!(
                (decoded.width(), decoded.height()),
                (PLACEHOLDER_ICON_SIZE, PLACEHOLDER_ICON_SIZE)
            );
            let white_pixels = decoded
                .to_rgba8()
                .pixels()
                .filter(|pixel| pixel.0 == [255, 255, 255, 255])
                .count();
            assert!(white_pixels > 0, "{} has no foreground pixels", path.display());
        }

        // The built-in font covers every glyph that avatar_glyph can return.
        for character in ('A'..='Z').chain('0'..='9') {
            let rows = glyph_rows(character).unwrap_or_else(|| panic!("missing glyph {character}"));
            assert_eq!(rows.len(), 7);
            assert!(rows.iter().all(|row| row.len() == 5), "bad glyph {character}");
            assert!(rows.iter().any(|row| row.contains('#')), "empty glyph {character}");
        }
        assert_eq!(glyph_rows('?'), None);
        assert_eq!(glyph_rows('a'), glyph_rows('A'));
    }

    #[test]
    fn placeholder_thumb_is_decodable_deterministic_and_neutral() {
        let (_dir, store) = new_store();
        let path = store.placeholder_thumb().expect("thumbnail placeholder");
        assert_eq!(path, store.placeholder_thumb_path());
        assert_eq!(path.parent(), Some(store.placeholders_dir().as_path()));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("png"));

        let bytes = fs::read(&path).unwrap();
        let decoded = image::open(&path).expect("open thumbnail placeholder");
        assert_eq!(
            (decoded.width(), decoded.height()),
            (PLACEHOLDER_THUMB_WIDTH, PLACEHOLDER_THUMB_HEIGHT)
        );
        let rgba = decoded.to_rgba8();

        // Opaque and neutral: corner background, sun and foreground mountain.
        assert_eq!(*rgba.get_pixel(0, 0), Rgba([0xEC, 0xEF, 0xF4, 255]));
        assert!(rgba.pixels().all(|pixel| pixel.0[3] == 255));
        assert_eq!(*rgba.get_pixel(252, 66), Rgba([0xD9, 0xDF, 0xE7, 255]));
        assert_eq!(*rgba.get_pixel(322, 215), Rgba([0xC5, 0xCD, 0xD8, 255]));

        // Idempotent: same path, same bytes, file not rewritten.
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(store.placeholder_thumb().unwrap(), path);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(store.stats().files, 1);
    }

    // ------------------------------------------------------------------
    // Stats, clear and limit enforcement
    // ------------------------------------------------------------------

    #[test]
    fn stats_and_clear_cover_only_the_image_cache() {
        let (_dir, store) = new_store();
        assert_eq!(store.stats(), ImageStats { files: 0, bytes: 0 });

        let png = png_bytes(8, 8, [10, 20, 30]);
        let jpeg = jpeg_bytes(8, 8, [40, 50, 60]);
        let key_path = store.cache_bytes("stats-key", &png, "png").unwrap();
        let feed_path = store.cache_feed_icon(7, &jpeg).unwrap();
        let icon_path = store.placeholder_icon("Alice", 0).unwrap();
        let thumb_path = store.placeholder_thumb().unwrap();

        let expected: u64 = [&key_path, &feed_path, &icon_path, &thumb_path]
            .iter()
            .map(|path| fs::metadata(path).unwrap().len())
            .sum();
        assert_eq!(store.stats(), ImageStats { files: 4, bytes: expected });

        // A stray in-progress temp file and an unrelated file in the cache
        // root are neither counted nor removed by clear().
        let stray_temp = store.external_dir().join(".tmp-999-0-0.part");
        fs::write(&stray_temp, vec![7u8; 300]).unwrap();
        let unrelated = store.cache_dir().join("keep-me.txt");
        fs::write(&unrelated, b"settings owner").unwrap();
        assert_eq!(store.stats(), ImageStats { files: 4, bytes: expected });

        store.clear().expect("clear cache");
        assert_eq!(store.stats(), ImageStats { files: 0, bytes: 0 });
        for path in [&key_path, &feed_path, &icon_path, &thumb_path, &stray_temp] {
            assert!(!path.exists(), "{} should be gone", path.display());
        }
        assert!(store.external_dir().is_dir());
        assert!(store.keys_dir().is_dir());
        assert!(store.placeholders_dir().is_dir());
        assert_eq!(fs::read(&unrelated).unwrap(), b"settings owner");

        // Clearing an empty cache is fine, and the cache still works afterwards.
        store.clear().expect("clear empty cache");
        let regenerated = store.placeholder_icon("Alice", 0).unwrap();
        assert!(regenerated.is_file());
        assert_eq!(store.stats().files, 1);
    }

    #[test]
    fn enforce_limit_evicts_oldest_files_by_mtime() {
        let (_dir, store) = new_store();
        let external = store.external_dir();
        let old = external.join("old.img");
        let middle = external.join("middle.img");
        let new = external.join("new.img");
        for path in [&old, &middle, &new] {
            fs::write(path, vec![1u8; 400]).unwrap();
        }
        let now = SystemTime::now();
        set_mtime(&old, now - Duration::from_secs(300));
        set_mtime(&middle, now - Duration::from_secs(200));
        set_mtime(&new, now - Duration::from_secs(100));

        // Old temp files are ignored by stats and eviction.
        let stray_temp = external.join(".tmp-123-0-0.part");
        fs::write(&stray_temp, vec![0u8; 500]).unwrap();
        set_mtime(&stray_temp, now - Duration::from_secs(400));
        assert_eq!(store.stats(), ImageStats { files: 3, bytes: 1200 });

        // Exactly at the limit: nothing is removed.
        assert_eq!(store.enforce_limit(1200).unwrap(), 0);
        assert_eq!(store.stats().files, 3);

        // Over by 400 bytes: the oldest file goes first.
        assert_eq!(store.enforce_limit(800).unwrap(), 1);
        assert!(!old.exists());
        assert!(middle.exists());
        assert!(new.exists());
        assert_eq!(store.stats(), ImageStats { files: 2, bytes: 800 });
        assert!(stray_temp.exists());

        // 0 means "unlimited": never wipes the cache. Use clear() to empty it.
        assert_eq!(store.enforce_limit(0).unwrap(), 0);
        assert_eq!(store.stats(), ImageStats { files: 2, bytes: 800 });

        // Shrinking further keeps evicting in modification-time order.
        assert_eq!(store.enforce_limit(500).unwrap(), 1);
        assert!(!middle.exists());
        assert!(new.exists());
        assert_eq!(store.stats(), ImageStats { files: 1, bytes: 400 });

        assert_eq!(store.enforce_limit(100).unwrap(), 1);
        assert!(!new.exists());
        assert_eq!(store.stats(), ImageStats { files: 0, bytes: 0 });
        assert!(stray_temp.exists());

        // A limit smaller than nothing to remove is a no-op.
        assert_eq!(store.enforce_limit(100).unwrap(), 0);
    }

    #[test]
    fn enforce_limit_evicts_across_cache_sections() {
        let (_dir, store) = new_store();
        let key_path = store
            .cache_bytes("cross-section", &png_bytes(8, 8, [1, 2, 3]), "png")
            .unwrap();
        let icon_path = store.placeholder_icon("Bob", 1).unwrap();
        let thumb_path = store.placeholder_thumb().unwrap();

        let now = SystemTime::now();
        // Placeholder avatar is oldest, then the thumbnail, then the keyed entry.
        set_mtime(&icon_path, now - Duration::from_secs(60));
        set_mtime(&thumb_path, now - Duration::from_secs(30));
        set_mtime(&key_path, now - Duration::from_secs(10));

        let key_len = fs::metadata(&key_path).unwrap().len();
        let icon_len = fs::metadata(&icon_path).unwrap().len();
        let thumb_len = fs::metadata(&thumb_path).unwrap().len();
        let total = key_len + icon_len + thumb_len;

        // Remove just enough to get under the limit: oldest placeholder goes first.
        let removed = store.enforce_limit(total - 1).unwrap();
        assert_eq!(removed, 1);
        assert!(!icon_path.exists());
        assert!(thumb_path.exists());
        assert!(key_path.exists());
        assert_eq!(store.stats().files, 2);

        // Removing the oldest across directories can reach a keyed entry too.
        let removed = store.enforce_limit(key_len).unwrap();
        assert_eq!(removed, 1);
        assert!(!thumb_path.exists());
        assert!(key_path.exists());
        assert_eq!(store.stats(), ImageStats { files: 1, bytes: key_len });
    }

    // ------------------------------------------------------------------
    // Concurrency
    // ------------------------------------------------------------------

    #[test]
    fn concurrent_readers_and_writers_never_observe_partial_files() {
        let (_dir, store) = new_store();
        let png = png_bytes(8, 8, [0x26, 0x5C, 0xE8]);
        let jpeg = jpeg_bytes(8, 8, [0xB4, 0x53, 0x09]);
        let path = store.cache_bytes("shared-key", &png, "png").unwrap();

        thread::scope(|scope| {
            for _ in 0..6 {
                let path = &path;
                scope.spawn(move || {
                    for _ in 0..80 {
                        let bytes = fs::read(path).expect("read cached file");
                        let decoded = image::load_from_memory(&bytes)
                            .expect("readers must never observe a partial cache file");
                        assert_eq!((decoded.width(), decoded.height()), (8, 8));
                    }
                });
            }
            for writer in 0..2 {
                let store = &store;
                let png = &png;
                let jpeg = &jpeg;
                scope.spawn(move || {
                    for round in 0..25 {
                        let bytes = if (round + writer) % 2 == 0 { png } else { jpeg };
                        let written = store
                            .cache_bytes("shared-key", bytes, "png")
                            .expect("concurrent cache write");
                        assert_eq!(written, store.cached_path("shared-key"));
                    }
                });
            }
        });

        // After the writers finish, the file is a complete image and no temp
        // files are left behind.
        assert_eq!(store.stats().files, 1);
        let decoded = decode_bytes(&fs::read(&path).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (8, 8));
        let names = dir_entries(&store.keys_dir());
        assert_eq!(names.len(), 1, "unexpected files: {names:?}");
        assert!(names.iter().all(|name| !name.starts_with(TEMP_PREFIX)));
    }

    #[test]
    fn concurrent_external_requests_do_not_corrupt_cache() {
        let server = MockServer::start(standard_handler);
        let (_dir, store) = new_store();
        let url = format!("{}/image.png", server.base_url());

        let results: Vec<Result<PathBuf, ImageError>> = thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let store = &store;
                    let url = &url;
                    scope.spawn(move || store.external(url))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("download thread"))
                .collect()
        });

        let expected_path = store.external_path(&url);
        for result in results {
            assert_eq!(result.expect("concurrent download"), expected_path);
        }

        // Exactly one cache file, complete and decodable; no temp files remain.
        assert_eq!(store.stats().files, 1);
        let decoded = decode_bytes(&fs::read(&expected_path).unwrap());
        assert_eq!((decoded.width(), decoded.height()), (8, 6));
        let names = dir_entries(&store.external_dir());
        assert_eq!(names.len(), 1, "unexpected files: {names:?}");
        assert!(names.iter().all(|name| !name.starts_with(TEMP_PREFIX)));

        // Each thread either downloaded or hit the cache; at least one request
        // reached the server and at most one per thread.
        let requests = server.count_for_path("/image.png");
        assert!((1..=4).contains(&requests), "unexpected request count: {requests}");
    }
}
