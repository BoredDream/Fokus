//! Local device preferences and defaults from docs/12-Settings-Design.md (D01).
//!
//! Settings live only on this device; they are never written to Miniflux and
//! never carry credentials. The JSON shape is versioned by `schema_version`:
//!
//! - missing fields fall back to the D01 defaults (serde container default);
//! - unknown fields are ignored (forward compatibility);
//! - a field with an unknown enum spelling or the wrong JSON type falls back
//!   to that field's D01 default without discarding the rest of the file;
//! - values that are syntactically valid but out of range (font level, sync
//!   interval, cache limit, Do Not Disturb minutes, feed ids) are corrected by
//!   [`Settings::normalize`], which `storage` runs on every load and save.
//!
//! A completely unparsable file (broken JSON, wrong top-level type) is handled
//! by `storage::Storage::load_settings`, which backs it up and returns
//! [`Settings::default`].

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;

/// Current settings schema version written to `settings.json`.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

/// Number of font levels: 小 / 标准 / 大 / 特大.
pub const FONT_LEVEL_COUNT: usize = 4;

/// List title font sizes in CSS px for levels 0..=3 (D01: 15 / 17 / 19 / 21).
pub const LIST_FONT_PX: [u32; FONT_LEVEL_COUNT] = [15, 17, 19, 21];

/// Reading body font sizes in CSS px for levels 0..=3 (D01: 16 / 18 / 20 / 22).
pub const READ_FONT_PX: [u32; FONT_LEVEL_COUNT] = [16, 18, 20, 22];

/// Default list font level: 标准 (index 1 -> 17 px).
pub const DEFAULT_LIST_FONT_INDEX: u8 = 1;

/// Default reading font level: 标准 (index 1 -> 18 px).
pub const DEFAULT_READ_FONT_INDEX: u8 = 1;

/// Allowed automatic sync intervals in minutes (D01: 15 / 30 / 60 / 180).
pub const SYNC_INTERVAL_OPTIONS_MINUTES: [u32; 4] = [15, 30, 60, 180];

/// Default automatic sync interval: every 30 minutes.
pub const DEFAULT_SYNC_INTERVAL_MINUTES: u32 = 30;

/// Allowed cache limits in MB (D01: 200 MB / 500 MB / 1 GB / unlimited).
/// `0` means unlimited.
pub const CACHE_LIMIT_OPTIONS_MB: [u32; 4] = [200, 500, 1024, 0];

/// Default cache limit: 500 MB.
pub const DEFAULT_CACHE_LIMIT_MB: u32 = 500;

/// Minutes in one day; Do Not Disturb times are stored as minutes since 00:00.
pub const MINUTES_PER_DAY: u16 = 24 * 60;

/// Default Do Not Disturb start: 22:00.
pub const DEFAULT_DND_START_MINUTES: u16 = 22 * 60;

/// Default Do Not Disturb end: 08:00.
pub const DEFAULT_DND_END_MINUTES: u16 = 8 * 60;

/// Theme preference (D01: 跟随系统 / 浅色 / 深色; default 跟随系统).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// 跟随系统 (default).
    #[default]
    System,
    /// 浅色.
    Light,
    /// 深色.
    Dark,
}

impl Theme {
    /// All options in the order shown on the settings page.
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    /// Canonical JSON spelling (matches the serialized form).
    pub const fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "system" => Some(Theme::System),
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Theme {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        de_enum(deserializer, Theme::from_key)
    }
}

/// How an article is opened from a list (D01: 应用内阅读 / 系统浏览器).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenMode {
    /// 应用内阅读 (default).
    #[default]
    InApp,
    /// 系统浏览器.
    Browser,
}

impl OpenMode {
    /// All options in the order shown on the settings page.
    pub const ALL: [OpenMode; 2] = [OpenMode::InApp, OpenMode::Browser];

    /// Canonical JSON spelling (matches the serialized form).
    pub const fn as_str(self) -> &'static str {
        match self {
            OpenMode::InApp => "in_app",
            OpenMode::Browser => "browser",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "inapp" => Some(OpenMode::InApp),
            "browser" => Some(OpenMode::Browser),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for OpenMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        de_enum(deserializer, OpenMode::from_key)
    }
}

/// New-article notification style (D01: 汇总提醒 / 每篇提醒; default 汇总).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationMode {
    /// 汇总提醒 (default): one digest notification per sync that finds new entries.
    #[default]
    Digest,
    /// 每篇提醒: one notification per new entry.
    PerEntry,
}

impl NotificationMode {
    /// All options in the order shown on the settings page.
    pub const ALL: [NotificationMode; 2] = [NotificationMode::Digest, NotificationMode::PerEntry];

    /// Canonical JSON spelling (matches the serialized form).
    pub const fn as_str(self) -> &'static str {
        match self {
            NotificationMode::Digest => "digest",
            NotificationMode::PerEntry => "per_entry",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "digest" => Some(NotificationMode::Digest),
            "perentry" => Some(NotificationMode::PerEntry),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for NotificationMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        de_enum(deserializer, NotificationMode::from_key)
    }
}

