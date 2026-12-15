//! Local file storage for settings, connection, cache and reading state.
//!
//! The caller supplies a private root directory (on Android,
//! `app_ui`/`platform` derives it from the app's internal data path); this
//! module never uses Android APIs and is fully testable on the host.
//!
//! # Layout
//!
//! ```text
//! <root>/
//! ├─ settings.json                  device preferences (docs/12, D01); no credentials
//! ├─ settings.json.corrupt          backup of the last unparsable settings file (if any)
//! ├─ connection.json                Connection only: base_url, user_id, username, timestamps
//! ├─ connection.json.corrupt        backup of the last unparsable connection file (if any)
//! ├─ token                          API token, alone in this file (0600 on Unix); never in JSON/logs
//! ├─ cache/
//! │  ├─ user-<id>/                  account-scoped cache (or "default" when user_id is unknown)
//! │  │  ├─ entries.json             cached Entry list (compact JSON, account-tagged)
//! │  │  └─ images/                  image cache root for `ImageStore` (external/, keys/, placeholders/)
//! │  └─ default/
//! ├─ positions/
//! │  ├─ user-<id>.json              reading positions for that account (scope -> entry + offset)
//! │  └─ default.json
//! └─ ... temporary files            ".{name}.tmp-{pid}-{n}" while an atomic write is in flight
//! ```
//!
//! # Security and account boundaries
//!
//! - The token is written only to `<root>/token` (atomically, mode 0600 on
//!   Unix). `Connection`, `Settings`, cache and position files never contain
//!   it, and no error message or `Debug` output includes it. `save_connection`
//!   trims it, rejects empty/control-character tokens, and restores the
//!   previous token if the companion write fails.
//! - Account scope is `(base_url, user_id)`, as in docs/06. The cache and
//!   position directory names use `user-<user_id>` (or `default` when
//!   `user_id` is unknown); base_url normalization is used when comparing
//!   accounts. Because the product is single-account, `save_connection` clears
//!   all cache and reading positions whenever the account identity changes or
//!   when there was no readable connection, so data from a previous account
//!   can never be served to a new one. `clear_connection` clears token,
//!   connection, all cache and all positions, and keeps `settings.json`.
//! - Cache/position file names are derived only from internal values
//!   (`user-<i64>`, `default`); scope keys are stored inside JSON, never used
//!   as path components. Cache walks do not follow symlinks, so accounting
//!   and eviction stay inside the cache directory.
//! - `Storage::new` accepts the root as given and never touches the disk; any
//!   write creates directories as needed. An empty root is rejected by writes
//!   and reads treat it as empty, so nothing is ever read from or written to
//!   the process working directory.
//!
//! # Failure semantics
//!
//! - Missing or corrupt settings/positions/cache data never panics. Corrupt
//!   `settings.json` and `connection.json` are moved aside as
//!   `*.corrupt` and read as "absent" (defaults / no connection). Corrupt
//!   cache entries are dropped and read as empty; corrupt positions are backed
//!   up and read as empty. Corrupt tokens read as `None`.
//! - Real I/O failures (permissions, target is a directory, disk full) are
//!   returned as `io::Error` with the operation and path in the message (never
//!   file contents). `load_settings`, `cache_stats` and `cache_size_bytes` are
//!   deliberately infallible and fall back to defaults/zero.
//! - All file writes are atomic: write a unique temporary file in the same
//!   directory, `sync_all`, then rename over the target; the temporary file is
//!   removed on failure. `save_connection` additionally rolls back the token
//!   or connection when its second write fails. A crash between the two files
//!   cannot be fully eliminated without a journal: the write order is chosen
//!   so an interrupted account switch leaves no token paired with the new
//!   connection (token first for same-account token replacement, connection
//!   first for a new/switched account).
//! - Token file permissions are enforced on Unix (Android). Other platforms
//!   rely on the private root directory's ACL; this is not verified on Windows.
//!
//! # Cache contents and limits
//!
//! `cached_entries` stores a JSON snapshot of `model::Entry` values (the
//! model intentionally derives only `Deserialize`, so storage mirrors the
//! fields in a private type; see `StoredEntry`). Read/starred state remains
//! owned by Miniflux: `clear_cache` only removes the local article/image
//! snapshot, never connection, settings or reading positions.
//! `save_cached_entries` does not evict by itself; callers that cache articles
//! or images should call [`Storage::enforce_cache_limit`] with
//! `settings.cache_limit_mb` afterwards (`0` = unlimited). Eviction removes
//! the oldest files first (by mtime) and removes `entries.json` only as a last
//! resort. The exact offline/eviction policy is still D07; this is a safe
//! default, not a product guarantee.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
#[cfg(unix)]
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::model::{Category, Enclosure, Entry, Feed};
use crate::settings::Settings;

const SETTINGS_FILE: &str = "settings.json";
const CONNECTION_FILE: &str = "connection.json";
const TOKEN_FILE: &str = "token";
const CACHE_DIR: &str = "cache";
const IMAGES_DIR: &str = "images";
const CACHED_ENTRIES_FILE: &str = "entries.json";
const POSITIONS_DIR: &str = "positions";
const CORRUPT_SUFFIX: &str = ".corrupt";
const DEFAULT_ACCOUNT_KEY: &str = "default";

/// Schema version written to `cache/<account>/entries.json`.
const CACHE_SCHEMA_VERSION: u32 = 1;
/// Schema version written to `positions/<account>.json`.
const POSITION_SCHEMA_VERSION: u32 = 1;

/// Counters used to build unique temporary file names inside one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The configured Miniflux account, without any credential.
///
/// The API token is intentionally not a field here: it lives only in the
/// separate `token` file (see [`Storage::load_token`] /
/// [`Storage::save_connection`]). `Debug` therefore cannot print a token.
///
/// `base_url` and `username` are the service address and username shown on the
/// account card / account page (D01). `last_sync_at` and `verified_at` are
/// opaque timestamps owned by the caller (RFC 3339 strings recommended);
/// storage trims them, maps empty strings to `None`, and never interprets
/// them. `user_id` comes from `GET /v1/me`; non-positive ids are treated as
/// unknown (`None`), which also selects the `default` cache/position scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Connection {
    /// Service address, e.g. `https://fokus.example.com`.
    pub base_url: String,
    /// Miniflux user id from `GET /v1/me`; `None` until the account is verified.
    pub user_id: Option<i64>,
    /// Miniflux username from `GET /v1/me`.
    pub username: String,
    /// Last successful sync time (opaque string; empty -> `None`).
    pub last_sync_at: Option<String>,
    /// Last successful connection check time (opaque string; empty -> `None`).
    pub verified_at: Option<String>,
}

impl Connection {
    /// Trims text fields, maps blank timestamps and non-positive user ids to
    /// `None`. Does not validate `base_url`; see `validate_connection`.
    fn cleaned(&self) -> Self {
        let clean_timestamp = |value: &Option<String>| -> Option<String> {
            value
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        Self {
            base_url: self.base_url.trim().to_owned(),
            user_id: self.user_id.filter(|id| *id > 0),
            username: self.username.trim().to_owned(),
            last_sync_at: clean_timestamp(&self.last_sync_at),
            verified_at: clean_timestamp(&self.verified_at),
        }
    }
}

/// A remembered reading position for one list scope (D01: 记住阅读位置).
///
/// D04 is still open about the exact restoration behavior. Storage therefore
/// treats the scope key as opaque and stores a generic `entry_id` +
/// `offset_px` pair per scope: the UI may use pixel offset or any normalized
/// value, as long as it validates the same way. Recommended scope keys:
/// `"all"` (mixed home list), `"starred"` (favorites), `"feed:<id>"` (single
/// feed). The key is stored inside JSON, never used as a file name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReadingPosition {
    /// Miniflux entry id the list should return to; must be positive.
    pub entry_id: i64,
    /// Relative screen offset for that entry; must be finite and >= 0.
    pub offset_px: f64,
}

impl ReadingPosition {
    /// Convenience constructor; validation happens in
    /// [`Storage::save_last_position`].
    pub fn new(entry_id: i64, offset_px: f64) -> Self {
        Self {
            entry_id,
            offset_px,
        }
    }
}

/// Local cache usage for the active account, shown by 「已用缓存」 (D01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CacheStats {
    /// Number of entries in the cached list (`entries.json`); 0 if missing/corrupt.
    pub entry_count: usize,
    /// Number of regular files under `images/`; 0 if missing.
    pub image_count: usize,
    /// Total bytes of every regular file under the active account's cache directory.
    pub bytes: u64,
}

/// File-backed local storage rooted at a caller-provided private directory.
///
/// `Storage` is cheap to clone and holds no state besides the root path, so
/// cloning it across UI/sync/image code is safe. Account-scoped lookups
/// (`cache_dir`, `images_dir`, cache and position operations) read
/// `connection.json` on demand; do not cache those paths across
/// `save_connection`/`clear_connection` calls.
#[derive(Debug, Clone)]
pub struct Storage {
    root: PathBuf,
}

impl Storage {
    /// Creates a handle for `root`. Directories are created lazily by writes;
    /// reads treat a missing directory as empty. `new` itself never fails.
    ///
    /// Pass the app's private data directory (or a dedicated subdirectory of
    /// it). An empty root is treated as invalid: writes return
    /// `InvalidInput`, reads return defaults/empty, and no relative path is
    /// resolved against the process working directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The configured root directory (as provided, not canonicalized).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of `settings.json`.
    pub fn settings_path(&self) -> PathBuf {
        self.root.join(SETTINGS_FILE)
    }

    /// Path of `connection.json` (never contains the token).
    pub fn connection_path(&self) -> PathBuf {
        self.root.join(CONNECTION_FILE)
    }

    /// Path of the dedicated `token` file.
    pub fn token_path(&self) -> PathBuf {
        self.root.join(TOKEN_FILE)
    }

    /// Cache directory of the active account: `<root>/cache/user-<id>` or
    /// `<root>/cache/default` when no verified user id is known. It contains
    /// `entries.json` and `images/` (the image cache root, which the images
    /// module populates with `external/`, `keys/` and `placeholders/`).
    /// Resolved from `connection.json` on every call; see [`Storage::images_dir`]
    /// for the caveat about caching the path in an `ImageStore`.
    pub fn cache_dir(&self) -> PathBuf {
        self.cache_dir_for(&self.active_account_key())
    }