/// Which feeds may trigger notifications (D01: 全部订阅源 / 指定订阅源).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationScope {
    /// 全部订阅源 (default).
    #[default]
    All,
    /// 指定订阅源; see [`Settings::selected_feed_ids`].
    Selected,
}

impl NotificationScope {
    /// All options in the order shown on the settings page.
    pub const ALL: [NotificationScope; 2] = [NotificationScope::All, NotificationScope::Selected];

    /// Canonical JSON spelling (matches the serialized form).
    pub const fn as_str(self) -> &'static str {
        match self {
            NotificationScope::All => "all",
            NotificationScope::Selected => "selected",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "all" => Some(NotificationScope::All),
            "selected" => Some(NotificationScope::Selected),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for NotificationScope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        de_enum(deserializer, NotificationScope::from_key)
    }
}

/// Lower-cases an enum spelling and drops `_` / `-` separators, so `"in_app"`,
/// `"InApp"` and `"in-app"` all resolve to the same variant. Serialization
/// always uses the canonical snake_case form.
fn enum_key(raw: &str) -> String {
    raw.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Tolerant enum deserializer: any non-string value or unknown spelling maps to
/// the enum's default variant instead of failing the whole settings file.
fn de_enum<'de, D, T>(deserializer: D, parse: fn(&str) -> Option<T>) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let parsed = value
        .as_str()
        .map(enum_key)
        .and_then(|key| parse(&key));
    Ok(parsed.unwrap_or_default())
}

/// Builds a scalar field deserializer that falls back to `$default` when the
/// JSON value has the wrong type. Out-of-range but well-typed numbers survive
/// so that [`Settings::normalize`] can fix them to the documented defaults.
macro_rules! tolerant_scalar {
    ($name:ident, $ty:ty, $default:expr) => {
        fn $name<'de, D>(deserializer: D) -> Result<$ty, D::Error>
        where
            D: Deserializer<'de>,
        {
            Ok(match serde_json::Value::deserialize(deserializer) {
                Ok(value) => serde_json::from_value::<$ty>(value).unwrap_or_else(|_| $default),
                Err(_) => $default,
            })
        }
    };
}

tolerant_scalar!(de_schema_version, u32, SETTINGS_SCHEMA_VERSION);
tolerant_scalar!(de_list_font_index, u8, DEFAULT_LIST_FONT_INDEX);
tolerant_scalar!(de_read_font_index, u8, DEFAULT_READ_FONT_INDEX);
tolerant_scalar!(de_bool_true, bool, true);
tolerant_scalar!(de_bool_false, bool, false);
tolerant_scalar!(de_sync_interval, u32, DEFAULT_SYNC_INTERVAL_MINUTES);
tolerant_scalar!(de_cache_limit, u32, DEFAULT_CACHE_LIMIT_MB);
tolerant_scalar!(de_dnd_start, u16, DEFAULT_DND_START_MINUTES);
tolerant_scalar!(de_dnd_end, u16, DEFAULT_DND_END_MINUTES);

/// Keeps only integer array elements; non-array values and non-integer
/// elements are dropped. Range/duplicate cleanup happens in `normalize`.
fn de_selected_feed_ids<'de, D>(deserializer: D) -> Result<Vec<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = match serde_json::Value::deserialize(deserializer) {
        Ok(value) => value,
        Err(_) => return Ok(Vec::new()),
    };
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        if let Some(id) = item.as_i64() {
            ids.push(id);
        } else if let Some(id) = item.as_u64().and_then(|id| i64::try_from(id).ok()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Device preferences. Field defaults and JSON names follow
/// docs/12-Settings-Design.md; see [`Settings::default`] for the D01 values.
///
/// JSON field names are the Rust field names in snake_case. `schema_version`
/// is written as `1`; `0` (a file predating versioning) and future/unknown
/// versions are mapped to the current version by [`Settings::migrate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Settings schema version; see [`SETTINGS_SCHEMA_VERSION`].
    #[serde(deserialize_with = "de_schema_version")]
    pub schema_version: u32,

    // --- 外观 (appearance, device level) ---
    /// 主题: 跟随系统 / 浅色 / 深色; default 跟随系统.
    pub theme: Theme,
    /// 列表字号 level 0..=3 (小/标准/大/特大); default 1 (标准 -> 17 px).
    #[serde(deserialize_with = "de_list_font_index")]
    pub list_font_index: u8,
    /// 阅读字号 level 0..=3 (小/标准/大/特大); default 1 (标准 -> 18 px).
    #[serde(deserialize_with = "de_read_font_index")]
    pub read_font_index: u8,

    // --- 阅读偏好 (reading preferences) ---
    /// 打开文章: 应用内阅读 / 系统浏览器; default 应用内阅读.
    pub open_mode: OpenMode,
    /// 记住阅读位置; default on.
    #[serde(deserialize_with = "de_bool_true")]
    pub remember_position: bool,

    // --- 新文章通知 (notifications; off by default) ---
    /// 新文章通知开关; default off, so first connection is not interrupted.
    #[serde(deserialize_with = "de_bool_false")]
    pub notification_enabled: bool,
    /// 提醒方式: 汇总提醒 / 每篇提醒; default 汇总.
    pub notification_mode: NotificationMode,
    /// 通知范围: 全部订阅源 / 指定订阅源; default 全部.
    pub notification_scope: NotificationScope,
    /// Feed ids that may notify when `notification_scope == Selected`.
    /// Favorites do not affect this list. Normalized to positive unique ids.
    #[serde(deserialize_with = "de_selected_feed_ids")]
    pub selected_feed_ids: Vec<i64>,
    /// 免打扰时段开关; default off.
    #[serde(deserialize_with = "de_bool_false")]
    pub dnd_enabled: bool,
    /// 免打扰开始时间, minutes since 00:00; default 22:00 (1320).
    #[serde(deserialize_with = "de_dnd_start")]
    pub dnd_start_minutes: u16,
    /// 免打扰结束时间, minutes since 00:00; default 08:00 (480).
    #[serde(deserialize_with = "de_dnd_end")]
    pub dnd_end_minutes: u16,

    // --- 同步 (sync) ---
    /// 自动同步; default on.
    #[serde(deserialize_with = "de_bool_true")]
    pub sync_enabled: bool,
    /// 同步频率 in minutes; allowed: 15 / 30 / 60 / 180; default 30.
    #[serde(deserialize_with = "de_sync_interval")]
    pub sync_interval_minutes: u32,
    /// 仅 Wi-Fi 下自动同步; default off. Manual sync is always available.
    #[serde(deserialize_with = "de_bool_false")]
    pub wifi_only_sync: bool,

    // --- 离线与缓存 (offline & cache) ---
    /// 离线阅读; default on.
    #[serde(deserialize_with = "de_bool_true")]
    pub offline_enabled: bool,
    /// 缓存上限 in MB; allowed: 200 / 500 / 1024 / 0 (unlimited); default 500.
    #[serde(deserialize_with = "de_cache_limit")]
    pub cache_limit_mb: u32,
}

impl Default for Settings {
    /// D01 defaults from docs/12-Settings-Design.md.
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            theme: Theme::System,
            list_font_index: DEFAULT_LIST_FONT_INDEX,
            read_font_index: DEFAULT_READ_FONT_INDEX,
            open_mode: OpenMode::InApp,
            remember_position: true,
            notification_enabled: false,
            notification_mode: NotificationMode::Digest,
            notification_scope: NotificationScope::All,
            selected_feed_ids: Vec::new(),
            dnd_enabled: false,
            dnd_start_minutes: DEFAULT_DND_START_MINUTES,
            dnd_end_minutes: DEFAULT_DND_END_MINUTES,
            sync_enabled: true,
            sync_interval_minutes: DEFAULT_SYNC_INTERVAL_MINUTES,
            wifi_only_sync: false,
            offline_enabled: true,
            cache_limit_mb: DEFAULT_CACHE_LIMIT_MB,
        }
    }
}

impl Settings {
    /// 列表字号 in CSS px: 15 / 17 / 19 / 21. Out-of-range indices read as the
    /// default level (17 px) even if `normalize` has not run yet.
    pub fn list_font_px(&self) -> u32 {
        font_px(&LIST_FONT_PX, self.list_font_index, DEFAULT_LIST_FONT_INDEX)
    }

    /// 阅读字号 in CSS px: 16 / 18 / 20 / 22. Out-of-range indices read as the
    /// default level (18 px) even if `normalize` has not run yet.
    pub fn read_font_px(&self) -> u32 {
        font_px(&READ_FONT_PX, self.read_font_index, DEFAULT_READ_FONT_INDEX)
    }

    /// 「恢复默认」 for the appearance group only: theme back to 跟随系统 and
    /// both font levels back to 标准. Every other preference is untouched.
    pub fn reset_appearance(&mut self) {
        self.theme = Theme::System;
        self.list_font_index = DEFAULT_LIST_FONT_INDEX;
        self.read_font_index = DEFAULT_READ_FONT_INDEX;
    }

    /// Maps old/future schema versions onto the current field set. Only version
    /// 1 exists; `0` (pre-versioning files) and unknown future versions keep
    /// the fields that parsed (missing ones already hold D01 defaults, unknown
    /// ones were ignored by serde) and are stamped as the current version.
    pub fn migrate(&mut self) {
        if self.schema_version != SETTINGS_SCHEMA_VERSION {
            self.schema_version = SETTINGS_SCHEMA_VERSION;
        }
    }