    /// Image cache directory of the active account, for the images module:
    /// `<cache_dir>/images` (the path `ImageStore::new` expects). The
    /// directory is created on demand by the caller or by image writers;
    /// `images_dir` only returns the path.
    ///
    /// The account is resolved from `connection.json` on **every call**. An
    /// `ImageStore` built from this path holds a fixed directory, so rebuild
    /// it after `save_connection` changes the account and after
    /// `clear_connection`; otherwise it would keep writing to the old
    /// account's (or `default`) image directory. With the current single
    /// account flow, building it once the connection is saved and rebuilding
    /// on login/logout is enough.
    pub fn images_dir(&self) -> PathBuf {
        self.cache_dir().join(IMAGES_DIR)
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    /// Reads `settings.json` and applies [`Settings::normalize`].
    ///
    /// A missing or unreadable file yields [`Settings::default`] without
    /// touching the disk. Unparsable content (bad JSON or wrong top-level
    /// type) is moved aside to `settings.json.corrupt` (replacing any older
    /// backup) and yields defaults. This function never fails and never
    /// panics, so a damaged file cannot prevent the app from starting.
    pub fn load_settings(&self) -> Settings {
        if self.root_is_empty() {
            return Settings::default();
        }
        let path = self.settings_path();
        let Ok(bytes) = fs::read(&path) else {
            // Missing, unreadable, or not a regular file: keep the file as-is
            // and fall back to D01 defaults.
            return Settings::default();
        };
        match parse_json_object::<Settings>(&bytes) {
            Some(mut settings) => {
                settings.normalize();
                settings
            }
            None => {
                backup_corrupt_file(&path);
                Settings::default()
            }
        }
    }

    /// Atomically writes a normalized copy of `settings` to `settings.json`
    /// (pretty JSON, trailing newline). The caller's value is not modified; a
    /// subsequent [`Storage::load_settings`] returns the normalized form.
    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        self.ensure_root()?;
        let mut normalized = settings.clone();
        normalized.normalize();
        let mut bytes = serde_json::to_vec_pretty(&normalized).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed to serialize settings: {err}"),
            )
        })?;
        bytes.push(b'\n');
        write_atomic(&self.settings_path(), &bytes, false)
    }

    // ------------------------------------------------------------------
    // Connection and token
    // ------------------------------------------------------------------

    /// Reads `connection.json`.
    ///
    /// - Missing, non-object/invalid JSON, or an empty `base_url` -> `Ok(None)`;
    ///   corrupt content is moved aside to `connection.json.corrupt`.
    /// - Success -> `Ok(Some(connection))` with text fields trimmed and
    ///   non-positive `user_id` treated as `None`.
    /// - Other I/O failures -> `Err`.
    ///
    /// A usable session requires both `load_connection()` and
    /// [`Storage::load_token`] to return `Some`.
    pub fn load_connection(&self) -> io::Result<Option<Connection>> {
        let path = self.connection_path();
        match self.read_connection_state()? {
            ConnectionState::Ok(connection) => Ok(Some(connection)),
            ConnectionState::Missing => Ok(None),
            ConnectionState::Corrupt => {
                backup_corrupt_file(&path);
                Ok(None)
            }
        }
    }

    /// Reads the dedicated `token` file.
    ///
    /// Missing, blank, or non-UTF-8 content reads as `Ok(None)` (an unusable
    /// token is treated as no token). Other I/O failures -> `Err`. The token
    /// is never logged and never appears in error messages.
    pub fn load_token(&self) -> io::Result<Option<String>> {
        let path = self.token_path();
        let Some(bytes) = self.read_file_optional(&path)? else {
            return Ok(None);
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(None);
        };
        let token = text.trim();
        if token.is_empty() {
            Ok(None)
        } else {
            Ok(Some(token.to_owned()))
        }
    }

    /// Saves the connection and its token, keeping the two separate:
    /// `connection.json` gets only the non-secret [`Connection`] fields, and
    /// the token goes alone into `token` (mode 0600 on Unix).
    ///
    /// Validation: `base_url` must be non-empty and free of control
    /// characters; the token is trimmed and must be non-empty and free of
    /// control characters. Errors never echo the token. Nothing is written
    /// when validation fails.
    ///
    /// Account handling (account scope = `(base_url, user_id)`):
    /// - **Same account** (e.g. 「更换 API 令牌」): the token is replaced and
    ///   the existing cache and reading positions are kept. `base_url` is
    ///   compared after URL normalization, so host case and a trailing slash
    ///   do not count as a different account.
    /// - **New connection or different account**: all cache and reading
    ///   positions are cleared before the new account is saved, and the old
    ///   token is removed first. D01/D06 require the UI to make the user log
    ///   out before switching accounts (and never to silently switch when a
    ///   new token belongs to another user id); this cleanup is a safety net
    ///   so old data cannot leak into the new account if that flow is ever
    ///   bypassed.
    ///
    /// Write order and rollback: for the same account the token is written
    /// first, then the connection; for a new/switched account the connection
    /// is written first (after removing the old token), then the token. If the
    /// second write fails, the first is rolled back (best effort) and the
    /// error is returned. `settings.json` is never touched.
    pub fn save_connection(&self, conn: &Connection, token: &str) -> io::Result<()> {
        let conn = validate_connection(conn)?;
        let token = validate_token(token)?;
        self.ensure_root()?;

        // Reading the old connection also quarantines a corrupt file, so an
        // unreadable old account is never mistaken for "same account".
        let old_conn = self.load_connection()?;
        let same_account = old_conn
            .as_ref()
            .is_some_and(|old| same_account(old, &conn));

        // Snapshot old credentials for best-effort rollback of a partial save.
        let old_token = self.load_token().unwrap_or(None);
        let old_connection_bytes = fs::read(self.connection_path()).ok();

        if same_account {
            // Token replacement for the verified same account: keep cache and
            // reading positions. Token first; restore it if the connection
            // update fails.
            self.write_token(&token)?;
            if let Err(err) = self.write_connection(&conn) {
                self.restore_token(old_token.as_deref());
                return Err(err);
            }
            return Ok(());
        }

        // First connection or different account: clear every remnant of the
        // previous account (cache, positions, corrupt connection backup) so no
        // old content or reading position can be shown to the new account.
        self.clear_account_data()?;
        // Remove the old token before exposing the new connection, so an
        // interrupted switch can never pair the old connection with the new
        // account's token.
        if let Err(err) = remove_file_if_exists(&self.token_path()) {
            self.restore_token(old_token.as_deref());
            return Err(err);
        }
        if let Err(err) = self.write_connection(&conn) {
            self.restore_token(old_token.as_deref());
            return Err(err);
        }
        if let Err(err) = self.write_token(&token) {
            // Roll the connection back so a failed first connection leaves no
            // connection behind, and a failed switch restores the old one.
            match &old_connection_bytes {
                Some(bytes) => {
                    let _ = write_atomic(&self.connection_path(), bytes, false);
                }
                None => {
                    let _ = remove_file_if_exists(&self.connection_path());
                }
            }
            self.restore_token(old_token.as_deref());
            return Err(err);
        }
        Ok(())
    }

    /// 退出登录: removes the token, `connection.json` (and its corrupt
    /// backup), all cached entries/images and all reading positions, while
    /// keeping `settings.json` intact.
    ///
    /// The product is single-account and account switches already clear old
    /// data, so "the account's cache and positions" is all cache/position data
    /// on the device; any orphaned directories from an earlier crash are
    /// cleared too. Token and connection are removed first so a partial
    /// failure cannot leave a usable credential behind; all steps are
    /// attempted and the first I/O error is returned. Idempotent.
    pub fn clear_connection(&self) -> io::Result<()> {
        if self.root_is_empty() {
            return Ok(());
        }
        let mut first_err = None;
        record_first(
            &mut first_err,
            remove_file_if_exists(&self.token_path()),
        );
        record_first(
            &mut first_err,
            remove_file_if_exists(&self.connection_path()),
        );
        record_first(&mut first_err, self.clear_account_data());
        first_err.map_or(Ok(()), Err)
    }

    // ------------------------------------------------------------------
    // Cache
    // ------------------------------------------------------------------

    /// Saves the article list snapshot for the active account, replacing the
    /// previous snapshot. `entries.json` is compact JSON; the write is atomic.
    ///
    /// The snapshot is tagged with the account key and ignored on load if the
    /// tag does not match the active account. It contains only model fields
    /// (no token, no credentials). Cache size limits are not enforced here;
    /// call [`Storage::enforce_cache_limit`] with `settings.cache_limit_mb`.
    pub fn save_cached_entries(&self, entries: &[Entry]) -> io::Result<()> {
        self.ensure_root()?;
        let account = self.active_account_key();
        let file = CachedEntriesFile {
            schema_version: CACHE_SCHEMA_VERSION,
            account: Some(account.clone()),
            entries: entries.iter().map(StoredEntry::from).collect(),
        };
        let bytes = serde_json::to_vec(&file).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed to serialize cached entries: {err}"),
            )
        })?;
        write_atomic(&self.entries_path_for(&account), &bytes, false)
    }

    /// Loads the cached article list for the active account.
    ///
    /// Missing file -> `Ok(vec![])`. Corrupt JSON for this account, or a
    /// version from a newer app, -> `Ok(vec![])`; a corrupt file is removed
    /// because cache data is disposable and can be fetched again, while a file
    /// tagged for another account/version is left untouched and ignored. Real
    /// I/O errors -> `Err`. Missing fields inside an entry fall back to the
    /// model defaults.
    pub fn load_cached_entries(&self) -> io::Result<Vec<Entry>> {
        if self.root_is_empty() {
            return Ok(Vec::new());
        }
        let account = self.active_account_key();
        let path = self.entries_path_for(&account);
        let Some(bytes) = self.read_file_optional(&path)? else {
            return Ok(Vec::new());
        };
        match self.parse_cached_entries(&bytes, &account) {
            CachedEntriesState::Valid(entries) => Ok(entries),
            CachedEntriesState::Foreign => Ok(Vec::new()),
            CachedEntriesState::Corrupt => {
                // A corrupt cache can never become readable; drop it so stats
                // and later loads do not keep counting it.
                let _ = fs::remove_file(&path);
                Ok(Vec::new())
            }
        }
    }

    /// 清除缓存: removes all cached entries and images (the whole `<root>/cache`
    /// tree, including any leftover account directories). Connection, token,
    /// settings, reading positions, and server-side read/starred state are
    /// untouched. Idempotent.
    pub fn clear_cache(&self) -> io::Result<()> {
        if self.root_is_empty() {
            return Ok(());
        }
        remove_dir_if_exists(&self.cache_root())
    }

    /// Best-effort usage statistics for the active account's cache directory.
    /// Never fails: missing/unreadable files count as zero. Does not mutate the
    /// cache (a corrupt `entries.json` counts as 0 entries here and is only
    /// dropped by [`Storage::load_cached_entries`]).
    ///
    /// `image_count` is every regular file under `images/` (downloaded images,
    /// keyed feed icons and generated placeholders, recursively); `bytes`
    /// covers `entries.json` plus everything under `images/` and any other
    /// file in the account cache dir. At rest this matches
    /// `images::ImageStore::stats().files`; an in-flight image temp file can
    /// briefly be counted here but is ignored by `ImageStore::stats`. Use
    /// `ImageStore::stats` if only image-owned files should be shown.
    pub fn cache_stats(&self) -> CacheStats {
        if self.root_is_empty() {
            return CacheStats::default();
        }
        let account = self.active_account_key();
        let dir = self.cache_dir_for(&account);
        let entry_count = match fs::read(self.entries_path_for(&account)) {
            Ok(bytes) => match self.parse_cached_entries(&bytes, &account) {
                CachedEntriesState::Valid(entries) => entries.len(),
                _ => 0,
            },
            Err(_) => 0,
        };
        let images_dir = dir.join(IMAGES_DIR);
        let mut bytes = 0u64;
        let mut image_count = 0usize;
        for file in collect_cache_files(&dir) {
            bytes = bytes.saturating_add(file.len);
            if file.path.starts_with(&images_dir) {
                image_count += 1;
            }
        }
        CacheStats {
            entry_count,
            image_count,
            bytes,
        }
    }

    /// Total bytes of the active account's cache; same as
    /// `cache_stats().bytes`. Never fails.
    pub fn cache_size_bytes(&self) -> u64 {
        self.cache_stats().bytes
    }

    /// Enforces `settings.cache_limit_mb` for the active account's cache.
    ///
    /// `limit_mb == 0` means unlimited (no-op). Otherwise, if the cache is
    /// larger than `limit_mb * 1024 * 1024` bytes, regular files under the
    /// cache directory are removed oldest-first (by modification time) until
    /// the limit is met; `entries.json` (the offline list) is excluded from
    /// that pass and removed only if the cache is still over the limit after
    /// every other file is gone. Symlinks are never followed, so nothing
    /// outside the cache directory is counted or removed. Returns the first
    /// removal error (after attempting the rest) so a failure to evict is not
    /// silently reported as success.
    ///
    /// This is the storage-side hook for the D07 cache policy; the images
    /// module may call it after downloading images. The policy itself
    /// (what to cache, prefetch, offline guarantees) is still D07.
    pub fn enforce_cache_limit(&self, limit_mb: u32) -> io::Result<()> {
        if limit_mb == 0 || self.root_is_empty() {
            return Ok(());
        }
        let account = self.active_account_key();
        let dir = self.cache_dir_for(&account);
        let entries_path = self.entries_path_for(&account);
        let limit_bytes = u64::from(limit_mb).saturating_mul(1024 * 1024);

        let files = collect_cache_files(&dir);
        let mut total: u64 = files.iter().map(|file| file.len).sum();
        if total <= limit_bytes {
            return Ok(());
        }

        let entries_len = files
            .iter()
            .find(|file| file.path == entries_path)
            .map_or(0, |file| file.len);
        let mut evictable: Vec<CacheFileInfo> = files
            .into_iter()
            .filter(|file| file.path != entries_path)
            .collect();
        // Oldest first; None (unknown mtime) is treated as oldest. Path breaks
        // ties deterministically.
        evictable.sort_by(|a, b| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.path.cmp(&b.path))
        });

        let mut first_err: Option<io::Error> = None;
        for file in evictable {
            if total <= limit_bytes {
                break;
            }
            match fs::remove_file(&file.path) {
                Ok(()) => total = total.saturating_sub(file.len),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    total = total.saturating_sub(file.len);
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(context(err, "evict cache file", &file.path));
                    }
                }
            }
        }

        // Last resort: the offline article list itself.
        if total > limit_bytes && entries_len > 0 {
            match fs::remove_file(&entries_path) {
                Ok(()) => total = total.saturating_sub(entries_len),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    total = total.saturating_sub(entries_len);
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(context(err, "evict cached entries", &entries_path));
                    }
                }
            }
        }
        let _ = total;

        first_err.map_or(Ok(()), Err)
    }

    // ------------------------------------------------------------------
    // Reading positions (D04 still open; generic scope -> entry + offset)
    // ------------------------------------------------------------------

    /// Loads the reading position saved for `scope` for the active account.
    ///
    /// Missing/blank scope or no saved position -> `Ok(None)`. Corrupt
    /// position files are moved aside to `*.corrupt` and read as empty;
    /// invalid entries inside an otherwise valid file are ignored. Scope keys
    /// are trimmed; the recommended keys are `"all"`, `"starred"`,
    /// `"feed:<id>"`, but storage treats them as opaque strings.
    pub fn load_last_position(&self, scope: &str) -> io::Result<Option<ReadingPosition>> {
        let scope = scope.trim();
        if scope.is_empty() || self.root_is_empty() {
            return Ok(None);
        }
        let account = self.active_account_key();
        Ok(self.load_positions_map_for(&account)?.remove(scope))
    }

    /// Saves (or replaces) the reading position for `scope` for the active
    /// account. `scope` must be non-empty, have no surrounding-only content and
    /// no control characters; `entry_id` must be positive; `offset_px` must be
    /// finite and non-negative. Invalid input returns `InvalidInput` before
    /// touching disk. D04 owns the meaning of the scope key and offset.
    pub fn save_last_position(&self, scope: &str, position: &ReadingPosition) -> io::Result<()> {
        let scope = validate_scope(scope)?;
        validate_position(position)?;
        self.ensure_root()?;
        // Resolve the account once so a concurrent connection change cannot
        // move positions from one account's file into another's.
        let account = self.active_account_key();
        let mut positions = self.load_positions_map_for(&account)?;
        positions.insert(scope, position.clone());
        self.write_positions_map_for(&account, &positions)
    }

    /// Removes the saved position for one scope (idempotent). Other scopes and
    /// everything outside `positions/` are untouched.
    pub fn clear_last_position(&self, scope: &str) -> io::Result<()> {
        let scope = scope.trim();
        if scope.is_empty() || self.root_is_empty() {
            return Ok(());
        }
        let account = self.active_account_key();
        let mut positions = self.load_positions_map_for(&account)?;
        if positions.remove(scope).is_some() {
            self.write_positions_map_for(&account, &positions)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    fn root_is_empty(&self) -> bool {
        self.root.as_os_str().is_empty()
    }

    /// Rejects an empty root and creates the root directory if needed.
    fn ensure_root(&self) -> io::Result<()> {
        if self.root_is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "storage root must not be empty",
            ));
        }
        fs::create_dir_all(&self.root)
            .map_err(|err| context(err, "create storage directory", &self.root))
    }

    fn cache_root(&self) -> PathBuf {
        self.root.join(CACHE_DIR)
    }

    fn cache_dir_for(&self, account_key: &str) -> PathBuf {
        self.cache_root().join(account_key)
    }

    fn entries_path_for(&self, account_key: &str) -> PathBuf {
        self.cache_dir_for(account_key).join(CACHED_ENTRIES_FILE)
    }

    fn positions_dir(&self) -> PathBuf {
        self.root.join(POSITIONS_DIR)
    }

    fn positions_path_for(&self, account_key: &str) -> PathBuf {
        self.positions_dir().join(format!("{account_key}.json"))
    }

    fn connection_backup_path(&self) -> PathBuf {
        backup_path(&self.connection_path())
    }

    /// Account key for the cache/position subdirectories of the current
    /// `connection.json`. Best effort: never fails and never renames files;
    /// a missing/corrupt connection falls back to `default`.
    fn active_account_key(&self) -> String {
        if self.root_is_empty() {
            return DEFAULT_ACCOUNT_KEY.to_owned();
        }
        match self.read_connection_state() {
            Ok(ConnectionState::Ok(connection)) => account_key_for(&connection),
            _ => DEFAULT_ACCOUNT_KEY.to_owned(),
        }
    }

    /// Reads `connection.json` without side effects. Used by `load_connection`
    /// (which quarantines corrupt files) and by best-effort path lookups.
    fn read_connection_state(&self) -> io::Result<ConnectionState> {
        if self.root_is_empty() {
            return Ok(ConnectionState::Missing);
        }
        let path = self.connection_path();
        let Some(bytes) = self.read_file_optional(&path)? else {
            return Ok(ConnectionState::Missing);
        };
        match parse_json_object::<Connection>(&bytes) {
            Some(connection) => {
                let connection = connection.cleaned();
                if connection.base_url.is_empty() {
                    Ok(ConnectionState::Corrupt)
                } else {
                    Ok(ConnectionState::Ok(connection))
                }
            }
            None => Ok(ConnectionState::Corrupt),
        }
    }

    /// Reads a file; `NotFound` (including missing parent directories) is
    /// `Ok(None)`, any other I/O failure is an error. An empty root always
    /// reads as absent.
    fn read_file_optional(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        if self.root_is_empty() {
            return Ok(None);
        }
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(context(err, "read", path)),
        }
    }

    // --- settings/connection/cache writes ---

    fn write_token(&self, token: &str) -> io::Result<()> {
        write_atomic(&self.token_path(), token.as_bytes(), true)
    }

    fn write_connection(&self, connection: &Connection) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(connection).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed to serialize connection: {err}"),
            )
        })?;
        bytes.push(b'\n');
        write_atomic(&self.connection_path(), &bytes, false)
    }

    /// Best-effort restore of the token after a failed pair of writes; the
    /// original error is what the caller sees.
    fn restore_token(&self, old_token: Option<&str>) {
        match old_token {
            Some(token) => {
                let _ = write_atomic(&self.token_path(), token.as_bytes(), true);
            }
            None => {
                let _ = remove_file_if_exists(&self.token_path());
            }
        }
    }

    /// Clears every trace of the current/previous account except the
    /// device-level `settings.json`: all cache directories, all reading
    /// positions and the corrupt-connection backup. All steps are attempted;
    /// the first error is returned.
    fn clear_account_data(&self) -> io::Result<()> {
        let mut first_err = None;
        record_first(
            &mut first_err,
            remove_dir_if_exists(&self.cache_root()),
        );
        record_first(
            &mut first_err,
            remove_dir_if_exists(&self.positions_dir()),
        );
        record_first(
            &mut first_err,
            remove_file_if_exists(&self.connection_backup_path()),
        );
        first_err.map_or(Ok(()), Err)
    }

    // --- cache parsing ---

    fn parse_cached_entries(&self, bytes: &[u8], active_account: &str) -> CachedEntriesState {
        let file: CachedEntriesFile = match parse_json_object(bytes) {
            Some(file) => file,
            None => return CachedEntriesState::Corrupt,
        };
        if file.schema_version > CACHE_SCHEMA_VERSION {
            // Written by a newer app; do not guess at its fields.
            return CachedEntriesState::Foreign;
        }
        if let Some(account) = file.account.as_deref() {
            if account != active_account {
                // Defence in depth: a cache file copied/labelled for another
                // account must never be served as this account's data.
                return CachedEntriesState::Foreign;
            }
        }
        CachedEntriesState::Valid(file.entries.into_iter().map(Entry::from).collect())
    }

    // --- positions ---

    fn load_positions_map_for(
        &self,
        account_key: &str,
    ) -> io::Result<BTreeMap<String, ReadingPosition>> {
        if self.root_is_empty() {
            return Ok(BTreeMap::new());
        }
        let path = self.positions_path_for(account_key);
        let Some(bytes) = self.read_file_optional(&path)? else {
            return Ok(BTreeMap::new());
        };
        let mut file: PositionsFile = match parse_json_object::<PositionsFile>(&bytes) {
            Some(file) if file.schema_version <= POSITION_SCHEMA_VERSION => file,
            _ => {
                backup_corrupt_file(&path);
                return Ok(BTreeMap::new());
            }
        };
        file.positions.retain(|scope, position| {
            !scope.trim().is_empty()
                && position.entry_id > 0
                && position.offset_px.is_finite()
                && position.offset_px >= 0.0
        });
        Ok(file.positions)
    }

    fn write_positions_map_for(
        &self,
        account_key: &str,
        positions: &BTreeMap<String, ReadingPosition>,
    ) -> io::Result<()> {
        self.ensure_root()?;
        let file = PositionsFile {
            schema_version: POSITION_SCHEMA_VERSION,
            positions: positions.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&file).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed to serialize reading positions: {err}"),
            )
        })?;
        bytes.push(b'\n');
        write_atomic(&self.positions_path_for(account_key), &bytes, false)
    }
}

// ----------------------------------------------------------------------
// Connection helpers
// ----------------------------------------------------------------------

enum ConnectionState {
    Missing,
    Corrupt,
    Ok(Connection),
}

/// Cache/position scope name derived from a connection. Account scope is
/// `(base_url, user_id)`; the directory name only needs `user_id` because the
/// product is single-account and identity changes clear old data. A missing or
/// non-positive user id uses `default`.
fn account_key_for(connection: &Connection) -> String {
    match connection.user_id.filter(|id| *id > 0) {
        Some(id) => format!("user-{id}"),
        None => DEFAULT_ACCOUNT_KEY.to_owned(),
    }
}

/// Normalizes a base URL for account-identity comparison: scheme and host are
/// case-insensitive, a default port is dropped, trailing slashes are ignored,
/// and query/fragment are not part of the connection identity.
fn identity_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    match url::Url::parse(trimmed) {
        Ok(url) => {
            let mut identity = url.origin().ascii_serialization();
            let path = url.path().trim_end_matches('/');
            if !path.is_empty() {
                identity.push_str(path);
            }
            identity
        }
        // Not a parseable URL (should not happen for verified connections):
        // fall back to a conservative textual comparison.
        Err(_) => trimmed.to_ascii_lowercase(),
    }
}

/// Two connections are the same account when they have the same user id and
/// the same normalized base URL. `username` and timestamps are display data
/// and do not distinguish accounts.
fn same_account(a: &Connection, b: &Connection) -> bool {
    a.user_id == b.user_id && identity_base_url(&a.base_url) == identity_base_url(&b.base_url)
}