    /// Corrects values that are well-typed but not allowed by D01. Idempotent.
    ///
    /// - `schema_version`: mapped via [`Settings::migrate`];
    /// - font levels outside 0..=3 -> 标准;
    /// - sync interval not in 15 / 30 / 60 / 180 -> 30;
    /// - cache limit not in 200 / 500 / 1024 / 0 -> 500;
    /// - DND minutes >= 24:00 -> the DND default (22:00 / 08:00). `start == end`
    ///   is a valid pair and is kept; see [`dnd_window_contains`];
    /// - `selected_feed_ids`: non-positive ids and duplicates removed, order of
    ///   the remaining ids preserved. The selection is kept even while
    ///   `notification_scope` is `All`, so toggling the scope back does not
    ///   lose it.
    ///
    /// `normalize` is called by `Storage::load_settings` and `save_settings`;
    /// callers that keep a `Settings` in memory should call it after direct
    /// field edits or use the persisted value as the source of truth.
    pub fn normalize(&mut self) {
        self.migrate();

        if usize::from(self.list_font_index) >= FONT_LEVEL_COUNT {
            self.list_font_index = DEFAULT_LIST_FONT_INDEX;
        }
        if usize::from(self.read_font_index) >= FONT_LEVEL_COUNT {
            self.read_font_index = DEFAULT_READ_FONT_INDEX;
        }
        if !is_valid_sync_interval(self.sync_interval_minutes) {
            self.sync_interval_minutes = DEFAULT_SYNC_INTERVAL_MINUTES;
        }
        if !is_valid_cache_limit_mb(self.cache_limit_mb) {
            self.cache_limit_mb = DEFAULT_CACHE_LIMIT_MB;
        }
        if self.dnd_start_minutes >= MINUTES_PER_DAY {
            self.dnd_start_minutes = DEFAULT_DND_START_MINUTES;
        }
        if self.dnd_end_minutes >= MINUTES_PER_DAY {
            self.dnd_end_minutes = DEFAULT_DND_END_MINUTES;
        }

        let mut seen = HashSet::new();
        self.selected_feed_ids
            .retain(|id| *id > 0 && seen.insert(*id));
    }

    /// Whether Do Not Disturb currently suppresses notifications at
    /// `now_minutes` (minutes since local midnight). Requires `dnd_enabled`
    /// and a time inside the window; the notification master switch is the
    /// caller's concern. See [`dnd_window_contains`] for boundary rules.
    pub fn dnd_active(&self, now_minutes: u16) -> bool {
        self.dnd_enabled
            && dnd_window_contains(
                self.dnd_start_minutes,
                self.dnd_end_minutes,
                now_minutes,
            )
    }
}