fn validate_connection(conn: &Connection) -> io::Result<Connection> {
    let cleaned = conn.cleaned();
    if cleaned.base_url.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "connection base_url must not be empty",
        ));
    }
    if cleaned.base_url.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "connection base_url must not contain control characters",
        ));
    }
    Ok(cleaned)
}

/// Trims the token and rejects empty or control-character content. The token
/// value is never included in an error message.
fn validate_token(token: &str) -> io::Result<String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "API token must not be empty",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "API token must not contain control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_scope(scope: &str) -> io::Result<String> {
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reading position scope key must not be empty",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reading position scope key must not contain control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_position(position: &ReadingPosition) -> io::Result<()> {
    if position.entry_id <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reading position entry_id must be positive",
        ));
    }
    if !position.offset_px.is_finite() || position.offset_px < 0.0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reading position offset_px must be a finite, non-negative number",
        ));
    }
    Ok(())
}

// ----------------------------------------------------------------------
// Cache entry serialization mirror
// ----------------------------------------------------------------------

/// Serialized mirror of `model::Entry`.
///
/// `model::Entry` intentionally derives only `Deserialize` (Miniflux payloads
/// are read-only DTOs and `model.rs` is outside this module's write scope), so
/// cache files round-trip through these private mirror types. Every field is
/// mirrored; no upstream credential field exists in `Feed`/`Entry` and none is
/// added here. Keep this mirror in sync with `model.rs`; if `Entry` ever gains
/// `Serialize`, this can be removed.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct StoredEntry {
    id: i64,
    feed_id: i64,
    status: String,
    title: String,
    url: String,
    published_at: String,
    created_at: String,
    changed_at: String,
    content: String,
    author: String,
    starred: bool,
    reading_time: i64,
    enclosure: Option<StoredEnclosure>,
    feed: Option<StoredFeed>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct StoredEnclosure {
    url: String,
    mime_type: String,
    size: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct StoredFeed {
    id: i64,
    title: String,
    site_url: String,
    feed_url: String,
    category: Option<StoredCategory>,
    disabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct StoredCategory {
    id: i64,
    title: String,
    feed_count: Option<i64>,
    total_unread: Option<i64>,
}

impl From<&Entry> for StoredEntry {
    fn from(entry: &Entry) -> Self {
        Self {
            id: entry.id,
            feed_id: entry.feed_id,
            status: entry.status.clone(),
            title: entry.title.clone(),
            url: entry.url.clone(),
            published_at: entry.published_at.clone(),
            created_at: entry.created_at.clone(),
            changed_at: entry.changed_at.clone(),
            content: entry.content.clone(),
            author: entry.author.clone(),
            starred: entry.starred,
            reading_time: entry.reading_time,
            enclosure: entry.enclosure.as_ref().map(StoredEnclosure::from),
            feed: entry.feed.as_ref().map(StoredFeed::from),
        }
    }
}

impl From<StoredEntry> for Entry {
    fn from(entry: StoredEntry) -> Self {
        Self {
            id: entry.id,
            feed_id: entry.feed_id,
            status: entry.status,
            title: entry.title,
            url: entry.url,
            published_at: entry.published_at,
            created_at: entry.created_at,
            changed_at: entry.changed_at,
            content: entry.content,
            author: entry.author,
            starred: entry.starred,
            reading_time: entry.reading_time,
            enclosure: entry.enclosure.map(Enclosure::from),
            feed: entry.feed.map(Feed::from),
        }
    }
}

impl From<&Enclosure> for StoredEnclosure {
    fn from(enclosure: &Enclosure) -> Self {
        Self {
            url: enclosure.url.clone(),
            mime_type: enclosure.mime_type.clone(),
            size: enclosure.size,
        }
    }
}

impl From<StoredEnclosure> for Enclosure {
    fn from(enclosure: StoredEnclosure) -> Self {
        Self {
            url: enclosure.url,
            mime_type: enclosure.mime_type,
            size: enclosure.size,
        }
    }
}

impl From<&Feed> for StoredFeed {
    fn from(feed: &Feed) -> Self {
        Self {
            id: feed.id,
            title: feed.title.clone(),
            site_url: feed.site_url.clone(),
            feed_url: feed.feed_url.clone(),
            category: feed.category.as_ref().map(StoredCategory::from),
            disabled: feed.disabled,
        }
    }
}

impl From<StoredFeed> for Feed {
    fn from(feed: StoredFeed) -> Self {
        Self {
            id: feed.id,
            title: feed.title,
            site_url: feed.site_url,
            feed_url: feed.feed_url,
            category: feed.category.map(Category::from),
            disabled: feed.disabled,
        }
    }
}

impl From<&Category> for StoredCategory {
    fn from(category: &Category) -> Self {
        Self {
            id: category.id,
            title: category.title.clone(),
            feed_count: category.feed_count,
            total_unread: category.total_unread,
        }
    }
}

impl From<StoredCategory> for Category {
    fn from(category: StoredCategory) -> Self {
        Self {
            id: category.id,
            title: category.title,
            feed_count: category.feed_count,
            total_unread: category.total_unread,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedEntriesFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    entries: Vec<StoredEntry>,
}

enum CachedEntriesState {
    Valid(Vec<Entry>),
    /// Broken JSON or otherwise unusable content for this account.
    Corrupt,
    /// Written for another account or a newer schema version; ignore, leave it.
    Foreign,
}

#[derive(Debug, Serialize, Deserialize)]
struct PositionsFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    positions: BTreeMap<String, ReadingPosition>,
}

// ----------------------------------------------------------------------
// Filesystem helpers
// ----------------------------------------------------------------------

/// Parses a JSON object into `T`; anything else (broken JSON, `null`, arrays,
/// scalars) is rejected. Requiring an object avoids serde's positional
/// sequence form for structs, so a stray `[]` is treated as corrupt rather
/// than silently accepted as an all-defaults record.
fn parse_json_object<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if !value.is_object() {
        return None;
    }
    serde_json::from_value(value).ok()
}

fn context(err: io::Error, action: &str, path: &Path) -> io::Error {
    io::Error::new(
        err.kind(),
        format!("failed to {action} {}: {err}", path.display()),
    )
}

fn record_first(first: &mut Option<io::Error>, result: io::Result<()>) {
    if let Err(err) = result {
        if first.is_none() {
            *first = Some(err);
        }
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("data");
    path.with_file_name(format!("{file_name}{CORRUPT_SUFFIX}"))
}

/// Moves a corrupt file to `<name>.corrupt`, replacing an older backup.
/// Best effort: if the backup cannot be made the original is left in place.
fn backup_corrupt_file(path: &Path) {
    let backup = backup_path(path);
    if fs::rename(path, &backup).is_ok() {
        return;
    }
    // Some platforms refuse to rename over an existing destination in one
    // step; retry once after removing the previous backup.
    if fs::remove_file(&backup).is_ok() && fs::rename(path, &backup).is_ok() {
        return;
    }
    // Leave the original untouched; the caller still returns defaults/None.
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(context(err, "remove", path)),
    }
}

fn remove_dir_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(context(err, "remove directory", path)),
    }
}

fn unique_temp_path(target: &Path) -> PathBuf {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("tmp");
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{file_name}.tmp-{}-{sequence}", std::process::id()))
}

/// Atomically replaces `path` with `bytes`: write a unique temporary file next
/// to the target, flush it to disk, then rename it over the target. The
/// temporary file is removed if any step fails. `secret` files (`token`) are
/// created with mode 0600 on Unix; everything else uses the process default
/// (the root is expected to be a private app directory).
fn write_atomic(path: &Path, bytes: &[u8], secret: bool) -> io::Result<()> {
    // `secret` only changes the file mode, which is enforced on Unix; on other
    // platforms the private root directory's ACL is the protection boundary.
    #[cfg(not(unix))]
    let _ = secret;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| context(err, "create directory", parent))?;

    let temp_path = unique_temp_path(path);
    // Only clean up a temporary file that this call actually created. If
    // `create_new` fails because the name already exists (e.g. a leftover from
    // a crashed process that had the same pid), the existing file is not ours
    // to delete; the next call uses a fresh counter value.
    let mut temp_created = false;
    let result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if secret { 0o600 } else { 0o644 });
        }
        let mut file = options
            .open(&temp_path)
            .map_err(|err| context(err, "create temporary file", &temp_path))?;
        temp_created = true;
        file.write_all(bytes)
            .map_err(|err| context(err, "write", &temp_path))?;
        file.sync_all()
            .map_err(|err| context(err, "sync", &temp_path))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if secret {
                // Be explicit in case the process umask was wider than 0600.
                fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))
                    .map_err(|err| context(err, "set permissions on", &temp_path))?;
            }
        }
        // Close before renaming; on Windows this avoids holding a handle to
        // the file being replaced.
        drop(file);
        fs::rename(&temp_path, path).map_err(|err| context(err, "replace", path))?;
        #[cfg(unix)]
        {
            // Best effort: persist the rename itself so a power loss right
            // after this call cannot resurrect the previous file.
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    })();

    if result.is_err() && temp_created {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[derive(Debug, Clone)]
struct CacheFileInfo {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

/// Recursively lists regular files under `dir`. Symlinks and special files are
/// skipped (`DirEntry::file_type` / `metadata` do not follow links), so cache
/// accounting and eviction never leave the cache directory. Missing or
/// unreadable directories simply contribute no files.
fn collect_cache_files(dir: &Path) -> Vec<CacheFileInfo> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    files.push(CacheFileInfo {
                        path,
                        len: metadata.len(),
                        modified: metadata.modified().ok(),
                    });
                }
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{NotificationMode, NotificationScope, OpenMode, Theme};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Per-test temporary root with automatic cleanup.
    struct TestRoot {
        path: PathBuf,
    }

    impl TestRoot {
        fn new(name: &str) -> Self {
            let sequence = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "fokus-storage-{}-{}-{name}",
                std::process::id(),
                sequence
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn storage(&self) -> Storage {
            Storage::new(self.path.clone())
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn sample_connection(user_id: i64) -> Connection {
        Connection {
            base_url: "https://fokus.example.com".into(),
            user_id: Some(user_id),
            username: format!("user{user_id}"),
            ..Connection::default()
        }
    }

    fn sample_entry(id: i64) -> Entry {
        Entry {
            id,
            feed_id: 7,
            status: if id % 2 == 0 { "read".into() } else { "unread".into() },
            title: format!("Title {id}"),
            url: format!("https://example.com/{id}"),
            published_at: "2026-12-15T08:00:00Z".into(),
            created_at: "2026-12-15T08:00:01Z".into(),
            changed_at: "2026-12-15T08:00:02Z".into(),
            content: format!("<p>Body {id}</p>"),
            author: "Author".into(),
            starred: id % 2 == 0,
            reading_time: 3,
            enclosure: None,
            feed: None,
        }
    }

    fn rich_entry() -> Entry {
        Entry {
            id: 42,
            feed_id: 7,
            status: "read".into(),
            title: "富文本条目".into(),
            url: "https://example.com/post/42".into(),
            published_at: "2026-12-15T08:00:00Z".into(),
            created_at: "2026-12-15T08:00:01Z".into(),
            changed_at: "2026-12-15T08:00:02Z".into(),
            content: "<h1>标题</h1><p>正文 &amp; 内容</p>".into(),
            author: "作者".into(),
            starred: true,
            reading_time: 12,
            enclosure: Some(Enclosure {
                url: "https://example.com/a.mp4".into(),
                mime_type: "video/mp4".into(),
                size: Some(123_456),
            }),
            feed: Some(Feed {
                id: 7,
                title: "来源".into(),
                site_url: "https://example.com".into(),
                feed_url: "https://example.com/feed.xml".into(),
                category: Some(Category {
                    id: 3,
                    title: "分类".into(),
                    feed_count: Some(4),
                    total_unread: Some(9),
                }),
                disabled: false,
            }),
        }
    }

    fn assert_no_temp_files(dir: &Path) {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            let Ok(entries) = fs::read_dir(&current) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                assert!(
                    !name.contains(".tmp-"),
                    "leftover temporary file: {}",
                    entry.path().display()
                );
                if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    stack.push(entry.path());
                }
            }
        }
    }

    fn write_connection_file_raw(storage: &Storage, connection: &Connection) {
        fs::write(
            storage.connection_path(),
            serde_json::to_vec(connection).unwrap(),
        )
        .unwrap();
    }

    fn set_modified(path: &Path, seconds_after_epoch: u64) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds_after_epoch);
        file.set_times(fs::FileTimes::new().set_modified(time))
            .unwrap();
    }

    // ------------------------------------------------------------------
    // Settings persistence
    // ------------------------------------------------------------------

    #[test]
    fn settings_round_trip_and_atomic_overwrite() {
        let root = TestRoot::new("settings-roundtrip");
        let storage = root.storage();
        let path = root.path().join("settings.json");
        assert!(!path.exists());
        assert_eq!(storage.load_settings(), Settings::default());

        let mut settings = Settings {
            theme: Theme::Dark,
            list_font_index: 3,
            read_font_index: 0,
            open_mode: OpenMode::Browser,
            remember_position: false,
            notification_enabled: true,
            notification_mode: NotificationMode::PerEntry,
            notification_scope: NotificationScope::Selected,
            selected_feed_ids: vec![4, 9],
            dnd_enabled: true,
            dnd_start_minutes: 23 * 60,
            dnd_end_minutes: 7 * 60,
            sync_enabled: false,
            sync_interval_minutes: 180,
            wifi_only_sync: true,
            offline_enabled: false,
            cache_limit_mb: 1024,
            ..Settings::default()
        };
        storage.save_settings(&settings).unwrap();
        assert!(path.is_file());
        assert_eq!(storage.load_settings(), settings);
        assert_no_temp_files(root.path());

        // Overwrite with different values: the file is replaced, never appended.
        settings.theme = Theme::Light;
        settings.list_font_index = 0;
        storage.save_settings(&settings).unwrap();
        assert_eq!(storage.load_settings(), settings);
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["theme"], "light");
        assert_eq!(parsed["list_font_index"], 0);
        assert_eq!(parsed["selected_feed_ids"], serde_json::json!([4, 9]));
        assert_no_temp_files(root.path());
    }

    #[test]
    fn corrupt_settings_fall_back_to_defaults_and_are_backed_up() {
        let root = TestRoot::new("settings-corrupt");
        let storage = root.storage();
        let path = root.path().join("settings.json");
        let garbage = b"{ this is not json";
        fs::write(&path, garbage).unwrap();

        assert_eq!(storage.load_settings(), Settings::default());
        assert!(!path.exists(), "corrupt settings.json is moved aside");
        let backup = root.path().join("settings.json.corrupt");
        assert_eq!(fs::read(&backup).unwrap().as_slice(), garbage);

        // Wrong top-level type is corrupt too; the newer backup replaces the old.
        fs::write(&path, b"[]").unwrap();
        assert_eq!(storage.load_settings(), Settings::default());
        assert_eq!(fs::read(&backup).unwrap().as_slice(), b"[]");

        // Recovery: saving writes a valid file and leaves the backup for diagnosis.
        let mut settings = Settings::default();
        settings.theme = Theme::Dark;
        storage.save_settings(&settings).unwrap();
        assert_eq!(storage.load_settings(), settings);
        assert_eq!(fs::read(&backup).unwrap().as_slice(), b"[]");
        assert_no_temp_files(root.path());
    }

    #[test]
    fn invalid_settings_values_are_normalized_on_load_and_save() {
        let root = TestRoot::new("settings-normalize");
        let storage = root.storage();
        let path = root.path().join("settings.json");
        fs::write(
            &path,
            r#"{"theme":"dark","list_font_index":9,"read_font_index":7,"sync_interval_minutes":45,"cache_limit_mb":300,"dnd_start_minutes":1440,"dnd_end_minutes":5000,"selected_feed_ids":[3,-1,3,4],"open_mode":"InApp"}"#,
        )
        .unwrap();

        let loaded = storage.load_settings();
        assert_eq!(loaded.theme, Theme::Dark);
        assert_eq!(loaded.list_font_index, 1);
        assert_eq!(loaded.read_font_index, 1);
        assert_eq!(loaded.sync_interval_minutes, 30);
        assert_eq!(loaded.cache_limit_mb, 500);
        assert_eq!(loaded.dnd_start_minutes, 22 * 60);
        assert_eq!(loaded.dnd_end_minutes, 8 * 60);
        assert_eq!(loaded.selected_feed_ids, vec![3, 4]);
        assert_eq!(loaded.open_mode, OpenMode::InApp);

        // Loading does not rewrite the file; saving writes the normalized form.
        let raw_before = fs::read_to_string(&path).unwrap();
        assert!(raw_before.contains("1440"));
        storage.save_settings(&loaded).unwrap();
        let raw_after = fs::read_to_string(&path).unwrap();
        assert!(!raw_after.contains("1440"));
        assert_eq!(storage.load_settings(), loaded);

        // Saving a struct that holds invalid values writes normalized values.
        let invalid = Settings {
            list_font_index: 200,
            sync_interval_minutes: 7,
            cache_limit_mb: 12,
            ..Settings::default()
        };
        storage.save_settings(&invalid).unwrap();
        let persisted: Settings =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(persisted.list_font_index, 1);
        assert_eq!(persisted.sync_interval_minutes, 30);
        assert_eq!(persisted.cache_limit_mb, 500);
    }

    // ------------------------------------------------------------------
    // Connection and token separation
    // ------------------------------------------------------------------

    #[test]
    fn connection_and_token_are_stored_separately() {
        let root = TestRoot::new("connection-token");
        let storage = root.storage();
        let conn = Connection {
            base_url: "https://fokus.example.com".into(),
            user_id: Some(42),
            username: "admin".into(),
            last_sync_at: Some("2026-12-16T00:00:00Z".into()),
            verified_at: Some("2026-12-15T23:00:00Z".into()),
        };
        let token = "s3cr3t-token-value-1234567890";
        storage.save_connection(&conn, &format!("  {token}\n")).unwrap();

        // connection.json contains exactly the non-secret connection fields.
        let raw = fs::read_to_string(storage.connection_path()).unwrap();
        assert!(!raw.contains(token));
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["base_url"], "https://fokus.example.com");
        assert_eq!(value["user_id"], 42);
        assert_eq!(value["username"], "admin");
        assert_eq!(value["last_sync_at"], "2026-12-16T00:00:00Z");
        assert_eq!(value["verified_at"], "2026-12-15T23:00:00Z");
        assert!(value.get("token").is_none());
        assert_eq!(value.as_object().unwrap().len(), 5);

        // The token lives alone in the dedicated file, trimmed.
        assert_eq!(fs::read_to_string(storage.token_path()).unwrap(), token);
        assert_eq!(storage.load_token().unwrap().as_deref(), Some(token));
        assert_eq!(storage.load_connection().unwrap(), Some(conn.clone()));

        // Debug output cannot leak the token (Connection has no token field).
        assert!(!format!("{:?}", storage).contains(token));
        assert!(!format!("{:?}", conn).contains(token));

        // Neither settings nor cache files contain the token either.
        storage.save_settings(&Settings::default()).unwrap();
        assert!(!fs::read_to_string(storage.settings_path())
            .unwrap()
            .contains(token));
        storage.save_cached_entries(&[sample_entry(1)]).unwrap();
        assert!(!fs::read_to_string(storage.entries_path_for("user-42"))
            .unwrap()
            .contains(token));
        assert_no_temp_files(root.path());
    }

    #[test]
    fn save_connection_validates_token_and_base_url_without_echoing_secrets() {
        let root = TestRoot::new("connection-validation");
        let storage = root.storage();
        let conn = sample_connection(1);

        let err = storage.save_connection(&conn, "   ").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!storage.connection_path().exists());
        assert!(!storage.token_path().exists());

        let secret = "abc\ndef-secret-token";
        let err = storage.save_connection(&conn, secret).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!err.to_string().contains("secret-token"));
        assert!(!err.to_string().contains("abc"));
        assert!(!storage.connection_path().exists());
        assert!(!storage.token_path().exists());

        let bad_conn = Connection {
            base_url: "   ".into(),
            ..conn.clone()
        };
        let err = storage.save_connection(&bad_conn, "valid-token").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!storage.connection_path().exists());
        assert!(!storage.token_path().exists());

        let bad_conn = Connection {
            base_url: "https://fokus.example.com/\nX-Injected: 1".into(),
            ..conn.clone()
        };
        let err = storage.save_connection(&bad_conn, "valid-token").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!storage.connection_path().exists());
        assert!(!storage.token_path().exists());
    }

    #[test]
    fn failed_connection_writes_do_not_leave_a_half_saved_session() {
        let root = TestRoot::new("connection-write-failure");
        let storage = root.storage();
        let conn = sample_connection(1);
        storage.save_connection(&conn, "old-token").unwrap();
        let connection_before = fs::read(storage.connection_path()).unwrap();

        // Block the token write by putting a directory where the token file
        // belongs. For the same account the token is written first, so a
        // failure there must leave connection.json untouched.
        fs::remove_file(storage.token_path()).unwrap();
        fs::create_dir_all(storage.token_path()).unwrap();
        assert!(storage.save_connection(&conn, "new-token").is_err());
        assert_eq!(
            fs::read(storage.connection_path()).unwrap(),
            connection_before
        );
        assert!(storage.token_path().is_dir());
        assert_no_temp_files(root.path());

        // A first connection whose token cannot be written must not leave a
        // connection behind either.
        let root2 = TestRoot::new("connection-write-failure-first");
        let storage2 = root2.storage();
        fs::create_dir_all(storage2.token_path()).unwrap();
        assert!(storage2
            .save_connection(&sample_connection(2), "token")
            .is_err());
        assert!(!storage2.connection_path().exists());
        assert_eq!(storage2.load_connection().unwrap(), None);
        assert_no_temp_files(root2.path());
    }

    #[test]
    fn connection_is_trimmed_and_invalid_user_ids_are_treated_as_unknown() {
        let root = TestRoot::new("connection-cleaning");
        let storage = root.storage();
        fs::write(
            storage.connection_path(),
            r#"{"base_url":"  https://fokus.example.com  ","user_id":0,"username":" admin ","last_sync_at":"  ","verified_at":"2026-12-15T00:00:00Z"}"#,
        )
        .unwrap();
        let conn = storage.load_connection().unwrap().unwrap();
        assert_eq!(conn.base_url, "https://fokus.example.com");
        assert_eq!(conn.user_id, None);
        assert_eq!(conn.username, "admin");
        assert_eq!(conn.last_sync_at, None);
        assert_eq!(conn.verified_at.as_deref(), Some("2026-12-15T00:00:00Z"));
        // Unknown user id -> default cache scope.
        assert_eq!(storage.cache_dir(), root.path().join("cache").join("default"));

        // Unknown fields are ignored on load and never copied into the saved file.
        fs::write(
            storage.connection_path(),
            r#"{"base_url":"https://fokus.example.com","user_id":7,"username":"admin","token":"leaked-token","extra":{"x":1}}"#,
        )
        .unwrap();
        let conn = storage.load_connection().unwrap().unwrap();
        assert_eq!(conn.user_id, Some(7));
        storage.save_connection(&conn, "real-token").unwrap();
        let raw = fs::read_to_string(storage.connection_path()).unwrap();
        assert!(!raw.contains("leaked-token"));
        assert!(!raw.contains("real-token"));
        assert!(!raw.contains("extra"));
    }

    #[test]
    fn corrupt_connection_returns_none_and_is_backed_up() {
        let root = TestRoot::new("connection-corrupt");
        let storage = root.storage();
        let path = storage.connection_path();
        fs::write(&path, b"not-json").unwrap();

        assert_eq!(storage.load_connection().unwrap(), None);
        assert!(!path.exists());
        assert_eq!(
            fs::read(root.path().join("connection.json.corrupt"))
                .unwrap()
                .as_slice(),
            b"not-json"
        );

        // Valid JSON with an empty base_url is unusable and treated as corrupt.
        fs::write(&path, r#"{"base_url":"   ","username":"admin"}"#).unwrap();
        assert_eq!(storage.load_connection().unwrap(), None);
        assert!(!path.exists());
        assert_eq!(
            fs::read(root.path().join("connection.json.corrupt"))
                .unwrap()
                .as_slice(),
            br#"{"base_url":"   ","username":"admin"}"#
        );
    }

    #[test]
    fn missing_or_blank_token_reads_as_none() {
        let root = TestRoot::new("token-blank");
        let storage = root.storage();
        assert_eq!(storage.load_token().unwrap(), None);
        fs::write(storage.token_path(), b"  \n\t ").unwrap();
        assert_eq!(storage.load_token().unwrap(), None);
        // A corrupt (non-UTF-8) token file is treated as no token, not an error.
        fs::write(storage.token_path(), [0xff, 0xfe, 0xfd]).unwrap();
        assert_eq!(storage.load_token().unwrap(), None);
    }

    #[test]
    fn token_replacement_for_same_account_keeps_cache_and_positions() {
        let root = TestRoot::new("token-replace");
        let storage = root.storage();
        let conn = Connection {
            base_url: "https://fokus.example.com".into(),
            user_id: Some(42),
            username: "admin".into(),
            ..Connection::default()
        };
        storage.save_connection(&conn, "old-token").unwrap();
        storage
            .save_cached_entries(&[sample_entry(1), sample_entry(2)])
            .unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(1, 120.5))
            .unwrap();

        // Same account: host case and a trailing slash are not a new identity.
        let same = Connection {
            base_url: "https://FOKUS.example.com/".into(),
            ..conn.clone()
        };
        storage.save_connection(&same, "  new-token  ").unwrap();

        assert_eq!(storage.load_token().unwrap().as_deref(), Some("new-token"));
        assert_eq!(fs::read_to_string(storage.token_path()).unwrap(), "new-token");
        assert_eq!(
            storage.load_cached_entries().unwrap(),
            vec![sample_entry(1), sample_entry(2)]
        );
        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(1, 120.5))
        );
        // The stored connection is cleaned (trimmed) and keeps the new base URL.
        let stored = storage.load_connection().unwrap().unwrap();
        assert_eq!(stored.base_url, "https://FOKUS.example.com/");
        assert_eq!(storage.cache_dir(), root.path().join("cache").join("user-42"));
        assert_no_temp_files(root.path());
    }

    // ------------------------------------------------------------------
    // Account switching and logout
    // ------------------------------------------------------------------

    #[test]
    fn account_switch_clears_previous_cache_positions_and_token() {
        let root = TestRoot::new("account-switch");
        let storage = root.storage();
        let old = sample_connection(1);
        storage.save_connection(&old, "token-one").unwrap();
        storage.save_cached_entries(&[sample_entry(1)]).unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(1, 10.0))
            .unwrap();
        let old_images = storage.images_dir();
        fs::create_dir_all(&old_images).unwrap();
        fs::write(old_images.join("old.png"), b"old-image").unwrap();
        let old_cache = storage.cache_dir();
        let old_positions = root.path().join("positions").join("user-1.json");
        assert!(old_cache.is_dir());
        assert!(old_positions.is_file());

        let new = sample_connection(2);
        storage.save_connection(&new, "token-two").unwrap();

        assert_eq!(storage.load_token().unwrap().as_deref(), Some("token-two"));
        assert_eq!(fs::read_to_string(storage.token_path()).unwrap(), "token-two");
        assert_eq!(storage.load_connection().unwrap().unwrap().user_id, Some(2));
        assert_eq!(storage.cache_dir(), root.path().join("cache").join("user-2"));
        assert!(!old_cache.exists(), "old account cache dir is removed");
        assert!(!old_images.exists());
        assert!(!old_positions.exists(), "old account positions are removed");
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
        assert_eq!(storage.cache_stats(), CacheStats::default());
    }

    #[test]
    fn account_switch_on_same_user_id_but_different_server_clears_data() {
        let root = TestRoot::new("account-switch-server");
        let storage = root.storage();
        let server_a = Connection {
            base_url: "https://a.example.com".into(),
            user_id: Some(1),
            username: "one".into(),
            ..Connection::default()
        };
        storage.save_connection(&server_a, "token-a").unwrap();
        storage.save_cached_entries(&[sample_entry(1)]).unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(1, 10.0))
            .unwrap();

        let server_b = Connection {
            base_url: "https://b.example.com".into(),
            user_id: Some(1),
            username: "one".into(),
            ..Connection::default()
        };
        storage.save_connection(&server_b, "token-b").unwrap();

        // The cache directory name (user id) is the same for both servers, so
        // the old account's data must be cleared to prevent cross-server leakage.
        assert_eq!(storage.cache_dir(), root.path().join("cache").join("user-1"));
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
        assert_eq!(storage.cache_stats(), CacheStats::default());
        assert_eq!(storage.load_token().unwrap().as_deref(), Some("token-b"));
    }

    #[test]
    fn first_connection_clears_orphaned_cache_and_positions() {
        let root = TestRoot::new("orphan-cleanup");
        let storage = root.storage();
        // Leftovers from a previous session whose connection file is gone.
        fs::create_dir_all(storage.images_dir()).unwrap();
        fs::write(storage.images_dir().join("stale.png"), b"stale").unwrap();
        fs::create_dir_all(root.path().join("positions")).unwrap();
        fs::write(root.path().join("positions").join("user-1.json"), b"{}").unwrap();
        fs::write(root.path().join("connection.json.corrupt"), b"old").unwrap();

        storage.save_connection(&sample_connection(1), "token").unwrap();

        assert!(!storage.images_dir().exists());
        assert!(!root.path().join("positions").join("user-1.json").exists());
        assert!(!root.path().join("connection.json.corrupt").exists());
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
    }

    #[test]
    fn clear_connection_clears_credentials_cache_and_positions_but_keeps_settings() {
        let root = TestRoot::new("clear-connection");
        let storage = root.storage();
        let settings = Settings {
            theme: Theme::Dark,
            list_font_index: 3,
            notification_enabled: true,
            selected_feed_ids: vec![3],
            ..Settings::default()
        };
        storage.save_settings(&settings).unwrap();
        let conn = sample_connection(42);
        storage.save_connection(&conn, "token-value").unwrap();
        storage
            .save_cached_entries(&[sample_entry(1), sample_entry(2)])
            .unwrap();
        fs::create_dir_all(storage.images_dir()).unwrap();
        fs::write(storage.images_dir().join("a.png"), b"png").unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(1, 10.0))
            .unwrap();
        storage
            .save_last_position("feed:7", &ReadingPosition::new(2, 20.0))
            .unwrap();
        fs::write(root.path().join("connection.json.corrupt"), b"old").unwrap();

        storage.clear_connection().unwrap();

        assert_eq!(storage.load_connection().unwrap(), None);
        assert_eq!(storage.load_token().unwrap(), None);
        assert!(!storage.connection_path().exists());
        assert!(!storage.token_path().exists());
        assert!(!root.path().join("connection.json.corrupt").exists());
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
        assert_eq!(storage.load_last_position("feed:7").unwrap(), None);
        assert_eq!(storage.cache_stats(), CacheStats::default());
        assert!(!root.path().join("cache").exists());
        assert!(!root.path().join("positions").exists());
        // Device preferences are kept.
        assert_eq!(storage.load_settings(), settings);
        assert!(storage.settings_path().is_file());
        assert_no_temp_files(root.path());
    }

    #[test]
    fn clear_connection_is_idempotent() {
        let root = TestRoot::new("clear-connection-idempotent");
        let storage = root.storage();
        storage.clear_connection().unwrap();
        storage.clear_connection().unwrap();
        assert_eq!(storage.load_connection().unwrap(), None);
        assert_eq!(storage.load_token().unwrap(), None);
        assert!(!storage.connection_path().exists());
        assert!(!storage.token_path().exists());
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
    }

    // ------------------------------------------------------------------
    // Cache contents, stats, clearing and limits
    // ------------------------------------------------------------------

    #[test]
    fn cached_entries_round_trip_all_model_fields() {
        let root = TestRoot::new("cache-roundtrip");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();

        let entries = vec![rich_entry(), sample_entry(5)];
        storage.save_cached_entries(&entries).unwrap();
        let loaded = storage.load_cached_entries().unwrap();
        assert_eq!(loaded, entries);
        assert_eq!(
            loaded[0].feed.as_ref().unwrap().category.as_ref().unwrap().title,
            "分类"
        );
        assert_eq!(loaded[1].feed, None);
        assert_eq!(loaded[1].enclosure, None);
        assert_eq!(loaded[0].enclosure.as_ref().unwrap().size, Some(123_456));
        assert!(loaded[0].is_read());
        assert!(loaded[0].starred);

        // Missing fields inside a cached entry fall back to model defaults.
        let raw = r#"{"schema_version":1,"account":"user-42","entries":[{"id":9,"title":"partial"}]}"#;
        fs::write(storage.entries_path_for("user-42"), raw).unwrap();
        let loaded = storage.load_cached_entries().unwrap();
        assert_eq!(
            loaded,
            vec![Entry {
                id: 9,
                title: "partial".into(),
                ..Entry::default()
            }]
        );
    }

    #[test]
    fn corrupt_cached_entries_are_dropped_and_read_as_empty() {
        let root = TestRoot::new("cache-corrupt");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        let path = storage.entries_path_for("user-42");
        fs::create_dir_all(storage.cache_dir()).unwrap();
        fs::write(&path, b"{ not json").unwrap();

        // Stats never invent entries from a broken file and do not delete it.
        assert_eq!(storage.cache_stats().entry_count, 0);
        assert!(path.exists());
        // Loading returns empty and drops the unusable cache file.
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert!(!path.exists());
        assert_eq!(storage.load_cached_entries().unwrap(), Vec::<Entry>::new());
        assert_eq!(storage.cache_stats(), CacheStats::default());
    }

    #[test]
    fn cache_stats_counts_entries_images_and_bytes() {
        let root = TestRoot::new("cache-stats");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        assert_eq!(storage.cache_stats(), CacheStats::default());
        assert_eq!(storage.cache_size_bytes(), 0);

        storage
            .save_cached_entries(&[sample_entry(1), sample_entry(2), sample_entry(3)])
            .unwrap();
        fs::create_dir_all(storage.images_dir()).unwrap();
        fs::write(storage.images_dir().join("one.png"), vec![0u8; 1000]).unwrap();
        fs::write(storage.images_dir().join("two.jpg"), vec![0u8; 2048]).unwrap();
        fs::write(storage.images_dir().join("notes.txt"), b"not an image").unwrap();

        let entries_len = fs::metadata(storage.cache_dir().join("entries.json"))
            .unwrap()
            .len();
        let stats = storage.cache_stats();
        assert_eq!(stats.entry_count, 3);
        // Image count is every regular file under images/ (the images module
        // owns the extension policy); bytes cover the whole account cache dir.
        assert_eq!(stats.image_count, 3);
        assert_eq!(
            stats.bytes,
            entries_len + 1000 + 2048 + b"not an image".len() as u64
        );
        assert_eq!(storage.cache_size_bytes(), stats.bytes);

        // A stray file in the cache dir counts toward bytes but not images.
        fs::write(storage.cache_dir().join("extra.bin"), vec![1u8; 300]).unwrap();
        let stats = storage.cache_stats();
        assert_eq!(stats.image_count, 3);
        assert_eq!(
            stats.bytes,
            entries_len + 1000 + 2048 + b"not an image".len() as u64 + 300
        );
    }

    #[test]
    fn clear_cache_clears_only_entries_and_images() {
        let root = TestRoot::new("clear-cache");
        let storage = root.storage();
        let settings = Settings {
            theme: Theme::Light,
            ..Settings::default()
        };
        storage.save_settings(&settings).unwrap();
        let conn = sample_connection(42);
        storage.save_connection(&conn, "token-value").unwrap();
        storage.save_cached_entries(&[sample_entry(1)]).unwrap();
        fs::create_dir_all(storage.images_dir()).unwrap();
        fs::write(storage.images_dir().join("a.png"), b"png-bytes").unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(1, 42.0))
            .unwrap();

        storage.clear_cache().unwrap();

        assert_eq!(storage.load_cached_entries().unwrap(), Vec::<Entry>::new());
        assert_eq!(storage.cache_stats(), CacheStats::default());
        assert_eq!(storage.cache_size_bytes(), 0);
        assert!(!root.path().join("cache").exists());
        // Connection, token, settings and reading positions are untouched.
        assert_eq!(storage.load_connection().unwrap(), Some(conn));
        assert_eq!(storage.load_token().unwrap().as_deref(), Some("token-value"));
        assert_eq!(storage.load_settings(), settings);
        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(1, 42.0))
        );

        // Caching works again after a clear.
        storage.save_cached_entries(&[sample_entry(3)]).unwrap();
        assert_eq!(storage.load_cached_entries().unwrap(), vec![sample_entry(3)]);
    }

    #[test]
    fn cache_and_positions_are_isolated_per_account_directory() {
        let root = TestRoot::new("cache-isolation");
        let storage = root.storage();
        let account_one = sample_connection(1);
        let account_two = sample_connection(2);

        storage.save_connection(&account_one, "token-one").unwrap();
        storage.save_cached_entries(&[sample_entry(1)]).unwrap();
        fs::create_dir_all(storage.images_dir()).unwrap();
        fs::write(storage.images_dir().join("one.png"), vec![1u8; 500]).unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(1, 11.0))
            .unwrap();

        // Simulate connection.json pointing at another account without going
        // through save_connection's cleanup (e.g. an externally replaced file):
        // the per-account directories still keep the data apart.
        write_connection_file_raw(&storage, &account_two);
        assert_eq!(storage.cache_dir(), root.path().join("cache").join("user-2"));
        assert_eq!(
            storage.images_dir(),
            root.path().join("cache").join("user-2").join("images")
        );
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
        assert_eq!(storage.cache_stats(), CacheStats::default());

        storage
            .save_cached_entries(&[sample_entry(2), sample_entry(3)])
            .unwrap();
        storage
            .save_last_position("all", &ReadingPosition::new(2, 22.0))
            .unwrap();
        fs::create_dir_all(storage.images_dir()).unwrap();
        fs::write(storage.images_dir().join("two.png"), vec![2u8; 700]).unwrap();
        assert_eq!(
            storage.load_cached_entries().unwrap(),
            vec![sample_entry(2), sample_entry(3)]
        );
        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(2, 22.0))
        );
        let stats_two = storage.cache_stats();
        assert_eq!(stats_two.image_count, 1);
        assert_eq!(
            stats_two.bytes,
            fs::metadata(storage.cache_dir().join("entries.json"))
                .unwrap()
                .len()
                + 700
        );

        // Switching the connection back reveals the first account's data intact.
        write_connection_file_raw(&storage, &account_one);
        assert_eq!(storage.load_cached_entries().unwrap(), vec![sample_entry(1)]);
        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(1, 11.0))
        );
        let stats_one = storage.cache_stats();
        assert_eq!(stats_one.image_count, 1);
        assert_eq!(
            stats_one.bytes,
            fs::metadata(storage.cache_dir().join("entries.json"))
                .unwrap()
                .len()
                + 500
        );
    }

    #[test]
    fn cache_file_written_for_another_account_is_ignored_not_deleted() {
        let root = TestRoot::new("cache-foreign");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        // A valid cache file in user-42's directory but labelled user-7.
        let file = CachedEntriesFile {
            schema_version: CACHE_SCHEMA_VERSION,
            account: Some("user-7".into()),
            entries: vec![StoredEntry::from(&sample_entry(1))],
        };
        let path = storage.entries_path_for("user-42");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert!(path.exists(), "a foreign/unsupported cache file is left alone");
        assert_eq!(storage.cache_stats().entry_count, 0);
    }

    #[test]
    fn foreign_schema_version_cache_is_ignored_not_deleted() {
        let root = TestRoot::new("cache-future");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        let raw = r#"{"schema_version":99,"account":"user-42","entries":[{"id":1,"title":"future"}]}"#;
        let path = storage.entries_path_for("user-42");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, raw).unwrap();

        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert!(path.exists());
        assert_eq!(storage.cache_stats().entry_count, 0);
    }

    #[test]
    fn enforce_cache_limit_evicts_oldest_cache_files_first() {
        let root = TestRoot::new("enforce-limit");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        storage.save_cached_entries(&[sample_entry(1)]).unwrap();
        fs::create_dir_all(storage.images_dir()).unwrap();

        let images = storage.images_dir();
        let oldest = images.join("oldest.jpg");
        let middle = images.join("middle.jpg");
        let newest = images.join("newest.jpg");
        for (path, size) in [
            (&oldest, 400 * 1024usize),
            (&middle, 400 * 1024),
            (&newest, 500 * 1024),
        ] {
            fs::write(path, vec![0u8; size]).unwrap();
        }
        // Deterministic order: oldest < middle < newest.
        set_modified(&oldest, 1_700_000_000);
        set_modified(&middle, 1_700_000_100);
        set_modified(&newest, 1_700_000_200);

        assert!(storage.cache_size_bytes() > 1024 * 1024);
        assert_eq!(storage.cache_stats().image_count, 3);

        // Unlimited (0) never evicts anything.
        storage.enforce_cache_limit(0).unwrap();
        assert_eq!(storage.cache_stats().image_count, 3);

        // 1 MB limit: the oldest image goes; entries.json is kept because that
        // is enough to bring the cache under the limit.
        storage.enforce_cache_limit(1).unwrap();
        assert!(!oldest.exists(), "oldest image is evicted first");
        assert!(middle.exists());
        assert!(newest.exists());
        assert!(storage.cache_dir().join("entries.json").exists());
        let stats = storage.cache_stats();
        assert_eq!(stats.image_count, 2);
        assert_eq!(stats.entry_count, 1);
        assert!(stats.bytes <= 1024 * 1024);
        assert!(stats.bytes >= 900 * 1024);

        // Already within the limit: no-op.
        storage.enforce_cache_limit(1).unwrap();
        assert!(middle.exists() && newest.exists());
        assert_eq!(storage.cache_stats().image_count, 2);
    }

    #[test]
    fn enforce_cache_limit_removes_entries_as_last_resort() {
        let root = TestRoot::new("enforce-entries");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        let mut big = sample_entry(1);
        big.content = "x".repeat(2 * 1024 * 1024);
        storage.save_cached_entries(&[big]).unwrap();
        assert!(storage.cache_size_bytes() > 1024 * 1024);

        storage.enforce_cache_limit(1).unwrap();

        assert!(!storage.cache_dir().join("entries.json").exists());
        assert_eq!(storage.cache_stats().entry_count, 0);
        assert!(storage.cache_size_bytes() <= 1024 * 1024);
    }

    // ------------------------------------------------------------------
    // Reading positions
    // ------------------------------------------------------------------

    #[test]
    fn reading_positions_round_trip_by_scope() {
        let root = TestRoot::new("positions");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();

        assert_eq!(storage.load_last_position("all").unwrap(), None);
        storage
            .save_last_position("all", &ReadingPosition::new(42, 180.5))
            .unwrap();
        storage
            .save_last_position("feed:7", &ReadingPosition::new(43, 0.0))
            .unwrap();
        storage
            .save_last_position("starred", &ReadingPosition::new(44, 12.0))
            .unwrap();

        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(42, 180.5))
        );
        assert_eq!(
            storage.load_last_position("feed:7").unwrap(),
            Some(ReadingPosition::new(43, 0.0))
        );
        assert_eq!(
            storage.load_last_position("starred").unwrap(),
            Some(ReadingPosition::new(44, 12.0))
        );
        assert_eq!(storage.load_last_position("feed:8").unwrap(), None);
        // Scope keys are trimmed on both save and load.
        assert_eq!(
            storage.load_last_position("  all  ").unwrap(),
            Some(ReadingPosition::new(42, 180.5))
        );

        // Updating a scope replaces only that scope.
        storage
            .save_last_position("all", &ReadingPosition::new(99, 5.0))
            .unwrap();
        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(99, 5.0))
        );
        assert_eq!(
            storage.load_last_position("feed:7").unwrap(),
            Some(ReadingPosition::new(43, 0.0))
        );

        storage.clear_last_position("feed:7").unwrap();
        assert_eq!(storage.load_last_position("feed:7").unwrap(), None);
        assert_eq!(
            storage.load_last_position("all").unwrap(),
            Some(ReadingPosition::new(99, 5.0))
        );
        storage.clear_last_position("feed:7").unwrap(); // idempotent

        assert!(root.path().join("positions").join("user-42.json").is_file());
        assert_no_temp_files(root.path());
    }

    #[test]
    fn reading_position_validation_and_path_safety() {
        let root = TestRoot::new("positions-validation");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();

        for bad_scope in ["", "   ", "all\ninjected"] {
            let err = storage
                .save_last_position(bad_scope, &ReadingPosition::new(1, 0.0))
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        for (entry_id, offset) in [
            (0, 0.0),
            (-3, 0.0),
            (1, -1.0),
            (1, f64::NAN),
            (1, f64::INFINITY),
        ] {
            let err = storage
                .save_last_position("all", &ReadingPosition::new(entry_id, offset))
                .unwrap_err();
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidInput,
                "entry_id={entry_id} offset={offset}"
            );
        }
        assert_eq!(storage.load_last_position("all").unwrap(), None);

        // Scope keys are stored inside the positions JSON, never used as file
        // names, so traversal-looking keys cannot escape the storage root.
        let outside = root.path().parent().unwrap().join("fokus-escape-scope.json");
        let _ = fs::remove_file(&outside);
        storage
            .save_last_position("../../fokus-escape-scope", &ReadingPosition::new(5, 1.0))
            .unwrap();
        assert!(!outside.exists());
        assert_eq!(
            storage
                .load_last_position("../../fokus-escape-scope")
                .unwrap(),
            Some(ReadingPosition::new(5, 1.0))
        );
        assert!(root.path().join("positions").join("user-42.json").is_file());
    }

    #[test]
    fn corrupt_positions_file_is_backed_up_and_reads_as_empty() {
        let root = TestRoot::new("positions-corrupt");
        let storage = root.storage();
        storage.save_connection(&sample_connection(42), "token").unwrap();
        let path = root.path().join("positions").join("user-42.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"not json").unwrap();

        assert_eq!(storage.load_last_position("all").unwrap(), None);
        assert!(!path.exists());
        assert_eq!(
            fs::read(root.path().join("positions").join("user-42.json.corrupt"))
                .unwrap()
                .as_slice(),
            b"not json"
        );

        // Invalid entries in an otherwise valid file are dropped on read.
        fs::write(
            &path,
            r#"{"schema_version":1,"positions":{"ok":{"entry_id":5,"offset_px":1.5},"zero":{"entry_id":0,"offset_px":1.0},"negative_offset":{"entry_id":5,"offset_px":-1.0}}}"#,
        )
        .unwrap();
        assert_eq!(
            storage.load_last_position("ok").unwrap(),
            Some(ReadingPosition::new(5, 1.5))
        );
        assert_eq!(storage.load_last_position("zero").unwrap(), None);
        assert_eq!(storage.load_last_position("negative_offset").unwrap(), None);
    }

    // ------------------------------------------------------------------
    // Atomic writes and root safety
    // ------------------------------------------------------------------

    #[test]
    fn atomic_write_replaces_file_and_cleans_up_on_failure() {
        let root = TestRoot::new("atomic");
        let storage = root.storage();

        storage.save_settings(&Settings::default()).unwrap();
        assert_no_temp_files(root.path());
        assert!(storage.settings_path().is_file());

        // A failing rename must remove the temporary file and leave the target.
        let blocked = root.path().join("blocked.json");
        fs::create_dir_all(&blocked).unwrap();
        assert!(write_atomic(&blocked, b"payload", false).is_err());
        assert_no_temp_files(root.path());
        assert!(blocked.is_dir());

        // Saving settings when settings.json is a directory fails cleanly.
        fs::remove_file(storage.settings_path()).unwrap();
        fs::create_dir_all(storage.settings_path()).unwrap();
        assert!(storage.save_settings(&Settings::default()).is_err());
        assert_no_temp_files(root.path());
        assert!(root.path().join("settings.json").is_dir());
    }

    #[test]
    fn empty_storage_root_is_rejected_without_touching_the_cwd() {
        let storage = Storage::new("");
        assert!(storage.save_settings(&Settings::default()).is_err());
        assert!(storage
            .save_connection(&sample_connection(1), "token")
            .is_err());
        assert!(storage.save_cached_entries(&[sample_entry(1)]).is_err());
        assert!(storage
            .save_last_position("all", &ReadingPosition::new(1, 0.0))
            .is_err());

        assert_eq!(storage.load_connection().unwrap(), None);
        assert_eq!(storage.load_token().unwrap(), None);
        assert_eq!(storage.load_settings(), Settings::default());
        assert!(storage.load_cached_entries().unwrap().is_empty());
        assert_eq!(storage.load_last_position("all").unwrap(), None);
        assert_eq!(storage.cache_stats(), CacheStats::default());
        assert_eq!(storage.cache_size_bytes(), 0);
        assert!(storage.clear_connection().is_ok());
        assert!(storage.clear_cache().is_ok());
        assert!(storage.enforce_cache_limit(1).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn token_file_is_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let root = TestRoot::new("token-perms");
        let storage = root.storage();
        storage
            .save_connection(&sample_connection(1), "token-value")
            .unwrap();
        let mode = fs::metadata(storage.token_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        // Replacing the token keeps the private mode.
        storage
            .save_connection(&sample_connection(1), "next-token")
            .unwrap();
        let mode = fs::metadata(storage.token_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