/// Whether `now_minutes` falls inside the Do Not Disturb window
/// `start_minutes..end_minutes` (minutes since midnight).
///
/// - The start is inclusive and the end is exclusive: 22:00–08:00 is active at
///   22:00 and 07:59, inactive at 08:00.
/// - A window whose start is later than its end wraps across midnight
///   (22:00–08:00 covers `[22:00, 24:00)` and `[00:00, 08:00)`).
/// - `start == end` is treated as an **empty window** (no quiet time), not a
///   full-day mute: a same-time pair is much more likely to be a degenerate
///   picker result than an intentional "silence everything" request.
/// - All arguments are reduced modulo 24 hours, so the helper is total; values
///   stored in [`Settings`] are validated to `0..1440` by `normalize`.
pub fn dnd_window_contains(start_minutes: u16, end_minutes: u16, now_minutes: u16) -> bool {
    let start = start_minutes % MINUTES_PER_DAY;
    let end = end_minutes % MINUTES_PER_DAY;
    let now = now_minutes % MINUTES_PER_DAY;
    if start == end {
        return false;
    }
    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

/// Whether `minutes` is one of the D01 sync frequencies: 15 / 30 / 60 / 180.
pub fn is_valid_sync_interval(minutes: u32) -> bool {
    SYNC_INTERVAL_OPTIONS_MINUTES.contains(&minutes)
}

/// Whether `mb` is one of the D01 cache limits: 200 / 500 / 1024 / 0
/// (`0` = unlimited).
pub fn is_valid_cache_limit_mb(mb: u32) -> bool {
    CACHE_LIMIT_OPTIONS_MB.contains(&mb)
}

fn font_px(table: &[u32; FONT_LEVEL_COUNT], index: u8, fallback_index: u8) -> u32 {
    table
        .get(usize::from(index))
        .copied()
        .unwrap_or_else(|| table[usize::from(fallback_index)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_match_d01() {
        let s = Settings::default();
        assert_eq!(s.schema_version, SETTINGS_SCHEMA_VERSION);
        // 外观
        assert_eq!(s.theme, Theme::System);
        assert_eq!(s.list_font_index, 1);
        assert_eq!(s.read_font_index, 1);
        // 阅读偏好
        assert_eq!(s.open_mode, OpenMode::InApp);
        assert!(s.remember_position);
        // 通知
        assert!(!s.notification_enabled);
        assert_eq!(s.notification_mode, NotificationMode::Digest);
        assert_eq!(s.notification_scope, NotificationScope::All);
        assert!(s.selected_feed_ids.is_empty());
        assert!(!s.dnd_enabled);
        assert_eq!(s.dnd_start_minutes, 22 * 60);
        assert_eq!(s.dnd_end_minutes, 8 * 60);
        // 同步
        assert!(s.sync_enabled);
        assert_eq!(s.sync_interval_minutes, 30);
        assert!(!s.wifi_only_sync);
        // 离线与缓存
        assert!(s.offline_enabled);
        assert_eq!(s.cache_limit_mb, 500);
        // 默认字号换算
        assert_eq!(s.list_font_px(), 17);
        assert_eq!(s.read_font_px(), 18);
    }

    #[test]
    fn default_json_matches_d01() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(
            value,
            json!({
                "schema_version": 1,
                "theme": "system",
                "list_font_index": 1,
                "read_font_index": 1,
                "open_mode": "in_app",
                "remember_position": true,
                "notification_enabled": false,
                "notification_mode": "digest",
                "notification_scope": "all",
                "selected_feed_ids": [],
                "dnd_enabled": false,
                "dnd_start_minutes": 1320,
                "dnd_end_minutes": 480,
                "sync_enabled": true,
                "sync_interval_minutes": 30,
                "wifi_only_sync": false,
                "offline_enabled": true,
                "cache_limit_mb": 500,
            })
        );
    }

    #[test]
    fn serde_round_trip_preserves_all_fields() {
        let original = Settings {
            theme: Theme::Dark,
            list_font_index: 3,
            read_font_index: 0,
            open_mode: OpenMode::Browser,
            remember_position: false,
            notification_enabled: true,
            notification_mode: NotificationMode::PerEntry,
            notification_scope: NotificationScope::Selected,
            selected_feed_ids: vec![7, 9],
            dnd_enabled: true,
            dnd_start_minutes: 23 * 60,
            dnd_end_minutes: 6 * 60 + 30,
            sync_enabled: false,
            sync_interval_minutes: 180,
            wifi_only_sync: true,
            offline_enabled: false,
            cache_limit_mb: 1024,
            ..Settings::default()
        };
        let text = serde_json::to_string(&original).unwrap();
        let restored: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored, original);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let restored: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(restored, Settings::default());

        let restored: Settings = serde_json::from_str(
            r#"{"theme":"dark","sync_interval_minutes":60,"selected_feed_ids":[4,8]}"#,
        )
        .unwrap();
        assert_eq!(restored.theme, Theme::Dark);
        assert_eq!(restored.sync_interval_minutes, 60);
        assert_eq!(restored.selected_feed_ids, vec![4, 8]);
        // Every omitted field keeps its D01 default, not the type's zero value.
        assert_eq!(restored.schema_version, 1);
        assert_eq!(restored.list_font_index, 1);
        assert_eq!(restored.read_font_index, 1);
        assert_eq!(restored.open_mode, OpenMode::InApp);
        assert!(restored.remember_position);
        assert!(!restored.notification_enabled);
        assert_eq!(restored.notification_mode, NotificationMode::Digest);
        assert_eq!(restored.notification_scope, NotificationScope::All);
        assert!(!restored.dnd_enabled);
        assert_eq!(restored.dnd_start_minutes, 22 * 60);
        assert_eq!(restored.dnd_end_minutes, 8 * 60);
        assert!(restored.sync_enabled);
        assert!(!restored.wifi_only_sync);
        assert!(restored.offline_enabled);
        assert_eq!(restored.cache_limit_mb, 500);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let restored: Settings = serde_json::from_str(
            r#"{"future_option":true,"nested":{"a":1},"theme":"light","another":[1,2,3]}"#,
        )
        .unwrap();
        assert_eq!(restored.theme, Theme::Light);
        assert_eq!(restored.list_font_index, 1);
    }

    #[test]
    fn wrong_types_fall_back_to_field_defaults() {
        let raw = json!({
            "schema_version": "one",
            "theme": "neon",
            "list_font_index": 300,
            "read_font_index": "large",
            "open_mode": 7,
            "remember_position": "yes",
            "notification_enabled": null,
            "notification_mode": "hourly",
            "notification_scope": ["selected"],
            "selected_feed_ids": [3, "bad", 3, -1, 0, 5, 5.0],
            "dnd_enabled": 1,
            "dnd_start_minutes": 70000,
            "dnd_end_minutes": -5,
            "sync_enabled": "off",
            "sync_interval_minutes": "30m",
            "wifi_only_sync": "no",
            "offline_enabled": null,
            "cache_limit_mb": -1,
        });
        let mut s: Settings = serde_json::from_value(raw).unwrap();
        // Every invalid field independently falls back to its D01 default.
        assert_eq!(s.schema_version, 1);
        assert_eq!(s.theme, Theme::System);
        assert_eq!(s.list_font_index, 1);
        assert_eq!(s.read_font_index, 1);
        assert_eq!(s.open_mode, OpenMode::InApp);
        assert!(s.remember_position);
        assert!(!s.notification_enabled);
        assert_eq!(s.notification_mode, NotificationMode::Digest);
        assert_eq!(s.notification_scope, NotificationScope::All);
        assert_eq!(s.selected_feed_ids, vec![3, 3, -1, 0, 5]);
        assert!(!s.dnd_enabled);
        assert_eq!(s.dnd_start_minutes, 22 * 60);
        assert_eq!(s.dnd_end_minutes, 8 * 60);
        assert!(s.sync_enabled);
        assert_eq!(s.sync_interval_minutes, 30);
        assert!(!s.wifi_only_sync);
        assert!(s.offline_enabled);
        assert_eq!(s.cache_limit_mb, 500);
        // normalize finishes the cleanup that serde cannot do (ranges, ids).
        s.normalize();
        assert_eq!(s.selected_feed_ids, vec![3, 5]);
        assert_eq!(
            s,
            Settings {
                selected_feed_ids: vec![3, 5],
                ..Settings::default()
            }
        );
    }

    #[test]
    fn well_typed_out_of_range_values_are_normalized() {
        let mut s: Settings = serde_json::from_str(
            r#"{
                "list_font_index": 9,
                "read_font_index": 2,
                "sync_interval_minutes": 45,
                "cache_limit_mb": 300,
                "dnd_start_minutes": 1440,
                "dnd_end_minutes": 1439,
                "selected_feed_ids": [8, -2, 8, 0, 4]
            }"#,
        )
        .unwrap();
        // Parsing keeps the raw numbers; load/declared normalize fixes them.
        assert_eq!(s.list_font_index, 9);
        assert_eq!(s.read_font_index, 2);
        assert_eq!(s.selected_feed_ids, vec![8, -2, 8, 0, 4]);

        s.normalize();
        assert_eq!(s.list_font_index, 1);
        assert_eq!(s.read_font_index, 2);
        assert_eq!(s.sync_interval_minutes, 30);
        assert_eq!(s.cache_limit_mb, 500);
        assert_eq!(s.dnd_start_minutes, 22 * 60);
        assert_eq!(s.dnd_end_minutes, 23 * 60 + 59); // 1439 is a valid minute
        assert_eq!(s.selected_feed_ids, vec![8, 4]);
    }

    #[test]
    fn normalize_fixes_invalid_values_and_keeps_valid_ones() {
        let mut s = Settings {
            schema_version: 0,
            theme: Theme::Dark,
            list_font_index: 9,
            read_font_index: 4,
            open_mode: OpenMode::Browser,
            remember_position: false,
            notification_enabled: true,
            notification_mode: NotificationMode::PerEntry,
            notification_scope: NotificationScope::Selected,
            selected_feed_ids: vec![5, -1, 0, 5, 7],
            dnd_enabled: true,
            dnd_start_minutes: 1440,
            dnd_end_minutes: 2000,
            sync_enabled: false,
            sync_interval_minutes: 45,
            wifi_only_sync: true,
            offline_enabled: false,
            cache_limit_mb: 300,
        };
        s.normalize();
        assert_eq!(s.schema_version, 1);
        assert_eq!(s.list_font_index, 1);
        assert_eq!(s.read_font_index, 1);
        assert_eq!(s.sync_interval_minutes, 30);
        assert_eq!(s.cache_limit_mb, 500);
        assert_eq!(s.dnd_start_minutes, 22 * 60);
        assert_eq!(s.dnd_end_minutes, 8 * 60);
        assert_eq!(s.selected_feed_ids, vec![5, 7]);
        // Valid, non-default preferences are left alone.
        assert_eq!(s.theme, Theme::Dark);
        assert_eq!(s.open_mode, OpenMode::Browser);
        assert!(!s.remember_position);
        assert!(s.notification_enabled);
        assert_eq!(s.notification_mode, NotificationMode::PerEntry);
        assert_eq!(s.notification_scope, NotificationScope::Selected);
        assert!(s.dnd_enabled);
        assert!(!s.sync_enabled);
        assert!(s.wifi_only_sync);
        assert!(!s.offline_enabled);

        // normalize is idempotent.
        let once = s.clone();
        s.normalize();
        assert_eq!(s, once);
    }

    #[test]
    fn normalize_keeps_valid_non_default_options() {
        let mut s = Settings {
            list_font_index: 3,
            read_font_index: 2,
            sync_interval_minutes: 60,
            cache_limit_mb: 1024,
            dnd_start_minutes: 9 * 60,
            dnd_end_minutes: 17 * 60,
            selected_feed_ids: vec![3, 1],
            ..Settings::default()
        };
        let before = s.clone();
        s.normalize();
        assert_eq!(s, before);

        // 0 means "unlimited" and is a valid cache limit.
        s.cache_limit_mb = 0;
        s.normalize();
        assert_eq!(s.cache_limit_mb, 0);

        s.cache_limit_mb = 180;
        s.normalize();
        assert_eq!(s.cache_limit_mb, 500);

        for valid in SYNC_INTERVAL_OPTIONS_MINUTES {
            s.sync_interval_minutes = valid;
            s.normalize();
            assert_eq!(s.sync_interval_minutes, valid);
        }
        s.sync_interval_minutes = 120;
        s.normalize();
        assert_eq!(s.sync_interval_minutes, 30);

        // Both ends of the day are valid DND minutes, including 00:00 and 23:59.
        s.dnd_start_minutes = 0;
        s.dnd_end_minutes = 1439;
        s.normalize();
        assert_eq!(s.dnd_start_minutes, 0);
        assert_eq!(s.dnd_end_minutes, 1439);
    }

    #[test]
    fn reset_appearance_only_resets_theme_and_fonts() {
        let mut s = Settings {
            theme: Theme::Dark,
            list_font_index: 3,
            read_font_index: 0,
            open_mode: OpenMode::Browser,
            remember_position: false,
            notification_enabled: true,
            notification_mode: NotificationMode::PerEntry,
            notification_scope: NotificationScope::Selected,
            selected_feed_ids: vec![7],
            dnd_enabled: true,
            dnd_start_minutes: 21 * 60,
            dnd_end_minutes: 7 * 60,
            sync_enabled: false,
            sync_interval_minutes: 180,
            wifi_only_sync: true,
            offline_enabled: false,
            cache_limit_mb: 1024,
            ..Settings::default()
        };
        let before = s.clone();
        s.reset_appearance();

        assert_eq!(s.theme, Theme::System);
        assert_eq!(s.list_font_index, 1);
        assert_eq!(s.read_font_index, 1);
        assert_eq!(s.list_font_px(), 17);
        assert_eq!(s.read_font_px(), 18);

        // Nothing outside the appearance group changes.
        let mut expected = before.clone();
        expected.theme = Theme::System;
        expected.list_font_index = 1;
        expected.read_font_index = 1;
        assert_eq!(s, expected);
    }

    #[test]
    fn font_size_tables_and_methods() {
        assert_eq!(LIST_FONT_PX, [15, 17, 19, 21]);
        assert_eq!(READ_FONT_PX, [16, 18, 20, 22]);
        assert_eq!(FONT_LEVEL_COUNT, 4);

        let mut s = Settings::default();
        for i in 0..4u8 {
            s.list_font_index = i;
            s.read_font_index = i;
            assert_eq!(s.list_font_px(), LIST_FONT_PX[usize::from(i)]);
            assert_eq!(s.read_font_px(), READ_FONT_PX[usize::from(i)]);
        }

        // Without normalize, an out-of-range index reads as the default level.
        s.list_font_index = 9;
        s.read_font_index = 255;
        assert_eq!(s.list_font_px(), 17);
        assert_eq!(s.read_font_px(), 18);
    }

    #[test]
    fn migrate_maps_old_and_future_versions_to_current() {
        let mut old = Settings {
            schema_version: 0,
            theme: Theme::Dark,
            list_font_index: 2,
            ..Settings::default()
        };
        old.migrate();
        assert_eq!(old.schema_version, SETTINGS_SCHEMA_VERSION);
        assert_eq!(old.theme, Theme::Dark);
        assert_eq!(old.list_font_index, 2);

        let mut future = Settings {
            schema_version: 99,
            sync_interval_minutes: 60,
            ..Settings::default()
        };
        future.migrate();
        assert_eq!(future.schema_version, SETTINGS_SCHEMA_VERSION);
        assert_eq!(future.sync_interval_minutes, 60);

        let mut current = Settings::default();
        current.migrate();
        assert_eq!(current, Settings::default());
    }

    #[test]
    fn option_lists_match_d01() {
        assert_eq!(SYNC_INTERVAL_OPTIONS_MINUTES, [15, 30, 60, 180]);
        for minutes in [15, 30, 60, 180] {
            assert!(is_valid_sync_interval(minutes));
        }
        for minutes in [0, 1, 29, 45, 120, 240] {
            assert!(!is_valid_sync_interval(minutes));
        }

        assert_eq!(CACHE_LIMIT_OPTIONS_MB, [200, 500, 1024, 0]);
        for mb in [200, 500, 1024, 0] {
            assert!(is_valid_cache_limit_mb(mb));
        }
        for mb in [1, 100, 499, 1023, 2048] {
            assert!(!is_valid_cache_limit_mb(mb));
        }

        assert_eq!(Theme::ALL, [Theme::System, Theme::Light, Theme::Dark]);
        assert_eq!(OpenMode::ALL, [OpenMode::InApp, OpenMode::Browser]);
        assert_eq!(
            NotificationMode::ALL,
            [NotificationMode::Digest, NotificationMode::PerEntry]
        );
        assert_eq!(
            NotificationScope::ALL,
            [NotificationScope::All, NotificationScope::Selected]
        );

        assert_eq!(Theme::default(), Theme::System);
        assert_eq!(OpenMode::default(), OpenMode::InApp);
        assert_eq!(NotificationMode::default(), NotificationMode::Digest);
        assert_eq!(NotificationScope::default(), NotificationScope::All);
    }

    #[test]
    fn enum_json_uses_canonical_snake_case_and_accepts_aliases() {
        assert_eq!(serde_json::to_string(&Theme::System).unwrap(), "\"system\"");
        assert_eq!(serde_json::to_string(&Theme::Light).unwrap(), "\"light\"");
        assert_eq!(serde_json::to_string(&Theme::Dark).unwrap(), "\"dark\"");
        assert_eq!(
            serde_json::to_string(&OpenMode::InApp).unwrap(),
            "\"in_app\""
        );
        assert_eq!(
            serde_json::to_string(&OpenMode::Browser).unwrap(),
            "\"browser\""
        );
        assert_eq!(
            serde_json::to_string(&NotificationMode::Digest).unwrap(),
            "\"digest\""
        );
        assert_eq!(
            serde_json::to_string(&NotificationMode::PerEntry).unwrap(),
            "\"per_entry\""
        );
        assert_eq!(
            serde_json::to_string(&NotificationScope::All).unwrap(),
            "\"all\""
        );
        assert_eq!(
            serde_json::to_string(&NotificationScope::Selected).unwrap(),
            "\"selected\""
        );

        assert_eq!(Theme::Dark.as_str(), "dark");
        assert_eq!(OpenMode::InApp.as_str(), "in_app");
        assert_eq!(NotificationMode::PerEntry.as_str(), "per_entry");
        assert_eq!(NotificationScope::Selected.as_str(), "selected");

        // Hand-edited files may use the PascalCase names from the design doc or
        // kebab-case; both are accepted.
        let theme: Theme = serde_json::from_str("\"Dark\"").unwrap();
        assert_eq!(theme, Theme::Dark);
        let mode: OpenMode = serde_json::from_str("\"InApp\"").unwrap();
        assert_eq!(mode, OpenMode::InApp);
        let mode: OpenMode = serde_json::from_str("\"in-app\"").unwrap();
        assert_eq!(mode, OpenMode::InApp);
        let mode: NotificationMode = serde_json::from_str("\"PerEntry\"").unwrap();
        assert_eq!(mode, NotificationMode::PerEntry);
        let scope: NotificationScope = serde_json::from_str("\"Selected\"").unwrap();
        assert_eq!(scope, NotificationScope::Selected);
        let scope: NotificationScope = serde_json::from_str("\"all\"").unwrap();
        assert_eq!(scope, NotificationScope::All);

        // Unknown or non-string values fall back to the default variant.
        let theme: Theme = serde_json::from_str("\"neon\"").unwrap();
        assert_eq!(theme, Theme::System);
        let theme: Theme = serde_json::from_str("42").unwrap();
        assert_eq!(theme, Theme::System);
        let theme: Theme = serde_json::from_str("null").unwrap();
        assert_eq!(theme, Theme::System);
    }

    #[test]
    fn dnd_window_crosses_midnight() {
        let (start, end) = (22 * 60, 8 * 60);
        assert!(!dnd_window_contains(start, end, 21 * 60 + 59));
        assert!(dnd_window_contains(start, end, 22 * 60));
        assert!(dnd_window_contains(start, end, 23 * 60 + 59));
        assert!(dnd_window_contains(start, end, 0));
        assert!(dnd_window_contains(start, end, 7 * 60 + 59));
        assert!(!dnd_window_contains(start, end, 8 * 60));
        assert!(!dnd_window_contains(start, end, 12 * 60));
    }

    #[test]
    fn dnd_window_same_day_equal_bounds_and_wrapping() {
        // Same-day window: start inclusive, end exclusive.
        assert!(!dnd_window_contains(9 * 60, 17 * 60, 8 * 60 + 59));
        assert!(dnd_window_contains(9 * 60, 17 * 60, 9 * 60));
        assert!(dnd_window_contains(9 * 60, 17 * 60, 16 * 60 + 59));
        assert!(!dnd_window_contains(9 * 60, 17 * 60, 17 * 60));

        // Equal start/end is an empty window, not a full-day mute.
        assert!(!dnd_window_contains(10 * 60, 10 * 60, 10 * 60));
        assert!(!dnd_window_contains(0, 0, 0));
        assert!(!dnd_window_contains(0, 0, 12 * 60));

        // The helper is total: out-of-range minutes wrap to the day.
        assert!(dnd_window_contains(22 * 60, 8 * 60, MINUTES_PER_DAY));
        assert!(dnd_window_contains(
            22 * 60,
            8 * 60,
            MINUTES_PER_DAY + 7 * 60 + 59
        ));
        assert!(!dnd_window_contains(
            22 * 60,
            8 * 60,
            MINUTES_PER_DAY + 8 * 60
        ));
        assert!(dnd_window_contains(
            22 * 60 + MINUTES_PER_DAY,
            8 * 60 + MINUTES_PER_DAY,
            23 * 60
        ));
    }

    #[test]
    fn dnd_active_respects_switch_and_window() {
        // Off by default even inside the default 22:00-08:00 window.
        let mut s = Settings::default();
        assert!(!s.dnd_active(23 * 60));

        s.dnd_enabled = true;
        assert!(s.dnd_active(23 * 60));
        assert!(s.dnd_active(7 * 60 + 59));
        assert!(!s.dnd_active(8 * 60));
        assert!(!s.dnd_active(12 * 60));

        s.dnd_start_minutes = 9 * 60;
        s.dnd_end_minutes = 17 * 60;
        assert!(s.dnd_active(9 * 60));
        assert!(!s.dnd_active(23 * 60));

        s.dnd_enabled = false;
        assert!(!s.dnd_active(9 * 60));

        // The notification master switch is independent: dnd_active only
        // answers the quiet-hours question for a caller that is about to notify.
        s.dnd_enabled = true;
        s.notification_enabled = false;
        assert!(s.dnd_active(9 * 60));
    }
}
