//! Android UI controller: local state, Slint bindings, Miniflux synchronisation
//! and detail/settings actions. This module is compiled only for Android; the
//! pure modules stay host-testable.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Timelike};
use slint::{ComponentHandle, Image, ModelRc, VecModel, Weak};

use crate::content::{self, Block, ContentKind, ParsedContent};
use crate::images::ImageStore;
use crate::miniflux::MinifluxClient;
use crate::model::{Category, Entry, Feed, Scope, User};
use crate::platform;
use crate::settings::{NotificationMode, NotificationScope, OpenMode, Settings, Theme};
use crate::storage::{Connection, ReadingPosition, Storage};
use crate::{
    AppWindow, Article, CategoryRow, DetailBlock, FeedRow, NotifyFeedRow, Palette, RssHubPresetRow,
    SettingsView, SidebarRow, TypeScale,
};

const APP_VERSION: &str = "0.1.0";
const LIST_LIMIT: u32 = 30;
const IMAGE_HEIGHT: f32 = 220.0;
const RSSHUB_BASE: &str = "http://rsshub:1200";
const RSSHUB_PRESETS: [(&str, &str, &str); 3] = [
    ("少数派", "/sspai/index", "少数派首页"),
    ("IT之家", "/ithome/it", "科技资讯"),
    ("36 氪快讯", "/36kr/newsflashes", "商业科技快讯"),
];
const DEFAULT_FEEDBACK_EMAIL: &str = "feedback@example.com";

/// The public repository always uses the placeholder address. A local build
/// may inject the maintainer's real inbox through `FOKUS_FEEDBACK_EMAIL`
/// without ever committing it; the value is compiled into that APK only.
fn feedback_email() -> String {
    match option_env!("FOKUS_FEEDBACK_EMAIL") {
        Some(email) if email.contains('@') && !email.contains(char::is_whitespace) => {
            email.to_string()
        }
        _ => DEFAULT_FEEDBACK_EMAIL.to_string(),
    }
}

fn rsshub_feed_url(route: &str) -> String {
    format!("{RSSHUB_BASE}{route}")
}

#[derive(Clone)]
struct ThumbState {
    path: PathBuf,
}

#[derive(Clone)]
struct UiBlock {
    key: i32,
    kind: i32,
    text: String,
    caption: String,
    marker: String,
    image_url: Option<String>,
}

struct DetailState {
    entry: Entry,
    parsed: ParsedContent,
    blocks: Vec<UiBlock>,
    loading: bool,
    error: Option<String>,
    image_paths: HashMap<i32, PathBuf>,
    image_failed: HashSet<i32>,
    video_cover: Option<PathBuf>,
    source_icon_fallback: PathBuf,
}

struct State {
    storage: Storage,
    images: ImageStore,
    settings: Settings,
    connection: Option<Connection>,
    token: Option<String>,
    client: Option<MinifluxClient>,
    user: Option<User>,
    feeds: Vec<Feed>,
    categories: Vec<Category>,
    feed_unread: HashMap<i64, i64>,
    entries: Vec<Entry>,
    feed_icons: HashMap<i64, PathBuf>,
    thumbs: HashMap<i64, ThumbState>,
    thumb_placeholder: PathBuf,
    screen: i32,
    scope: Scope,
    list_loading: bool,
    list_error: Option<String>,
    list_generation: u64,
    return_screen: i32,
    connection_state: i32,
    connect_busy: bool,
    connect_error: String,
    last_sync_label: String,
    last_sync_at: Option<DateTime<Local>>,
    selected_category_id: i64,
    search_results: Vec<Entry>,
    search_query: String,
    search_searched: bool,
    search_return_screen: i32,
    detail: Option<DetailState>,
    settings_page: i32,
    settings_busy: bool,
    settings_message: Option<(String, bool)>,
}

impl State {
    fn new(data_dir: PathBuf) -> Self {
        let storage = Storage::new(data_dir.join("fokus"));
        let settings = storage.load_settings();
        let connection = storage.load_connection().ok().flatten();
        let token = storage.load_token().ok().flatten();
        let images = ImageStore::new(storage.images_dir());
        let thumb_placeholder = images.placeholder_thumb().unwrap_or_default();
        let connected = connection.is_some() && token.is_some();
        let client = match (&connection, &token) {
            (Some(conn), Some(token)) if !token.is_empty() => {
                Some(MinifluxClient::new(conn.base_url.clone(), token.clone()))
            }
            _ => None,
        };
        let last_sync_label = connection
            .as_ref()
            .and_then(|c| c.last_sync_at.as_deref())
            .map(format_sync_time)
            .unwrap_or_else(|| "尚未同步".to_string());
        let last_sync_at = connection
            .as_ref()
            .and_then(|c| c.last_sync_at.as_deref())
            .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
            .map(|value| value.with_timezone(&Local));
        Self {
            storage,
            images,
            settings,
            connection,
            token,
            client,
            user: None,
            feeds: Vec::new(),
            categories: Vec::new(),
            feed_unread: HashMap::new(),
            entries: Vec::new(),
            feed_icons: HashMap::new(),
            thumbs: HashMap::new(),
            thumb_placeholder,
            screen: if connected { 1 } else { 0 },
            scope: Scope::All,
            list_loading: false,
            list_error: None,
            list_generation: 0,
            return_screen: 1,
            connection_state: if connected { 0 } else { 0 },
            connect_busy: false,
            connect_error: String::new(),
            last_sync_label,
            last_sync_at,
            selected_category_id: 0,
            search_results: Vec::new(),
            search_query: String::new(),
            search_searched: false,
            search_return_screen: 1,
            detail: None,
            settings_page: 0,
            settings_busy: false,
            settings_message: None,
        }
    }

    fn rebuild_images(&mut self) {
        self.images = ImageStore::new(self.storage.images_dir());
        self.thumb_placeholder = self.images.placeholder_thumb().unwrap_or_default();
        self.feed_icons.clear();
        self.thumbs.clear();
    }
}

fn state_lock(state: &Arc<Mutex<State>>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn image_from_path(path: &Path) -> Image {
    if path.as_os_str().is_empty() {
        return Image::default();
    }
    Image::load_from_path(path).unwrap_or_default()
}

/// `ImageStore` owns a fixed cache directory and is deliberately not `Clone`;
/// worker threads get a fresh handle to the same directory.
fn clone_image_store(images: &ImageStore) -> ImageStore {
    ImageStore::new(images.cache_dir().to_path_buf())
}

fn format_sync_time(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|value| value.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| raw.to_string())
}

fn format_minutes(minutes: u16) -> String {
    format!("{:02}:{:02}", (minutes / 60) % 24, minutes % 60)
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn first_initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_string())
}

fn server_host(base_url: &str) -> String {
    url::Url::parse(base_url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            match url.port() {
                Some(port) => Some(format!("{host}:{port}")),
                None => Some(host.to_string()),
            }
        })
        .unwrap_or_else(|| base_url.to_string())
}

fn friendly_error(error: &crate::miniflux::MinifluxError) -> String {
    if error.is_unauthorized() {
        "API 令牌无效或已失效，请在设置中更换令牌。".to_string()
    } else if error.is_certificate_error() {
        "HTTPS 证书校验失败，已终止连接。".to_string()
    } else if error.is_timeout() {
        "连接超时，请检查网络后重试。".to_string()
    } else if let Some(status) = error.status() {
        format!("服务器返回 HTTP {status}：{}", error.message())
    } else {
        format!("无法连接服务：{}", error.message())
    }
}

fn apply_visual(ui: &AppWindow, state: &State) {
    let dark = match state.settings.theme {
        Theme::Dark => true,
        Theme::Light => false,
        Theme::System => platform::system_dark_mode(),
    };
    ui.global::<Palette>().set_dark(dark);
    ui.global::<TypeScale>()
        .set_list_title(state.settings.list_font_px() as f32);
    ui.global::<TypeScale>()
        .set_read_body(state.settings.read_font_px() as f32);
}

fn show_toast(ui: &AppWindow, message: impl Into<String>) {
    ui.set_toast_message(message.into().into());
    ui.set_toast_visible(true);
}

fn render(ui: &AppWindow, state: &mut State) {
    apply_visual(ui, state);
    ensure_feed_icons(state);
    if matches!(state.screen, 1 | 2 | 5) {
        ensure_thumbs(state);
    }

    ui.set_connect_busy(state.connect_busy);
    ui.set_connect_error(state.connect_error.clone().into());
    ui.set_feedback_email(feedback_email().into());

    match state.screen {
        1 | 2 => {
            let favorites = state.screen == 2;
            let (title, wordmark, show_menu, active_tab) = if favorites {
                ("收藏".to_string(), false, false, 1)
            } else if let Scope::Feed(feed_id) = state.scope {
                let title = state
                    .feeds
                    .iter()
                    .find(|feed| feed.id == feed_id)
                    .map(|feed| feed.title.clone())
                    .unwrap_or_else(|| "订阅源".to_string());
                (title, false, true, 0)
            } else {
                ("Fokus.".to_string(), true, true, 0)
            };
            ui.set_list_title(title.into());
            ui.set_list_wordmark(wordmark);
            ui.set_list_show_menu(show_menu);
            ui.set_list_active_tab(active_tab);
            ui.set_list_loading(state.list_loading);
            let (empty_text, empty_hint) = if let Some(error) = &state.list_error {
                (
                    "无法加载文章".to_string(),
                    format!("{error} 可以稍后重试，或到设置里检查连接。"),
                )
            } else if favorites {
                (
                    "还没有收藏".to_string(),
                    "在详情页点星标，收藏的文章会出现在这里。".to_string(),
                )
            } else if state.list_loading {
                ("正在加载…".to_string(), String::new())
            } else {
                (
                    "还没有文章".to_string(),
                    "点右上角搜索或刷新；也可以先在设置里检查订阅源。".to_string(),
                )
            };
            ui.set_list_empty_text(empty_text.into());
            ui.set_list_empty_hint(empty_hint.into());

            let articles = build_articles(state);
            ui.set_articles(ModelRc::from(Rc::new(VecModel::from(articles))));
            let sidebar_rows = build_sidebar_rows(state);
            ui.set_sidebar_rows(ModelRc::from(Rc::new(VecModel::from(sidebar_rows))));
        }
        3 => {
            ui.set_settings(build_settings_view(state));
            ui.set_settings_page(state.settings_page);
            ui.set_settings_busy(state.settings_busy);
            ui.set_settings_message(
                state
                    .settings_message
                    .as_ref()
                    .map(|(text, _)| text.clone())
                    .unwrap_or_default()
                    .into(),
            );
            ui.set_settings_message_error(
                state
                    .settings_message
                    .as_ref()
                    .map(|(_, is_error)| *is_error)
                    .unwrap_or(false),
            );
            let (feed_rows, category_rows) = build_settings_rows(state);
            ui.set_feed_rows(ModelRc::from(Rc::new(VecModel::from(feed_rows))));
            ui.set_category_rows(ModelRc::from(Rc::new(VecModel::from(category_rows))));
            let notify_rows = build_notify_rows(state);
            ui.set_notify_feed_rows(ModelRc::from(Rc::new(VecModel::from(notify_rows))));
            let preset_rows = build_rsshub_preset_rows(state);
            ui.set_rsshub_preset_rows(ModelRc::from(Rc::new(VecModel::from(preset_rows))));
            let manage_rows = build_feed_manage_rows(state);
            ui.set_feed_manage_rows(ModelRc::from(Rc::new(VecModel::from(manage_rows))));
            let selected_feed_count = state
                .categories
                .iter()
                .find(|category| category.id == state.selected_category_id)
                .map(|category| {
                    state
                        .feeds
                        .iter()
                        .filter(|feed| {
                            feed.category
                                .as_ref()
                                .map(|c| c.id == category.id)
                                .unwrap_or(false)
                        })
                        .count() as i32
                })
                .unwrap_or(0);
            ui.set_category_selected_feed_count(selected_feed_count);
            ui.set_category_delete_enabled(
                state.selected_category_id > 0
                    && selected_feed_count == 0
                    && state.categories.len() > 1,
            );
        }
        4 => {
            render_detail(ui, state);
        }
        5 => {
            let search_articles = build_articles_for(state, &state.search_results);
            ui.set_search_articles(ModelRc::from(Rc::new(VecModel::from(search_articles))));
            ui.set_search_searched(state.search_searched);
        }
        _ => {}
    }
    ui.set_screen(state.screen);
}

fn ensure_feed_icons(state: &mut State) {
    let mut needed: HashMap<i64, String> = HashMap::new();
    for feed in &state.feeds {
        needed.entry(feed.id).or_insert_with(|| feed.title.clone());
    }
    for entry in &state.entries {
        if let Some(feed) = &entry.feed {
            needed.entry(entry.feed_id).or_insert_with(|| feed.title.clone());
        }
    }
    for (feed_id, title) in needed {
        if state.feed_icons.contains_key(&feed_id) {
            continue;
        }
        let cached = state.images.feed_icon_path(feed_id);
        if cached.exists() {
            state.feed_icons.insert(feed_id, cached);
        } else if let Ok(path) = state.images.placeholder_icon(&title, feed_id as usize) {
            state.feed_icons.insert(feed_id, path);
        }
    }
}

fn ensure_thumbs(state: &mut State) {
    let entries = state.entries.clone();
    for entry in entries {
        if state.thumbs.contains_key(&entry.id) {
            continue;
        }
        if let Some(url) = content::thumbnail_url(&entry) {
            let cached = state.images.external_path(&url);
            let path = if cached.exists() {
                cached
            } else {
                state.thumb_placeholder.clone()
            };
            state.thumbs.insert(entry.id, ThumbState { path });
        }
    }
}

fn build_articles(state: &State) -> Vec<Article> {
    build_articles_for(state, &state.entries)
}

fn build_articles_for(state: &State, entries: &[Entry]) -> Vec<Article> {
    let now = Local::now();
    let mut rows = Vec::with_capacity(entries.len());
    for entry in entries {
        let parsed = content::parse_entry(entry, now);
        let has_thumb = state.thumbs.contains_key(&entry.id);
        let title = parsed.title.clone();
        let meta = parsed.meta_line();
        let (badge_kind, badge_text) = match parsed.kind {
            ContentKind::Video => {
                let label = parsed
                    .video
                    .as_ref()
                    .and_then(|video| video.duration.clone())
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "视频".to_string());
                (1, label)
            }
            ContentKind::Gallery => (2, parsed.images.len().to_string()),
            _ => (0, String::new()),
        };
        let icon_path = state
            .feed_icons
            .get(&entry.feed_id)
            .cloned()
            .or_else(|| {
                let source = parsed.source.clone();
                let label = if source.is_empty() {
                    entry
                        .feed
                        .as_ref()
                        .map(|feed| feed.title.clone())
                        .unwrap_or_else(|| "?".to_string())
                } else {
                    source
                };
                state.images.placeholder_icon(&label, entry.feed_id as usize).ok()
            })
            .unwrap_or_default();
        let thumb_path = state
            .thumbs
            .get(&entry.id)
            .map(|thumb| thumb.path.clone())
            .unwrap_or_default();
        rows.push(Article {
            id: entry.id as i32,
            title: title.clone().into(),
            meta: meta.into(),
            read: entry.is_read(),
            source_icon: image_from_path(&icon_path),
            thumb: image_from_path(&thumb_path),
            has_thumb,
            badge_text: badge_text.into(),
            badge_kind,
            title_lines: content::title_line_count(&title, has_thumb),
        });
    }
    rows
}

fn build_sidebar_rows(state: &State) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    let total_unread: i64 = state.feed_unread.values().sum();
    let all_selected = state.scope == Scope::All;
    rows.push(SidebarRow {
        kind: 0,
        id: 0,
        title: "首页".into(),
        icon: Image::default(),
        count: total_unread.min(i32::MAX as i64) as i32,
        selected: all_selected,
        disabled: false,
    });

    let mut category_order: Vec<String> = Vec::new();
    for category in &state.categories {
        if !category_order.contains(&category.title) {
            category_order.push(category.title.clone());
        }
    }
    let mut buckets: HashMap<String, Vec<&Feed>> = HashMap::new();
    for feed in &state.feeds {
        let category = feed
            .category
            .as_ref()
            .map(|c| c.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "未分类".to_string());
        if !category_order.contains(&category) {
            category_order.push(category.clone());
        }
        buckets.entry(category).or_default().push(feed);
    }
    for category in category_order {
        let Some(feeds) = buckets.get(&category) else {
            continue;
        };
        if feeds.is_empty() {
            continue;
        }
        rows.push(SidebarRow {
            kind: 1,
            id: 0,
            title: category.clone().into(),
            icon: Image::default(),
            count: feeds.len() as i32,
            selected: false,
            disabled: false,
        });
        for feed in feeds {
            let icon_path = state
                .feed_icons
                .get(&feed.id)
                .cloned()
                .unwrap_or_default();
            rows.push(SidebarRow {
                kind: 2,
                id: feed.id as i32,
                title: feed.title.clone().into(),
                icon: image_from_path(&icon_path),
                count: state.feed_unread.get(&feed.id).copied().unwrap_or(0) as i32,
                selected: state.scope == Scope::Feed(feed.id),
                disabled: feed.disabled,
            });
        }
    }
    rows
}

fn filter_search(state: &State, query: &str) -> Vec<Entry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    state
        .entries
        .iter()
        .filter(|entry| {
            let source = entry
                .feed
                .as_ref()
                .map(|feed| feed.title.as_str())
                .unwrap_or("");
            let haystack = format!("{} {} {}", entry.title, entry.author, source).to_lowercase();
            tokens.iter().all(|token| haystack.contains(token))
        })
        .cloned()
        .collect()
}

fn scope_storage_key(scope: &Scope) -> String {
    match scope {
        Scope::All => "all".to_string(),
        Scope::Starred => "starred".to_string(),
        Scope::Feed(id) => format!("feed:{id}"),
    }
}

/// Mirrors `ArticleRow`'s height formula: 57px chrome plus the title height
/// (`title-lines * list-title * 1.46`). Used only for restoring a saved
/// position; small font/line-height changes are tolerated and clamped by Slint.
fn estimated_row_height(state: &State, entry: &Entry, now: DateTime<Local>) -> f32 {
    let parsed = content::parse_entry(entry, now);
    let has_thumb = content::thumbnail_url(entry).is_some();
    let lines = content::title_line_count(&parsed.title, has_thumb);
    57.0 + lines as f32 * state.settings.list_font_px() as f32 * 1.46
}

fn row_top_for(state: &State, entry_id: i64) -> Option<f32> {
    let now = Local::now();
    let mut top = 0.0f32;
    for entry in &state.entries {
        if entry.id == entry_id {
            return Some(top);
        }
        top += estimated_row_height(state, entry, now);
    }
    None
}

/// Returns the negative `content-y` needed to put the remembered entry at the
/// screen position where the user left it. `None` when the setting is off or
/// no position exists yet.
fn restore_scroll_target(state: &State) -> Option<f32> {
    if !state.settings.remember_position {
        return None;
    }
    let key = scope_storage_key(&state.scope);
    let Ok(position) = state.storage.load_last_position(&key) else {
        return None;
    };
    let Some(position) = position else {
        return None;
    };
    let Some(top) = row_top_for(state, position.entry_id) else {
        return Some(0.0);
    };
    let relative = position.offset_px.max(0.0) as f32;
    Some((-(top - relative)).min(0.0))
}

fn save_reading_position(ui: &AppWindow, state: &mut State, entry_id: i64) {
    if !state.settings.remember_position || (state.screen != 1 && state.screen != 2) {
        return;
    }
    let Some(top) = row_top_for(state, entry_id) else {
        return;
    };
    let scroll = ui.get_list_scroll_y();
    let relative = (top - scroll).max(0.0) as f64;
    let key = scope_storage_key(&state.scope);
    let _ = state.storage.save_last_position(
        &key,
        &ReadingPosition {
            entry_id,
            offset_px: relative,
        },
    );
}

/// Let the new list finish its layout before applying a non-zero restore
/// target; otherwise Slint clamps the scroll to the old content height.
fn spawn_scroll_restore(
    ui: Weak<AppWindow>,
    state: Arc<Mutex<State>>,
    generation: u64,
    target: f32,
) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(160));
        let weak = ui.clone();
        let state = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let s = state_lock(&state);
            if s.list_generation == generation
                && (s.screen == 1 || s.screen == 2)
                && s.settings.remember_position
            {
                ui.set_list_scroll_y(target);
            }
        });
    });
}

fn build_settings_rows(state: &State) -> (Vec<FeedRow>, Vec<CategoryRow>) {
    let mut feeds: Vec<&Feed> = state.feeds.iter().collect();
    feeds.sort_by(|a, b| {
        let ca = a.category.as_ref().map(|c| c.title.as_str()).unwrap_or("");
        let cb = b.category.as_ref().map(|c| c.title.as_str()).unwrap_or("");
        ca.cmp(cb).then_with(|| a.title.cmp(&b.title))
    });
    let feed_rows = feeds
        .into_iter()
        .map(|feed| FeedRow {
            id: feed.id as i32,
            title: feed.title.clone().into(),
            category: feed
                .category
                .as_ref()
                .map(|c| c.title.clone())
                .unwrap_or_default()
                .into(),
            feed_url: feed.feed_url.clone().into(),
            unread: state.feed_unread.get(&feed.id).copied().unwrap_or(0) as i32,
            icon: image_from_path(
                &state
                    .feed_icons
                    .get(&feed.id)
                    .cloned()
                    .unwrap_or_default(),
            ),
            disabled: feed.disabled,
        })
        .collect();
    let mut categories: Vec<&Category> = state.categories.iter().collect();
    categories.sort_by(|a, b| a.title.cmp(&b.title));
    let category_rows = categories
        .into_iter()
        .map(|category| CategoryRow {
            id: category.id as i32,
            title: category.title.clone().into(),
            feed_count: state
                .feeds
                .iter()
                .filter(|feed| {
                    feed.category
                        .as_ref()
                        .map(|c| c.id == category.id)
                        .unwrap_or(false)
                })
                .count() as i32,
        })
        .collect();
    (feed_rows, category_rows)
}

fn build_feed_manage_rows(state: &State) -> Vec<SidebarRow> {
    // Same ordering/icon layout as the sidebar, without the "首页" row.
    build_sidebar_rows(state).into_iter().skip(1).collect()
}

fn build_notify_rows(state: &State) -> Vec<NotifyFeedRow> {
    let selected: HashSet<i64> = state.settings.selected_feed_ids.iter().copied().collect();
    let mut feeds: Vec<&Feed> = state.feeds.iter().collect();
    feeds.sort_by(|a, b| a.title.cmp(&b.title));
    feeds
        .into_iter()
        .map(|feed| NotifyFeedRow {
            id: feed.id as i32,
            title: feed.title.clone().into(),
            icon: image_from_path(
                &state
                    .feed_icons
                    .get(&feed.id)
                    .cloned()
                    .unwrap_or_default(),
            ),
            checked: selected.contains(&feed.id),
        })
        .collect()
}

fn build_rsshub_preset_rows(state: &State) -> Vec<RssHubPresetRow> {
    RSSHUB_PRESETS
        .iter()
        .map(|(name, route, description)| {
            let expected = rsshub_feed_url(route);
            let added = state.feeds.iter().any(|feed| {
                feed.feed_url.trim_end_matches('/') == expected
                    && feed.feed_url.starts_with(RSSHUB_BASE)
            });
            RssHubPresetRow {
                name: (*name).into(),
                route: (*route).into(),
                description: (*description).into(),
                added,
            }
        })
        .collect()
}

fn build_settings_view(state: &State) -> SettingsView {
    let stats = state.storage.cache_stats();
    let connection_text = match state.connection_state {
        1 => "已连接",
        2 => "连接失败",
        3 => "凭据失效",
        _ => "检查中",
    };
    let sync_summary = if !state.settings.sync_enabled {
        "仅手动".to_string()
    } else {
        match state.settings.sync_interval_minutes {
            15 => "每 15 分钟",
            30 => "每 30 分钟",
            60 => "每 1 小时",
            180 => "每 3 小时",
            _ => "每 30 分钟",
        }
        .to_string()
    };
    let open_mode_summary = match state.settings.open_mode {
        OpenMode::InApp => "应用内阅读",
        OpenMode::Browser => "系统浏览器",
    };
    let permission = if platform::notifications_enabled() {
        "已允许"
    } else {
        "未允许"
    };
    let notifications_summary = if state.settings.notification_enabled {
        if permission == "已允许" {
            "已开启"
        } else {
            "已开启 · 未允许"
        }
    } else {
        "已关闭"
    };
    SettingsView {
        theme: match state.settings.theme {
            Theme::System => 0,
            Theme::Light => 1,
            Theme::Dark => 2,
        },
        list_size: state.settings.list_font_index as i32,
        read_size: state.settings.read_font_index as i32,
        open_mode: match state.settings.open_mode {
            OpenMode::InApp => 0,
            OpenMode::Browser => 1,
        },
        open_mode_summary: open_mode_summary.into(),
        remember_position: state.settings.remember_position,
        notifications_enabled: state.settings.notification_enabled,
        notifications_summary: notifications_summary.into(),
        notification_mode: match state.settings.notification_mode {
            NotificationMode::Digest => 0,
            NotificationMode::PerEntry => 1,
        },
        notification_scope: match state.settings.notification_scope {
            NotificationScope::All => 0,
            NotificationScope::Selected => 1,
        },
        dnd_enabled: state.settings.dnd_enabled,
        dnd_start: format_minutes(state.settings.dnd_start_minutes).into(),
        dnd_end: format_minutes(state.settings.dnd_end_minutes).into(),
        notification_permission: permission.into(),
        sync_enabled: state.settings.sync_enabled,
        sync_interval: match state.settings.sync_interval_minutes {
            15 => 0,
            30 => 1,
            60 => 2,
            180 => 3,
            _ => 1,
        },
        sync_summary: sync_summary.into(),
        last_sync: state.last_sync_label.clone().into(),
        wifi_only_sync: state.settings.wifi_only_sync,
        offline_enabled: state.settings.offline_enabled,
        cache_limit_mb: match state.settings.cache_limit_mb {
            200 => 0,
            500 => 1,
            1024 => 2,
            0 => 3,
            _ => 1,
        },
        cache_size: format_bytes(stats.bytes).into(),
        cache_entries: stats.entry_count.min(i32::MAX as usize) as i32,
        cache_images: stats.image_count.min(i32::MAX as usize) as i32,
        cache_bytes: stats.bytes.min(i32::MAX as u64) as i32,
        account_name: state
            .connection
            .as_ref()
            .map(|c| c.username.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "未连接".to_string())
            .into(),
        account_initial: state
            .connection
            .as_ref()
            .map(|c| first_initial(&c.username))
            .unwrap_or_else(|| "?".to_string())
            .into(),
        server_host: state
            .connection
            .as_ref()
            .map(|c| server_host(&c.base_url))
            .unwrap_or_default()
            .into(),
        server_url: state
            .connection
            .as_ref()
            .map(|c| c.base_url.clone())
            .unwrap_or_default()
            .into(),
        connection_text: connection_text.into(),
        connection_state: state.connection_state,
        feed_count: state.feeds.len() as i32,
        version: APP_VERSION.into(),
    }
}

fn build_ui_blocks(parsed: &ParsedContent) -> Vec<UiBlock> {
    let mut blocks = Vec::new();
    let mut next_key = 0i32;
    let gallery = parsed.kind == ContentKind::Gallery;
    let mut image_index = 0usize;
    for block in &parsed.blocks {
        match block {
            Block::Heading { level, text } => {
                let kind = if *level <= 2 { 1 } else { 2 };
                blocks.push(UiBlock {
                    key: next_key,
                    kind,
                    text: text.clone(),
                    caption: String::new(),
                    marker: String::new(),
                    image_url: None,
                });
                next_key += 1;
            }
            Block::Paragraph { text } => {
                blocks.push(UiBlock {
                    key: next_key,
                    kind: 0,
                    text: text.clone(),
                    caption: String::new(),
                    marker: String::new(),
                    image_url: None,
                });
                next_key += 1;
            }
            Block::Quote { text } => {
                blocks.push(UiBlock {
                    key: next_key,
                    kind: 3,
                    text: text.clone(),
                    caption: String::new(),
                    marker: String::new(),
                    image_url: None,
                });
                next_key += 1;
            }
            Block::List { ordered, items } => {
                for (index, item) in items.iter().enumerate() {
                    blocks.push(UiBlock {
                        key: next_key,
                        kind: if *ordered { 4 } else { 5 },
                        text: item.clone(),
                        caption: String::new(),
                        marker: if *ordered {
                            format!("{}.", index + 1)
                        } else {
                            "•".to_string()
                        },
                        image_url: None,
                    });
                    next_key += 1;
                }
            }
            Block::Code { text } => {
                blocks.push(UiBlock {
                    key: next_key,
                    kind: 6,
                    text: text.clone(),
                    caption: String::new(),
                    marker: String::new(),
                    image_url: None,
                });
                next_key += 1;
            }
            Block::Image { url, caption } => {
                let mut caption = caption.clone().unwrap_or_default();
                image_index += 1;
                if gallery {
                    caption = if caption.is_empty() {
                        format!("{image_index:02}")
                    } else {
                        format!("{image_index:02} {caption}")
                    };
                }
                blocks.push(UiBlock {
                    key: next_key,
                    kind: 7,
                    text: String::new(),
                    caption,
                    marker: String::new(),
                    image_url: Some(url.clone()),
                });
                next_key += 1;
            }
            // The Video kind renders its card from ParsedContent::video; skip the
            // ordered block so a primary video is not shown twice.
            Block::Video { .. } => {}
        }
    }
    blocks
}

fn render_detail(ui: &AppWindow, state: &State) {
    let Some(detail) = &state.detail else {
        ui.set_detail_loading(false);
        ui.set_detail_kind(0);
        ui.set_detail_blocks(ModelRc::from(Rc::new(VecModel::from(Vec::<DetailBlock>::new()))));
        return;
    };
    let entry = &detail.entry;
    let parsed = &detail.parsed;
    let source = if parsed.source.is_empty() {
        entry
            .feed
            .as_ref()
            .map(|feed| feed.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "来源".to_string())
    } else {
        parsed.source.clone()
    };
    let icon_path = state
        .feed_icons
        .get(&entry.feed_id)
        .cloned()
        .unwrap_or_else(|| detail.source_icon_fallback.clone());
    let kind = if detail.error.is_some() {
        6
    } else if detail.loading {
        let _ = parsed.kind;
        5
    } else {
        match parsed.kind {
            ContentKind::Article => 0,
            ContentKind::Short => 1,
            ContentKind::Gallery => 2,
            ContentKind::Video => 3,
            ContentKind::LinkOnly => 4,
            ContentKind::Empty => 5,
        }
    };
    let kicker = if detail.loading || detail.error.is_some() {
        String::new()
    } else {
        match parsed.kind {
            ContentKind::Gallery => format!("图集 · {} 张", parsed.images.len()),
            ContentKind::Video => {
                let duration = parsed
                    .video
                    .as_ref()
                    .and_then(|video| video.duration.clone())
                    .filter(|value| !value.is_empty());
                match duration {
                    Some(duration) => format!("视频 · {duration}"),
                    None => "视频".to_string(),
                }
            }
            ContentKind::LinkOnly => "摘要 · 只有外链".to_string(),
            _ => String::new(),
        }
    };
    let can_open = parsed.external_url.is_some();
    let (error_title, error_desc) = match kind {
        6 => (
            "正文加载失败".to_string(),
            "内容没有完整取回，可以重试，或直接打开原文。".to_string(),
        ),
        5 if !detail.loading => (
            "这条内容没有可显示的正文".to_string(),
            "来源只提供了标题和原文链接，没有摘要或正文。".to_string(),
        ),
        _ => (String::new(), String::new()),
    };
    let (mut cta_title, mut cta_desc, mut cta_label) = (String::new(), String::new(), String::new());
    let mut cta_enabled = false;
    if !detail.loading && detail.error.is_none() {
        match parsed.kind {
            ContentKind::LinkOnly => {
                if can_open {
                    cta_title = "全文在来源网站".to_string();
                    cta_desc = "Fokus 只收到摘要与原文链接，没有完整正文。".to_string();
                    cta_label = "阅读原文".to_string();
                    cta_enabled = true;
                } else {
                    cta_title = "原文链接不可用".to_string();
                    cta_desc = "这条内容只收到摘要，原文链接不可用。".to_string();
                }
            }
            ContentKind::Video => {
                let playable = parsed.video.as_ref().map(|video| video.playable).unwrap_or(false);
                if !playable {
                    if can_open {
                        cta_title = "这个视频只提供原页面".to_string();
                        cta_desc = "无法在应用内播放，可在浏览器中打开原视频页面。".to_string();
                        cta_label = "在浏览器观看".to_string();
                        cta_enabled = true;
                    } else {
                        cta_title = "原文链接不可用".to_string();
                        cta_desc = "这个视频只提供原页面，但原文链接也不可用。".to_string();
                    }
                }
            }
            _ => {}
        }
    }

    let video_playable = parsed
        .video
        .as_ref()
        .map(|video| video.playable)
        .unwrap_or(false);
    let video_label = if parsed.kind == ContentKind::Video && !video_playable {
        "原视频页面".to_string()
    } else {
        String::new()
    };
    let video_duration = parsed
        .video
        .as_ref()
        .and_then(|video| video.duration.clone())
        .unwrap_or_default();
    let video_cover = detail
        .video_cover
        .as_ref()
        .map(|path| image_from_path(path))
        .unwrap_or_default();
    let has_video_cover = detail.video_cover.is_some();

    let mut blocks = Vec::with_capacity(detail.blocks.len());
    for block in &detail.blocks {
        let mut item = DetailBlock {
            key: block.key,
            kind: block.kind,
            text: block.text.clone().into(),
            caption: block.caption.clone().into(),
            marker: block.marker.clone().into(),
            image: Image::default(),
            image_height: IMAGE_HEIGHT,
            has_image: false,
            image_failed: false,
        };
        if block.kind == 7 {
            if let Some(path) = detail.image_paths.get(&block.key) {
                let image = image_from_path(path);
                item.image = image;
                item.has_image = true;
            } else if detail.image_failed.contains(&block.key) {
                item.image_failed = true;
            }
        }
        blocks.push(item);
    }

    ui.set_detail_kind(kind);
    ui.set_detail_kicker(kicker.into());
    ui.set_detail_title(parsed.title.clone().into());
    ui.set_detail_meta(parsed.meta_line().into());
    ui.set_detail_source(source.into());
    ui.set_detail_source_icon(image_from_path(&icon_path));
    ui.set_detail_starred(entry.starred);
    ui.set_detail_can_open(can_open);
    ui.set_detail_summary(parsed.summary.clone().into());
    ui.set_detail_blocks(ModelRc::from(Rc::new(VecModel::from(blocks))));
    ui.set_detail_loading(detail.loading);
    ui.set_detail_error_title(error_title.into());
    ui.set_detail_error_desc(error_desc.into());
    ui.set_detail_copyright(parsed.copyright.clone().into());
    ui.set_detail_cta_title(cta_title.into());
    ui.set_detail_cta_desc(cta_desc.into());
    ui.set_detail_cta_label(cta_label.into());
    ui.set_detail_cta_enabled(cta_enabled);
    ui.set_detail_has_video_cover(has_video_cover);
    ui.set_detail_video_cover(video_cover);
    ui.set_detail_video_duration(video_duration.into());
    ui.set_detail_video_label(video_label.into());
    ui.set_detail_video_playable(video_playable);
}

fn detail_source_fallback(state: &mut State, entry: &Entry, parsed: &ParsedContent) -> PathBuf {
    let label = if !parsed.source.is_empty() {
        parsed.source.clone()
    } else {
        entry
            .feed
            .as_ref()
            .map(|feed| feed.title.clone())
            .unwrap_or_else(|| "?".to_string())
    };
    state
        .feed_icons
        .get(&entry.feed_id)
        .cloned()
        .or_else(|| {
            state
                .images
                .placeholder_icon(&label, entry.feed_id as usize)
                .ok()
        })
        .unwrap_or_default()
}

fn mark_read_local(state: &mut State, entry_id: i64) -> bool {
    let was_unread = state
        .entries
        .iter()
        .find(|entry| entry.id == entry_id)
        .map(|entry| !entry.is_read())
        .unwrap_or(false);
    let mut feed_id = None;
    for entry in &mut state.entries {
        if entry.id == entry_id {
            feed_id = Some(entry.feed_id);
            entry.status = "read".to_string();
        }
    }
    if let Some(detail) = &mut state.detail {
        if detail.entry.id == entry_id {
            detail.entry.status = "read".to_string();
            if feed_id.is_none() {
                feed_id = Some(detail.entry.feed_id);
            }
        }
    }
    if was_unread {
        if let Some(feed_id) = feed_id {
            if let Some(unread) = state.feed_unread.get_mut(&feed_id) {
                if *unread > 0 {
                    *unread -= 1;
                }
            }
        }
    }
    was_unread
}

fn spawn_mark_read(ui: Weak<AppWindow>, state: Arc<Mutex<State>>, client: MinifluxClient, entry_id: i64) {
    thread::spawn(move || {
        let result = client.mark_read(&[entry_id]);
        let state = state.clone();
        let weak = ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let mut s = state_lock(&state);
            match result {
                Ok(()) => render(&ui, &mut s),
                Err(error) => {
                    if error.is_unauthorized() {
                        s.connection_state = 3;
                    }
                    render(&ui, &mut s);
                    drop(s);
                    show_toast(&ui, format!("标记已读失败：{}", friendly_error(&error)));
                }
            }
        });
    });
}

fn spawn_set_starred(
    ui: Weak<AppWindow>,
    state: Arc<Mutex<State>>,
    client: MinifluxClient,
    entry_id: i64,
    starred: bool,
    previous: bool,
) {
    thread::spawn(move || {
        let result = client.set_starred(&[entry_id], starred);
        let state = state.clone();
        let weak = ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let mut s = state_lock(&state);
            match result {
                Ok(()) => render(&ui, &mut s),
                Err(error) => {
                    // Revert optimistic star state on failure.
                    for entry in &mut s.entries {
                        if entry.id == entry_id {
                            entry.starred = previous;
                        }
                    }
                    if let Some(detail) = &mut s.detail {
                        if detail.entry.id == entry_id {
                            detail.entry.starred = previous;
                        }
                    }
                    if error.is_unauthorized() {
                        s.connection_state = 3;
                    }
                    render(&ui, &mut s);
                    drop(s);
                    show_toast(&ui, format!("收藏操作失败：{}", friendly_error(&error)));
                }
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Network workers
// ---------------------------------------------------------------------------

struct SessionData {
    user: User,
    feeds: Vec<Feed>,
    categories: Vec<Category>,
    feed_unread: HashMap<i64, i64>,
    entries: Vec<Entry>,
}

fn fetch_session(client: &MinifluxClient, scope: &Scope) -> Result<SessionData, crate::miniflux::MinifluxError> {
    let user = client.me()?;
    let feeds = client.feeds().unwrap_or_default();
    let categories = client.categories(true).unwrap_or_default();
    let mut feed_unread = HashMap::new();
    if let Ok(counters) = client.feed_counters() {
        for (key, value) in counters.unreads {
            if let Ok(id) = key.parse::<i64>() {
                feed_unread.insert(id, value);
            }
        }
    }
    let entries = client.entries(scope.clone(), LIST_LIMIT, 0)?.entries;
    Ok(SessionData {
        user,
        feeds,
        categories,
        feed_unread,
        entries,
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Fire Android notifications for entries that appeared during a sync. Only
/// called for the all-articles scope with a previous list (so the initial load
/// never floods the shade), and only when the user enabled notifications and
/// granted the system permission. DND, scope and mode follow D01.
fn notify_new_entries(state: &State, new_entries: &[Entry]) {
    if new_entries.is_empty()
        || !state.settings.notification_enabled
        || !platform::notifications_enabled()
    {
        return;
    }
    let now = Local::now();
    let minutes = (now.hour() * 60 + now.minute()) as u16;
    if state.settings.dnd_active(minutes) {
        return;
    }
    let selected: HashSet<i64> = state.settings.selected_feed_ids.iter().copied().collect();
    let candidates: Vec<&Entry> = new_entries
        .iter()
        .filter(|entry| {
            state.settings.notification_scope == NotificationScope::All
                || selected.contains(&entry.feed_id)
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    match state.settings.notification_mode {
        NotificationMode::Digest => {
            let count = candidates.len();
            let (title, text) = if count == 1 {
                let entry = candidates[0];
                let source = entry
                    .feed
                    .as_ref()
                    .map(|feed| feed.title.clone())
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "Fokus".to_string());
                (truncate_chars(&entry.title, 60), format!("{source} · 新文章"))
            } else {
                let previews: Vec<String> = candidates
                    .iter()
                    .take(3)
                    .map(|entry| truncate_chars(&entry.title, 24))
                    .collect();
                (
                    format!("Fokus · {count} 篇新文章"),
                    truncate_chars(&previews.join(" · "), 120),
                )
            };
            let _ = platform::show_notification(9001, &title, &text);
        }
        NotificationMode::PerEntry => {
            for (index, entry) in candidates.iter().take(5).enumerate() {
                let source = entry
                    .feed
                    .as_ref()
                    .map(|feed| feed.title.clone())
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "Fokus".to_string());
                let title = truncate_chars(&entry.title, 70);
                let text = format!("{source} · 新文章");
                let _ = platform::show_notification(9100 + index as i32, &title, &text);
            }
        }
    }
}

fn start_session_load(
    ui: Weak<AppWindow>,
    state: Arc<Mutex<State>>,
    scope: Scope,
    screen: i32,
    sync_feedback: bool,
    notify_new: bool,
    background: bool,
) {
    let (client, generation) = {
        let mut s = state_lock(&state);
        s.scope = scope.clone();
        s.screen = screen;
        s.list_generation = s.list_generation.wrapping_add(1);
        s.list_loading = true;
        s.list_error = None;
        if sync_feedback {
            s.settings_busy = true;
            s.settings_message = Some(("正在同步…".to_string(), false));
        }
        (s.client.clone(), s.list_generation)
    };
    if let Some(ui) = ui.upgrade() {
        let mut s = state_lock(&state);
        render(&ui, &mut s);
    }
    let Some(client) = client else {
        if let Some(ui) = ui.upgrade() {
            let mut s = state_lock(&state);
            s.list_loading = false;
            if sync_feedback {
                s.settings_busy = false;
                s.settings_message = Some(("当前未连接，无法同步。".to_string(), true));
            }
            render(&ui, &mut s);
        }
        return;
    };
    thread::spawn(move || {
        let notify_scope_all = scope == Scope::All;
        let result = fetch_session(&client, &scope);
        let weak = ui.clone();
        let state = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let mut s = state_lock(&state);
            if generation != s.list_generation {
                if sync_feedback {
                    // A newer load superseded this manual sync; do not leave
                    // the settings page stuck in a busy state.
                    s.settings_busy = false;
                    if s.settings_message
                        .as_ref()
                        .is_some_and(|(message, _)| message == "正在同步…")
                    {
                        s.settings_message = None;
                    }
                }
                return;
            }
            s.list_loading = false;
            if sync_feedback {
                s.settings_busy = false;
            }
            match result {
                Ok(data) => {
                    let previous_ids: HashSet<i64> = s.entries.iter().map(|entry| entry.id).collect();
                    let had_entries = !s.entries.is_empty();
                    let new_entries: Vec<Entry> = if notify_new && notify_scope_all && had_entries {
                        data.entries
                            .iter()
                            .filter(|entry| !previous_ids.contains(&entry.id))
                            .cloned()
                            .collect()
                    } else {
                        Vec::new()
                    };
                    s.user = Some(data.user);
                    s.feeds = data.feeds;
                    s.categories = data.categories;
                    s.feed_unread = data.feed_unread;
                    s.entries = data.entries;
                    s.list_error = None;
                    s.connection_state = 1;
                    let now = Local::now().to_rfc3339();
                    let user_snapshot = s.user.clone();
                    if let Some(conn) = &mut s.connection {
                        if let Some(user) = &user_snapshot {
                            conn.user_id = Some(user.id);
                            conn.username = user.username.clone();
                        }
                        conn.verified_at = Some(now.clone());
                        conn.last_sync_at = Some(now);
                    }
                    s.last_sync_label = Local::now().format("%m-%d %H:%M").to_string();
                    s.last_sync_at = Some(Local::now());
                    let save_result = (|| -> std::io::Result<()> {
                        let conn = s.connection.as_ref().cloned().ok_or_else(|| {
                            std::io::Error::new(std::io::ErrorKind::Other, "no connection")
                        })?;
                        let token = s.token.clone().ok_or_else(|| {
                            std::io::Error::new(std::io::ErrorKind::Other, "no token")
                        })?;
                        s.storage.save_connection(&conn, &token)?;
                        s.storage.save_cached_entries(&s.entries)?;
                        s.storage
                            .enforce_cache_limit(s.settings.cache_limit_mb)?;
                        Ok(())
                    })();
                    if let Err(error) = save_result {
                        eprintln!("Fokus: saving state failed: {error}");
                    }
                    if sync_feedback {
                        s.settings_message = Some(("同步完成".to_string(), false));
                    }
                    notify_new_entries(&s, &new_entries);
                    let scroll_target = if !background && (s.screen == 1 || s.screen == 2) {
                        restore_scroll_target(&s)
                    } else {
                        None
                    };
                    if let Some(target) = scroll_target {
                        ui.set_list_scroll_y(target);
                    }
                    ensure_feed_icons(&mut s);
                    ensure_thumbs(&mut s);
                    render(&ui, &mut s);
                    if let Some(target) = scroll_target {
                        if target != 0.0 {
                            spawn_scroll_restore(ui.as_weak(), state.clone(), generation, target);
                        }
                    }
                    let feeds = s.feeds.clone();
                    let entries = s.entries.clone();
                    let images = clone_image_store(&s.images);
                    drop(s);
                    spawn_list_images(ui.as_weak(), state.clone(), client, feeds, entries, images);
                    if sync_feedback {
                        show_toast(&ui, "已同步");
                    }
                }
                Err(error) => {
                    let message = friendly_error(&error);
                    s.connection_state = if error.is_unauthorized() { 3 } else { 2 };
                    s.list_error = Some(message.clone());
                    if sync_feedback {
                        s.settings_message = Some((message.clone(), true));
                    }
                    // Offline fallback: keep the last cached list if available.
                    if s.entries.is_empty() && s.settings.offline_enabled {
                        if let Ok(mut cached) = s.storage.load_cached_entries() {
                            if !cached.is_empty() {
                                cached.sort_by(|a, b| b.published_at.cmp(&a.published_at));
                                s.entries = cached;
                            }
                        }
                    }
                    if s.feeds.is_empty() {
                        let mut seen: HashSet<i64> = HashSet::new();
                        let cached_feeds: Vec<Feed> = s
                            .entries
                            .iter()
                            .filter_map(|entry| entry.feed.clone())
                            .filter(|feed| seen.insert(feed.id))
                            .collect();
                        for feed in cached_feeds {
                            s.feeds.push(feed);
                        }
                    }
                    ensure_feed_icons(&mut s);
                    ensure_thumbs(&mut s);
                    render(&ui, &mut s);
                    drop(s);
                    if !sync_feedback && !background {
                        show_toast(&ui, message);
                    }
                }
            }
        });
    });
}

fn spawn_list_images(
    ui: Weak<AppWindow>,
    state: Arc<Mutex<State>>,
    client: MinifluxClient,
    feeds: Vec<Feed>,
    entries: Vec<Entry>,
    images: ImageStore,
) {
    thread::spawn(move || {
        let mut icons: Vec<(i64, PathBuf)> = Vec::new();
        for feed in feeds {
            let cached = images.feed_icon_path(feed.id);
            if cached.exists() {
                icons.push((feed.id, cached));
                continue;
            }
            match client.feed_icon(feed.id) {
                Ok(bytes) => {
                    if let Ok(path) = images.cache_feed_icon(feed.id, &bytes) {
                        icons.push((feed.id, path));
                    }
                }
                Err(_) => {}
            }
        }
        let mut thumbs: Vec<(i64, PathBuf)> = Vec::new();
        for entry in entries {
            let Some(url) = content::thumbnail_url(&entry) else {
                continue;
            };
            if let Ok(path) = images.external(&url) {
                thumbs.push((entry.id, path));
            }
        }
        let weak = ui.clone();
        let state = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let mut s = state_lock(&state);
            for (feed_id, path) in icons {
                s.feed_icons.insert(feed_id, path);
            }
            for (entry_id, path) in thumbs {
                s.thumbs.insert(entry_id, ThumbState { path });
            }
            if let Err(error) = s.storage.enforce_cache_limit(s.settings.cache_limit_mb) {
                eprintln!("Fokus: cache limit enforcement failed: {error}");
            }
            render(&ui, &mut s);
        });
    });
}

/// Foreground auto-sync ticker. Android may suspend the process in the
/// background; while Fokus is alive this checks the configured interval and
/// refreshes when due. Wi-Fi-only and credential-invalid states are honoured.
fn spawn_auto_sync(ui: Weak<AppWindow>, state: Arc<Mutex<State>>) {
    thread::spawn(move || {
        let mut last_attempt = Instant::now();
        loop {
            thread::sleep(Duration::from_secs(20));
            if ui.upgrade().is_none() {
                break;
            }
            let now = Instant::now();
            let (should, scope, screen, interval_seconds) = {
                let s = state_lock(&state);
                let interval_seconds = u64::from(s.settings.sync_interval_minutes.max(1)) * 60;
                let due = s
                    .last_sync_at
                    .map(|last| {
                        Local::now()
                            .signed_duration_since(last)
                            .num_seconds()
                            .max(0) as u64
                            >= interval_seconds
                    })
                    .unwrap_or(true);
                let attempt_due = now.duration_since(last_attempt).as_secs() >= interval_seconds;
                let should = s.client.is_some()
                    && s.settings.sync_enabled
                    && (s.connection_state == 1 || s.connection_state == 2)
                    && !s.list_loading
                    && !s.settings_busy
                    && due
                    && attempt_due
                    && (!s.settings.wifi_only_sync || platform::is_wifi_connected());
                (should, s.scope.clone(), s.screen, interval_seconds)
            };
            if should {
                last_attempt = Instant::now();
                start_session_load(ui.clone(), state.clone(), scope, screen, false, true, true);
            } else if now.duration_since(last_attempt).as_secs() >= interval_seconds {
                // Keep waiting at most one interval between attempts even when
                // the last check was skipped (e.g. Wi-Fi-only on mobile data).
                last_attempt = now;
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Detail images and entry loading
// ---------------------------------------------------------------------------

fn collect_detail_image_jobs(detail: &DetailState) -> (Vec<(i32, String)>, Option<String>) {
    let mut jobs = Vec::new();
    for block in &detail.blocks {
        if let Some(url) = &block.image_url {
            jobs.push((block.key, url.clone()));
        }
    }
    let cover = detail
        .parsed
        .video
        .as_ref()
        .and_then(|video| video.poster_url.clone())
        .or_else(|| content::thumbnail_url(&detail.entry));
    (jobs, cover)
}

fn detail_original_url(detail: &DetailState) -> Option<String> {
    if let Some(video) = &detail.parsed.video {
        if !video.playable {
            if let Some(url) = video.source_url.clone() {
                return Some(url);
            }
        }
    }
    detail.parsed.external_url.clone().or_else(|| {
        let url = detail.entry.url.trim();
        if url.is_empty() { None } else { Some(url.to_string()) }
    })
}

fn spawn_detail_images(ui: Weak<AppWindow>, state: Arc<Mutex<State>>, entry_id: i64) {
    let (jobs, cover_url, images) = {
        let s = state_lock(&state);
        let Some(detail) = &s.detail else { return; };
        let (jobs, cover) = collect_detail_image_jobs(detail);
        (jobs, cover, clone_image_store(&s.images))
    };
    if jobs.is_empty() && cover_url.is_none() {
        return;
    }
    thread::spawn(move || {
        // Cover first, then each body image one at a time so a long gallery
        // paints progressively instead of waiting for the slowest image.
        if let Some(cover_url) = cover_url {
            let result = images.external(&cover_url);
            let weak = ui.clone();
            let state = state.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak.upgrade() else { return; };
                let mut s = state_lock(&state);
                if s.detail.as_ref().map(|detail| detail.entry.id) != Some(entry_id) {
                    return;
                }
                if let Ok(path) = result {
                    if let Some(detail) = &mut s.detail {
                        detail.video_cover = Some(path);
                    }
                    render(&ui, &mut s);
                }
            });
        }
        for (key, url) in jobs {
            let result = images.external(&url);
            let weak = ui.clone();
            let state = state.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak.upgrade() else { return; };
                let mut s = state_lock(&state);
                if s.detail.as_ref().map(|detail| detail.entry.id) != Some(entry_id) {
                    return;
                }
                if let Some(detail) = &mut s.detail {
                    match result {
                        Ok(path) => {
                            detail.image_paths.insert(key, path);
                            detail.image_failed.remove(&key);
                        }
                        Err(_) => {
                            detail.image_failed.insert(key);
                        }
                    }
                }
                render(&ui, &mut s);
            });
        }
    });
}

fn spawn_fetch_entry(ui: Weak<AppWindow>, state: Arc<Mutex<State>>, entry_id: i64) {
    let client = {
        let s = state_lock(&state);
        s.client.clone()
    };
    let Some(client) = client else {
        if let Some(ui) = ui.upgrade() {
            let mut s = state_lock(&state);
            if let Some(detail) = &mut s.detail {
                detail.loading = false;
                detail.error = Some("当前没有可用的连接。".to_string());
            }
            render(&ui, &mut s);
        }
        return;
    };
    thread::spawn(move || {
        let result = client.entry(entry_id);
        let weak = ui.clone();
        let state = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let mut s = state_lock(&state);
            match result {
                Ok(entry) => {
                    // Update the list snapshot too, so retry/back shows fresh data.
                    for item in &mut s.entries {
                        if item.id == entry.id {
                            *item = entry.clone();
                        }
                    }
                    let parsed = content::parse_entry(&entry, Local::now());
                    let blocks = build_ui_blocks(&parsed);
                    let source_icon = detail_source_fallback(&mut s, &entry, &parsed);
                    s.detail = Some(DetailState {
                        entry: entry.clone(),
                        parsed,
                        blocks,
                        loading: false,
                        error: None,
                        image_paths: HashMap::new(),
                        image_failed: HashSet::new(),
                        video_cover: None,
                        source_icon_fallback: source_icon,
                    });
                    let should_mark = s
                        .detail
                        .as_ref()
                        .map(|detail| detail.parsed.has_readable_content)
                        .unwrap_or(false);
                    let newly_read = if should_mark {
                        mark_read_local(&mut s, entry_id)
                    } else {
                        false
                    };
                    render(&ui, &mut s);
                    let client = s.client.clone();
                    drop(s);
                    if newly_read {
                        if let Some(client) = client {
                            spawn_mark_read(ui.as_weak(), state.clone(), client, entry_id);
                        }
                    }
                    spawn_detail_images(ui.as_weak(), state.clone(), entry_id);
                }
                Err(error) => {
                    let message = friendly_error(&error);
                    if error.is_unauthorized() {
                        s.connection_state = 3;
                    }
                    if let Some(detail) = &mut s.detail {
                        detail.loading = false;
                        detail.error = Some(message.clone());
                    }
                    render(&ui, &mut s);
                    drop(s);
                    show_toast(&ui, format!("正文加载失败：{message}"));
                }
            }
        });
    });
}

fn open_detail(ui: &AppWindow, state: &Arc<Mutex<State>>, entry_id: i64) {
    let mut s = state_lock(state);
    let Some(entry) = s.entries.iter().find(|entry| entry.id == entry_id).cloned() else {
        drop(s);
        show_toast(ui, "文章已不在当前列表中");
        return;
    };
    save_reading_position(ui, &mut s, entry_id);
    // Browser mode: mark read and hand the URL to the system browser (D01).
    if s.settings.open_mode == OpenMode::Browser {
        let browser_url = {
            let url = entry.url.trim();
            if url.is_empty() { None } else { Some(url.to_string()) }
        };
        if let Some(url) = browser_url {
            let newly_read = mark_read_local(&mut s, entry_id);
            render(ui, &mut s);
            let client = s.client.clone();
            drop(s);
            if newly_read {
                if let Some(client) = client {
                    spawn_mark_read(ui.as_weak(), state.clone(), client, entry_id);
                }
            }
            if let Err(error) = platform::open_url(&url) {
                show_toast(ui, format!("无法打开浏览器：{error}"));
            }
            return;
        }
    }
    let return_screen = if s.screen == 5 {
        5
    } else if s.screen == 2 {
        2
    } else {
        1
    };
    s.return_screen = return_screen;
    s.screen = 4;
    let parsed = content::parse_entry(&entry, Local::now());
    let blocks = build_ui_blocks(&parsed);
    let source_icon = detail_source_fallback(&mut s, &entry, &parsed);
    let missing_content = entry.content.trim().is_empty() && s.client.is_some();
    s.detail = Some(DetailState {
        entry: entry.clone(),
        parsed,
        blocks,
        loading: missing_content,
        error: None,
        image_paths: HashMap::new(),
        image_failed: HashSet::new(),
        video_cover: None,
        source_icon_fallback: source_icon,
    });
    let should_mark = !missing_content
        && s.detail
            .as_ref()
            .map(|detail| detail.parsed.has_readable_content)
            .unwrap_or(false);
    let newly_read = if should_mark {
        mark_read_local(&mut s, entry_id)
    } else {
        false
    };
    render(ui, &mut s);
    let client = s.client.clone();
    drop(s);
    if missing_content {
        spawn_fetch_entry(ui.as_weak(), state.clone(), entry_id);
        return;
    }
    if newly_read {
        if let Some(client) = client {
            spawn_mark_read(ui.as_weak(), state.clone(), client, entry_id);
        }
    }
    spawn_detail_images(ui.as_weak(), state.clone(), entry_id);
}

// ---------------------------------------------------------------------------
// Callbacks
// ---------------------------------------------------------------------------

fn start_list(ui: &AppWindow, state: &Arc<Mutex<State>>, scope: Scope, screen: i32) {
    ui.set_list_scroll_y(0.0);
    start_session_load(ui.as_weak(), state.clone(), scope, screen, false, false, false);
}

fn category_feed_count(state: &State, category_id: i64) -> i32 {
    state
        .feeds
        .iter()
        .filter(|feed| {
            feed.category
                .as_ref()
                .map(|category| category.id == category_id)
                .unwrap_or(false)
        })
        .count() as i32
}

fn set_category_selection(ui: &AppWindow, state: &mut State, category_id: i64) {
    let category = state
        .categories
        .iter()
        .find(|category| category.id == category_id)
        .or_else(|| state.categories.first());
    state.selected_category_id = category.map(|category| category.id).unwrap_or(0);
    let title = category.map(|category| category.title.clone()).unwrap_or_default();
    ui.set_category_selected_id(state.selected_category_id as i32);
    ui.set_category_rename_draft(title.into());
}

fn init_category_page(ui: &AppWindow, state: &mut State) {
    let existing = state.selected_category_id;
    let valid = state
        .categories
        .iter()
        .any(|category| category.id == existing);
    let category_id = if valid {
        existing
    } else {
        state.categories.first().map(|category| category.id).unwrap_or(0)
    };
    set_category_selection(ui, state, category_id);
}

fn init_add_feed_page(ui: &AppWindow, state: &mut State, rsshub: bool) {
    let first_category = state.categories.first().map(|category| category.id).unwrap_or(0);
    let preset_rows = build_rsshub_preset_rows(state);
    let first_available = preset_rows
        .iter()
        .position(|row| !row.added)
        .map(|index| index as i32)
        .unwrap_or(-1);
    ui.set_add_mode(if rsshub { 1 } else { 0 });
    ui.set_add_url("".into());
    ui.set_add_rsshub_route("".into());
    ui.set_rsshub_preset(first_available);
    ui.set_add_category_id(first_category as i32);
}

struct RefreshOpts {
    success_message: String,
    next_page: Option<i32>,
    select_category: Option<i64>,
    clear_add: bool,
    clear_category_new: bool,
    failure_explanation: Option<&'static str>,
}

/// Refresh feeds/categories/counters after a write, keeping the settings page
/// that triggered it visible. The list entries are not touched here.
fn spawn_refresh_feeds(ui: Weak<AppWindow>, state: Arc<Mutex<State>>, opts: RefreshOpts) {
    let client = { state_lock(&state).client.clone() };
    let Some(client) = client else {
        if let Some(ui) = ui.upgrade() {
            let mut s = state_lock(&state);
            s.settings_busy = false;
            s.settings_message = Some(("当前未连接".to_string(), true));
            render(&ui, &mut s);
        }
        return;
    };
    {
        let mut s = state_lock(&state);
        s.settings_busy = true;
    }
    thread::spawn(move || {
        let feeds = client.feeds();
        let categories = client.categories(true);
        let counters = client.feed_counters().ok();
        let weak = ui.clone();
        let state = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let mut s = state_lock(&state);
            s.settings_busy = false;
            match (feeds, categories) {
                (Ok(feeds), Ok(categories)) => {
                    s.feeds = feeds;
                    s.categories = categories;
                    if let Some(counters) = counters {
                        s.feed_unread.clear();
                        for (key, value) in counters.unreads {
                            if let Ok(id) = key.parse::<i64>() {
                                s.feed_unread.insert(id, value);
                            }
                        }
                    }
                    let current_scope_feed = s.scope.feed_id();
                    if let Some(feed_id) = current_scope_feed {
                        if !s.feeds.iter().any(|feed| feed.id == feed_id) {
                            s.scope = Scope::All;
                            s.entries.clear();
                        }
                    }
                    if let Some(page) = opts.next_page {
                        s.settings_page = page;
                    }
                    if opts.clear_add {
                        ui.set_add_url("".into());
                        ui.set_add_rsshub_route("".into());
                    }
                    if opts.clear_category_new {
                        ui.set_category_new_title("".into());
                    }
                    if opts.select_category.is_some()
                        || s.settings_page == 7
                        || !s
                            .categories
                            .iter()
                            .any(|category| category.id == s.selected_category_id)
                    {
                        let wanted = opts
                            .select_category
                            .or_else(|| {
                                if s.categories
                                    .iter()
                                    .any(|category| category.id == s.selected_category_id)
                                {
                                    Some(s.selected_category_id)
                                } else {
                                    None
                                }
                            })
                            .or_else(|| s.categories.first().map(|category| category.id))
                            .unwrap_or(0);
                        set_category_selection(&ui, &mut s, wanted);
                    }
                    s.settings_message = Some((opts.success_message, false));
                    ensure_feed_icons(&mut s);
                    render(&ui, &mut s);
                    let feeds = s.feeds.clone();
                    let images = clone_image_store(&s.images);
                    drop(s);
                    spawn_list_images(ui.as_weak(), state.clone(), client, feeds, Vec::new(), images);
                }
                (feeds_result, categories_result) => {
                    let error = feeds_result
                        .err()
                        .or_else(|| categories_result.err())
                        .map(|error| friendly_error(&error))
                        .unwrap_or_else(|| "未知错误".to_string());
                    let message = match opts.failure_explanation {
                        Some(prefix) => format!("{prefix}：{error}"),
                        None => format!("刷新订阅列表失败：{error}"),
                    };
                    s.settings_message = Some((message, true));
                    render(&ui, &mut s);
                }
            }
        });
    });
}

fn handle_settings_action(ui: &AppWindow, state: &Arc<Mutex<State>>, name: &str, value: &str) {
    match name {
        "open-page" => {
            if let Ok(page) = value.parse::<i32>() {
                let mut s = state_lock(state);
                s.settings_page = page;
                s.settings_message = None;
                if page == 7 {
                    init_category_page(ui, &mut s);
                }
                render(ui, &mut s);
            }
        }
        "theme" => {
            let mut s = state_lock(state);
            s.settings.theme = match value {
                "1" => Theme::Light,
                "2" => Theme::Dark,
                _ => Theme::System,
            };
            s.settings.normalize();
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "list-size" => {
            if let Ok(level) = value.parse::<u8>() {
                let mut s = state_lock(state);
                s.settings.list_font_index = level.min(3);
                let _ = s.storage.save_settings(&s.settings);
                render(ui, &mut s);
            }
        }
        "read-size" => {
            if let Ok(level) = value.parse::<u8>() {
                let mut s = state_lock(state);
                s.settings.read_font_index = level.min(3);
                let _ = s.storage.save_settings(&s.settings);
                render(ui, &mut s);
            }
        }
        "reset-appearance" => {
            let mut s = state_lock(state);
            s.settings.reset_appearance();
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
            drop(s);
            show_toast(ui, "外观已恢复默认");
        }
        "open-mode" => {
            if let Ok(mode) = value.parse::<i32>() {
                let mut s = state_lock(state);
                s.settings.open_mode = if mode == 1 { OpenMode::Browser } else { OpenMode::InApp };
                let _ = s.storage.save_settings(&s.settings);
                render(ui, &mut s);
            }
        }
        "remember-position" => {
            let mut s = state_lock(state);
            s.settings.remember_position = value == "1";
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "notifications-enabled" => {
            let mut s = state_lock(state);
            s.settings.notification_enabled = value == "1";
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
            drop(s);
            if value == "1" {
                if let Err(error) = platform::request_notification_permission() {
                    show_toast(ui, format!("需要通知权限：{error}"));
                }
                // The system permission dialog is asynchronous. Poll briefly so
                // the settings page reflects a grant/denial when the user comes
                // back, without pretending the permission was granted.
                let weak = ui.as_weak();
                let state = state.clone();
                thread::spawn(move || {
                    for _ in 0..12 {
                        thread::sleep(Duration::from_millis(700));
                        let allowed = platform::notifications_enabled();
                        let weak2 = weak.clone();
                        let state2 = state.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(ui) = weak2.upgrade() else { return; };
                            let mut s = state_lock(&state2);
                            if s.screen == 3 {
                                render(&ui, &mut s);
                            }
                        });
                        if allowed {
                            break;
                        }
                    }
                });
            }
        }
        "notification-mode" => {
            let mut s = state_lock(state);
            s.settings.notification_mode = if value == "1" {
                NotificationMode::PerEntry
            } else {
                NotificationMode::Digest
            };
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "notification-scope" => {
            let mut s = state_lock(state);
            s.settings.notification_scope = if value == "1" {
                NotificationScope::Selected
            } else {
                NotificationScope::All
            };
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "dnd-enabled" => {
            let mut s = state_lock(state);
            s.settings.dnd_enabled = value == "1";
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "dnd-time" => {
            if let Some((start, end)) = value.split_once('-') {
                if let (Some(start), Some(end)) = (parse_hhmm(start), parse_hhmm(end)) {
                    let mut s = state_lock(state);
                    s.settings.dnd_start_minutes = start;
                    s.settings.dnd_end_minutes = end;
                    s.settings.normalize();
                    let _ = s.storage.save_settings(&s.settings);
                    render(ui, &mut s);
                }
            }
        }
        "sync-enabled" => {
            let mut s = state_lock(state);
            s.settings.sync_enabled = value == "1";
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "sync-interval" => {
            if let Ok(index) = value.parse::<usize>() {
                let minutes = *[15u32, 30, 60, 180].get(index).unwrap_or(&30);
                let mut s = state_lock(state);
                s.settings.sync_interval_minutes = minutes;
                s.settings.normalize();
                let _ = s.storage.save_settings(&s.settings);
                render(ui, &mut s);
            }
        }
        "wifi-only-sync" => {
            let mut s = state_lock(state);
            s.settings.wifi_only_sync = value == "1";
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "offline-enabled" => {
            let mut s = state_lock(state);
            s.settings.offline_enabled = value == "1";
            let _ = s.storage.save_settings(&s.settings);
            render(ui, &mut s);
        }
        "cache-limit" => {
            if let Ok(index) = value.parse::<usize>() {
                let mb = *[200u32, 500, 1024, 0].get(index).unwrap_or(&500);
                let mut s = state_lock(state);
                s.settings.cache_limit_mb = mb;
                s.settings.normalize();
                let _ = s.storage.save_settings(&s.settings);
                let _ = s.storage.enforce_cache_limit(s.settings.cache_limit_mb);
                render(ui, &mut s);
            }
        }
        "clear-cache" => {
            let mut s = state_lock(state);
            let result = s.storage.clear_cache();
            match result {
                Ok(()) => {
                    s.rebuild_images();
                    s.settings_message = Some(("缓存已清除".to_string(), false));
                }
                Err(error) => {
                    s.settings_message = Some((format!("清除缓存失败：{error}"), true));
                }
            }
            render(ui, &mut s);
        }
        "sync-now" => {
            let (scope, screen) = {
                let s = state_lock(state);
                (s.scope.clone(), s.screen)
            };
            start_session_load(ui.as_weak(), state.clone(), scope, screen, true, true, false);
        }
        "check-connection" => {
            let client = { state_lock(state).client.clone() };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在检查连接…".to_string(), false));
                s.connection_state = 0;
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.me();
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(user) => {
                            s.connection_state = 1;
                            s.user = Some(user.clone());
                            if let Some(conn) = &mut s.connection {
                                conn.user_id = Some(user.id);
                                conn.username = user.username;
                                conn.verified_at = Some(Local::now().to_rfc3339());
                            }
                            if let (Some(conn), Some(token)) = (s.connection.clone(), s.token.clone()) {
                                let _ = s.storage.save_connection(&conn, &token);
                            }
                            s.settings_message = Some(("连接正常".to_string(), false));
                        }
                        Err(error) => {
                            s.connection_state = if error.is_unauthorized() { 3 } else { 2 };
                            s.settings_message = Some((friendly_error(&error), true));
                        }
                    }
                    render(&ui, &mut s);
                });
            });
        }
        "token-save" => {
            let token = value.trim().to_string();
            if token.is_empty() {
                let mut s = state_lock(state);
                s.settings_message = Some(("令牌不能为空".to_string(), true));
                render(ui, &mut s);
                return;
            }
            let (base_url, expected_user, client) = {
                let s = state_lock(state);
                (
                    s.connection.as_ref().map(|c| c.base_url.clone()),
                    s.connection.as_ref().and_then(|c| c.user_id),
                    s.client.clone(),
                )
            };
            let (Some(base_url), Some(_existing_client)) = (base_url, client) else {
                show_toast(ui, "请先完成首次连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在验证新令牌…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let candidate = MinifluxClient::new(base_url, token.clone());
                let result = candidate.me();
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(user) => {
                            if let Some(existing) = expected_user {
                                if existing != user.id {
                                    s.settings_message = Some((
                                        "新令牌属于另一个账号。请先退出当前账号，再重新连接。"
                                            .to_string(),
                                        true,
                                    ));
                                    render(&ui, &mut s);
                                    return;
                                }
                            }
                            s.token = Some(token.clone());
                            s.client = Some(candidate);
                            s.user = Some(user.clone());
                            s.connection_state = 1;
                            if let Some(conn) = &mut s.connection {
                                conn.user_id = Some(user.id);
                                conn.username = user.username;
                                conn.verified_at = Some(Local::now().to_rfc3339());
                            }
                            if let (Some(conn), Some(token)) = (s.connection.clone(), s.token.clone()) {
                                match s.storage.save_connection(&conn, &token) {
                                    Ok(()) => {
                                        s.settings_message =
                                            Some(("令牌已更新".to_string(), false));
                                    }
                                    Err(error) => {
                                        s.settings_message = Some((
                                            format!("保存令牌失败：{error}"),
                                            true,
                                        ));
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            s.settings_message = Some((friendly_error(&error), true));
                        }
                    }
                    render(&ui, &mut s);
                });
            });
        }
        "logout" => {
            let previous_base = {
                let s = state_lock(state);
                s.connection.as_ref().map(|c| c.base_url.clone())
            };
            let mut s = state_lock(state);
            let _ = s.storage.clear_connection();
            s.connection = None;
            s.token = None;
            s.client = None;
            s.user = None;
            s.feeds.clear();
            s.categories.clear();
            s.feed_unread.clear();
            s.entries.clear();
            s.detail = None;
            s.list_error = None;
            s.list_loading = false;
            s.list_generation = s.list_generation.wrapping_add(1);
            s.screen = 0;
            s.scope = Scope::All;
            s.settings_page = 0;
            s.settings_message = None;
            s.settings_busy = false;
            s.connection_state = 0;
            s.connect_busy = false;
            s.connect_error.clear();
            s.last_sync_label = "尚未同步".to_string();
            s.last_sync_at = None;
            s.selected_category_id = 0;
            s.rebuild_images();
            render(&ui, &mut s);
            drop(s);
            ui.set_connect_server(previous_base.unwrap_or_default().into());
            ui.set_connect_token("".into());
            ui.set_list_scroll_y(0.0);
            ui.set_sidebar_open(false);
            show_toast(&ui, "已退出登录");
        }
        "open-add-feed" => {
            let mut s = state_lock(state);
            s.settings_page = 6;
            s.settings_message = None;
            init_add_feed_page(ui, &mut s, false);
            render(ui, &mut s);
        }
        "open-categories" => {
            let mut s = state_lock(state);
            s.settings_page = 7;
            s.settings_message = None;
            init_category_page(ui, &mut s);
            render(ui, &mut s);
        }
        "feed-open" => {
            let Ok(feed_id) = value.parse::<i64>() else { return; };
            let mut s = state_lock(state);
            let Some(feed) = s.feeds.iter().find(|feed| feed.id == feed_id).cloned() else {
                show_toast(ui, "订阅源已不在列表中");
                return;
            };
            let category_id = feed
                .category
                .as_ref()
                .map(|category| category.id)
                .unwrap_or(0);
            s.settings_page = 5;
            s.settings_message = None;
            ui.set_feed_edit_id(feed_id as i32);
            ui.set_feed_title_draft(feed.title.clone().into());
            ui.set_feed_category_draft(category_id as i32);
            ui.set_feed_url(feed.feed_url.clone().into());
            render(ui, &mut s);
        }
        "feed-save" => {
            let feed_id = ui.get_feed_edit_id() as i64;
            let title = ui.get_feed_title_draft().trim().to_string();
            let category_id = ui.get_feed_category_draft() as i64;
            let (client, valid_category) = {
                let s = state_lock(state);
                (
                    s.client.clone(),
                    s.categories.iter().any(|category| category.id == category_id),
                )
            };
            let validation = if feed_id <= 0 {
                Some("未选择订阅源。")
            } else if title.is_empty() {
                Some("订阅源名称不能为空。")
            } else if !valid_category {
                Some("请选择一个有效分类。")
            } else {
                None
            };
            if let Some(message) = validation {
                let mut s = state_lock(state);
                s.settings_message = Some((message.to_string(), true));
                render(ui, &mut s);
                return;
            }
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在保存…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.update_feed(feed_id, Some(&title), Some(category_id));
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(updated) => {
                            if let Some(existing) =
                                s.feeds.iter_mut().find(|feed| feed.id == updated.id)
                            {
                                *existing = updated;
                            }
                            s.settings_page = 4;
                            s.settings_message = Some(("已保存".to_string(), false));
                            ensure_feed_icons(&mut s);
                            render(&ui, &mut s);
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message =
                                Some((format!("保存失败：{}", friendly_error(&error)), true));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "feed-refresh" => {
            let feed_id = value
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .unwrap_or(ui.get_feed_edit_id() as i64);
            let client = { state_lock(state).client.clone() };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在请求 Miniflux 抓取该订阅源…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.refresh_feed(feed_id, true);
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(()) => {
                            s.settings_message = Some((
                                "已请求 Miniflux 抓取此订阅源；不保证立即出现新文章。"
                                    .to_string(),
                                false,
                            ));
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!("刷新订阅源失败：{}", friendly_error(&error)),
                                true,
                            ));
                        }
                    }
                    render(&ui, &mut s);
                });
            });
        }
        "feed-remove" => {
            let feed_id = value
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .unwrap_or(ui.get_feed_edit_id() as i64);
            let client = { state_lock(state).client.clone() };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在移除订阅源…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.delete_feed(feed_id);
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(()) => {
                            s.feeds.retain(|feed| feed.id != feed_id);
                            s.feed_unread.remove(&feed_id);
                            s.feed_icons.remove(&feed_id);
                            if s.scope == Scope::Feed(feed_id) {
                                s.scope = Scope::All;
                                s.entries.clear();
                            }
                            s.settings_page = 4;
                            s.settings_message = Some(("订阅源已移除".to_string(), false));
                            ensure_feed_icons(&mut s);
                            render(&ui, &mut s);
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!("移除订阅源失败：{}", friendly_error(&error)),
                                true,
                            ));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "add-rss" | "add-rsshub" => {
            let category_id = ui.get_add_category_id() as i64;
            let (client, category_valid, existing_urls) = {
                let s = state_lock(state);
                (
                    s.client.clone(),
                    s.categories.iter().any(|category| category.id == category_id),
                    s.feeds
                        .iter()
                        .map(|feed| feed.feed_url.trim_end_matches('/').to_string())
                        .collect::<HashSet<String>>(),
                )
            };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            if !category_valid {
                let mut s = state_lock(state);
                s.settings_message = Some(("请先选择一个分类。".to_string(), true));
                render(ui, &mut s);
                return;
            }
            let feed_url = if name == "add-rss" {
                ui.get_add_url().trim().to_string()
            } else {
                let custom = ui.get_add_rsshub_route().trim().to_string();
                if !custom.is_empty() {
                    if !custom.starts_with('/') || custom.contains(char::is_whitespace) {
                        let mut s = state_lock(state);
                        s.settings_message = Some((
                            "自定义 RSSHub 路由必须以 / 开头，且不能包含空白。".to_string(),
                            true,
                        ));
                        render(ui, &mut s);
                        return;
                    }
                    rsshub_feed_url(&custom)
                } else {
                    let index = ui.get_rsshub_preset();
                    if index < 0 || index as usize >= RSSHUB_PRESETS.len() {
                        let mut s = state_lock(state);
                        s.settings_message =
                            Some(("请选择一条 RSSHub 路由，或填写自定义路由。".to_string(), true));
                        render(ui, &mut s);
                        return;
                    }
                    rsshub_feed_url(RSSHUB_PRESETS[index as usize].1)
                }
            };
            if feed_url.is_empty() {
                let mut s = state_lock(state);
                s.settings_message = Some(("请输入订阅地址。".to_string(), true));
                render(ui, &mut s);
                return;
            }
            if name == "add-rss"
                && (!(feed_url.starts_with("http://") || feed_url.starts_with("https://"))
                    || url::Url::parse(&feed_url).is_err())
            {
                let mut s = state_lock(state);
                s.settings_message = Some((
                    "RSS / Atom 订阅地址必须以 http:// 或 https:// 开头，且格式正确。".to_string(),
                    true,
                ));
                render(ui, &mut s);
                return;
            }
            if existing_urls.contains(feed_url.trim_end_matches('/')) {
                let mut s = state_lock(state);
                s.settings_message = Some((
                    "这个地址已经在订阅列表里了，无需重复添加。".to_string(),
                    true,
                ));
                render(ui, &mut s);
                return;
            }
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message =
                    Some(("正在添加订阅，Miniflux 抓取源站可能需要约 20 秒…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.create_feed(&feed_url, Some(category_id));
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    match result {
                        Ok(created) => {
                            let _ = created;
                            s.settings_page = 4;
                            s.settings_message =
                                Some(("正在刷新订阅列表…".to_string(), false));
                            render(&ui, &mut s);
                            drop(s);
                            spawn_refresh_feeds(
                                ui.as_weak(),
                                state2.clone(),
                                RefreshOpts {
                                    success_message: "已添加订阅".to_string(),
                                    next_page: Some(4),
                                    select_category: None,
                                    clear_add: true,
                                    clear_category_new: false,
                                    failure_explanation: Some(
                                        "订阅可能已添加，但刷新订阅列表失败",
                                    ),
                                },
                            );
                        }
                        Err(error) => {
                            s.settings_busy = false;
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            let message = if error.status() == Some(400) {
                                format!(
                                    "添加失败：{}（如果提示已存在，请先在订阅列表中确认）",
                                    error.message()
                                )
                            } else {
                                format!("添加失败：{}", friendly_error(&error))
                            };
                            s.settings_message = Some((message, true));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "category-select" => {
            let Ok(category_id) = value.parse::<i64>() else { return; };
            let mut s = state_lock(state);
            set_category_selection(ui, &mut s, category_id);
            render(ui, &mut s);
        }
        "category-create" => {
            let title = ui.get_category_new_title().trim().to_string();
            let client = { state_lock(state).client.clone() };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            if title.is_empty() {
                let mut s = state_lock(state);
                s.settings_message = Some(("分类名称不能为空。".to_string(), true));
                render(ui, &mut s);
                return;
            }
            {
                let s = state_lock(state);
                if s.categories
                    .iter()
                    .any(|category| category.title.eq_ignore_ascii_case(&title))
                {
                    drop(s);
                    let mut s = state_lock(state);
                    s.settings_message =
                        Some(("同名分类已存在（不区分大小写）。".to_string(), true));
                    render(ui, &mut s);
                    return;
                }
            }
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在新建分类…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.create_category(&title);
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(category) => {
                            s.categories.push(category.clone());
                            s.categories.sort_by(|a, b| a.title.cmp(&b.title));
                            s.selected_category_id = category.id;
                            ui.set_category_selected_id(category.id as i32);
                            ui.set_category_rename_draft(category.title.clone().into());
                            ui.set_category_new_title("".into());
                            s.settings_message = Some(("分类已创建".to_string(), false));
                            render(&ui, &mut s);
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!("新建分类失败：{}", friendly_error(&error)),
                                true,
                            ));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "category-save" => {
            let category_id = state_lock(state).selected_category_id;
            let title = ui.get_category_rename_draft().trim().to_string();
            let (client, duplicate) = {
                let s = state_lock(state);
                (
                    s.client.clone(),
                    s.categories.iter().any(|category| {
                        category.id != category_id
                            && category.title.eq_ignore_ascii_case(&title)
                    }),
                )
            };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            if category_id <= 0 {
                let mut s = state_lock(state);
                s.settings_message = Some(("请先选择一个分类。".to_string(), true));
                render(ui, &mut s);
                return;
            }
            if title.is_empty() || duplicate {
                let mut s = state_lock(state);
                s.settings_message = Some((
                    if title.is_empty() {
                        "分类名称不能为空。".to_string()
                    } else {
                        "同名分类已存在（不区分大小写）。".to_string()
                    },
                    true,
                ));
                render(ui, &mut s);
                return;
            }
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在保存分类名称…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.update_category(category_id, &title);
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(updated) => {
                            for category in &mut s.categories {
                                if category.id == updated.id {
                                    category.title = updated.title.clone();
                                }
                            }
                            for feed in &mut s.feeds {
                                if let Some(category) = &mut feed.category {
                                    if category.id == updated.id {
                                        category.title = updated.title.clone();
                                    }
                                }
                            }
                            s.categories.sort_by(|a, b| a.title.cmp(&b.title));
                            ui.set_category_rename_draft(updated.title.clone().into());
                            s.settings_message = Some(("分类名称已保存".to_string(), false));
                            render(&ui, &mut s);
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!("保存分类名称失败：{}", friendly_error(&error)),
                                true,
                            ));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "category-delete" => {
            let category_id = value
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .unwrap_or(state_lock(state).selected_category_id);
            let (client, check) = {
                let s = state_lock(state);
                let feed_count = category_feed_count(&s, category_id);
                let category_count = s.categories.len();
                (
                    s.client.clone(),
                    if category_id <= 0 {
                        Err("请先选择一个分类。".to_string())
                    } else if feed_count > 0 {
                        Err(format!(
                            "该分类下还有 {feed_count} 个订阅源，请先移动或移除它们；不能级联删除订阅源。"
                        ))
                    } else if category_count <= 1 {
                        Err("至少保留一个分类，无法删除最后一个分类。".to_string())
                    } else {
                        Ok(())
                    },
                )
            };
            if let Err(message) = check {
                let mut s = state_lock(state);
                s.settings_message = Some((message, true));
                render(ui, &mut s);
                return;
            }
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在删除分类…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.delete_category(category_id);
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(()) => {
                            s.categories.retain(|category| category.id != category_id);
                            let next = s.categories.first().map(|category| category.id).unwrap_or(0);
                            set_category_selection(&ui, &mut s, next);
                            ui.set_category_new_title("".into());
                            s.settings_message = Some(("分类已删除".to_string(), false));
                            render(&ui, &mut s);
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!("删除分类失败：{}", friendly_error(&error)),
                                true,
                            ));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "dnd-start-adjust" | "dnd-end-adjust" => {
            if let Ok(delta) = value.parse::<i32>() {
                let mut s = state_lock(state);
                let start = name == "dnd-start-adjust";
                let current = if start {
                    s.settings.dnd_start_minutes
                } else {
                    s.settings.dnd_end_minutes
                } as i32;
                let next = (current + delta).rem_euclid(24 * 60) as u16;
                if start {
                    s.settings.dnd_start_minutes = next;
                } else {
                    s.settings.dnd_end_minutes = next;
                }
                s.settings.normalize();
                let _ = s.storage.save_settings(&s.settings);
                render(ui, &mut s);
            }
        }
        "notify-feed-toggle" => {
            if let Ok(feed_id) = value.parse::<i64>() {
                let mut s = state_lock(state);
                if let Some(position) = s
                    .settings
                    .selected_feed_ids
                    .iter()
                    .position(|id| *id == feed_id)
                {
                    s.settings.selected_feed_ids.remove(position);
                } else {
                    s.settings.selected_feed_ids.push(feed_id);
                }
                s.settings.normalize();
                let _ = s.storage.save_settings(&s.settings);
                render(ui, &mut s);
            }
        }
        "open-notification-settings" => {
            if let Err(error) = platform::open_notification_settings() {
                show_toast(ui, format!("无法打开系统通知设置：{error}"));
            }
        }
        "opml-export" => {
            let client = { state_lock(state).client.clone() };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在导出 OPML…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.export_opml();
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    s.settings_busy = false;
                    match result {
                        Ok(xml) => {
                            let message = match platform::share_text("Fokus 订阅源 OPML", &xml) {
                                Ok(()) => "OPML 已生成，已打开系统分享面板。".to_string(),
                                Err(error) => match platform::copy_to_clipboard("Fokus OPML", &xml) {
                                    Ok(()) => format!(
                                        "OPML 已生成并复制到剪贴板（未能打开分享：{error}）。"
                                    ),
                                    Err(copy_error) => format!(
                                        "OPML 已生成，但未能分享或复制：{error} / {copy_error}。"
                                    ),
                                },
                            };
                            s.settings_message = Some((message, false));
                            render(&ui, &mut s);
                        }
                        Err(error) => {
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!("导出 OPML 失败：{}", friendly_error(&error)),
                                true,
                            ));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "opml-import" => {
            let xml = ui.get_opml_text().trim().to_string();
            let client = { state_lock(state).client.clone() };
            let Some(client) = client else {
                show_toast(ui, "当前未连接");
                return;
            };
            let lower = xml.to_ascii_lowercase();
            if xml.is_empty()
                || !(lower.starts_with("<?xml") || lower.starts_with("<opml"))
            {
                let mut s = state_lock(state);
                s.settings_message = Some((
                    "请粘贴完整的 OPML XML 内容（以 <?xml 或 <opml 开头）。".to_string(),
                    true,
                ));
                render(ui, &mut s);
                return;
            }
            {
                let mut s = state_lock(state);
                s.settings_busy = true;
                s.settings_message = Some(("正在导入 OPML…".to_string(), false));
                render(ui, &mut s);
            }
            let weak = ui.as_weak();
            let state = state.clone();
            thread::spawn(move || {
                let result = client.import_opml(&xml);
                let weak2 = weak.clone();
                let state2 = state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak2.upgrade() else { return; };
                    let mut s = state_lock(&state2);
                    match result {
                        Ok(imported) => {
                            s.settings_busy = true;
                            s.settings_message =
                                Some(("导入请求完成，正在刷新订阅源…".to_string(), false));
                            render(&ui, &mut s);
                            drop(s);
                            let success_message = if imported.message.trim().is_empty() {
                                "OPML 导入请求完成；如中途中断，已导入部分会保留。".to_string()
                            } else {
                                format!(
                                    "{}（如中途中断，已导入部分会保留，请刷新列表确认）",
                                    imported.message.trim()
                                )
                            };
                            spawn_refresh_feeds(
                                ui.as_weak(),
                                state2.clone(),
                                RefreshOpts {
                                    success_message,
                                    next_page: Some(10),
                                    select_category: None,
                                    clear_add: false,
                                    clear_category_new: false,
                                    failure_explanation: Some(
                                        "导入请求已返回，但刷新订阅列表失败，请到订阅源管理确认已导入部分",
                                    ),
                                },
                            );
                        }
                        Err(error) => {
                            s.settings_busy = false;
                            if error.is_unauthorized() {
                                s.connection_state = 3;
                            }
                            s.settings_message = Some((
                                format!(
                                    "导入失败：{}。若请求中断，已导入的部分可能已保留，请刷新列表确认，不要当作完全失败。",
                                    friendly_error(&error)
                                ),
                                true,
                            ));
                            render(&ui, &mut s);
                        }
                    }
                });
            });
        }
        "feedback-send" => {
            let text = ui.get_feedback_text().trim().to_string();
            let email = feedback_email();
            let subject = format!("Fokus {} 反馈", APP_VERSION);
            let model = platform::device_model();
            let mut body = text;
            body.push_str("\n\n---\n");
            body.push_str(&format!("应用版本：Fokus {APP_VERSION}\n"));
            if !model.trim().is_empty() {
                body.push_str(&format!("设备型号：{}\n", model.trim()));
            }
            match platform::send_email(&email, &subject, &body) {
                Ok(()) => {
                    ui.set_feedback_open(false);
                    ui.set_feedback_text("".into());
                    let mut s = state_lock(state);
                    s.settings_message =
                        Some(("已打开系统邮件应用，请检查后发送。".to_string(), false));
                    render(ui, &mut s);
                }
                Err(platform::PlatformError::NoEmailApp) => {
                    let message = match platform::copy_to_clipboard("Fokus 反馈", &body) {
                        Ok(()) => "没有找到邮件应用，反馈内容已复制到剪贴板，可粘贴到任意邮件应用发送。",
                        Err(_) => "没有找到邮件应用，且复制反馈内容失败。",
                    };
                    show_toast(ui, message);
                }
                Err(error) => {
                    show_toast(ui, format!("无法打开邮件应用：{error}"));
                }
            }
        }
        _ => {}
    }
}

fn parse_hhmm(text: &str) -> Option<u16> {
    let (hour, minute) = text.trim().split_once(':')?;
    let hour: u16 = hour.parse().ok()?;
    let minute: u16 = minute.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

fn handle_connect_submit(ui: &AppWindow, state: &Arc<Mutex<State>>, raw_server: String, raw_token: String) {
    let server = raw_server.trim().trim_end_matches('/').to_string();
    let token = raw_token.trim().to_string();
    let error = if server.is_empty() {
        Some("请输入 Miniflux 服务地址。".to_string())
    } else if !server.starts_with("https://") {
        Some("服务地址必须以 https:// 开头。".to_string())
    } else if url::Url::parse(&server).is_err() {
        Some("服务地址格式不正确。".to_string())
    } else if token.is_empty() {
        Some("请输入 API 令牌。".to_string())
    } else {
        None
    };
    if let Some(error) = error {
        let mut s = state_lock(state);
        s.connect_error = error;
        render(ui, &mut s);
        return;
    }
    {
        let mut s = state_lock(state);
        s.connect_busy = true;
        s.connect_error.clear();
        render(ui, &mut s);
    }
    let weak = ui.as_weak();
    let state = state.clone();
    thread::spawn(move || {
        let client = MinifluxClient::new(server.clone(), token.clone());
        let result = client.me();
        let weak2 = weak.clone();
        let state2 = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak2.upgrade() else { return; };
            let mut s = state_lock(&state2);
            s.connect_busy = false;
            match result {
                Ok(user) => {
                    let connection = Connection {
                        base_url: server.clone(),
                        user_id: Some(user.id),
                        username: user.username.clone(),
                        last_sync_at: None,
                        verified_at: Some(Local::now().to_rfc3339()),
                    };
                    if let Err(error) = s.storage.save_connection(&connection, &token) {
                        s.connect_error = format!("保存连接失败：{error}");
                        render(&ui, &mut s);
                        return;
                    }
                    s.connection = Some(connection);
                    s.token = Some(token.clone());
                    s.client = Some(client);
                    s.user = Some(user);
                    s.connection_state = 1;
                    s.connect_error.clear();
                    s.screen = 1;
                    s.scope = Scope::All;
                    s.entries.clear();
                    s.feeds.clear();
                    s.categories.clear();
                    s.feed_unread.clear();
                    s.detail = None;
                    s.settings_page = 0;
                    s.rebuild_images();
                    s.thumb_placeholder = s.images.placeholder_thumb().unwrap_or_default();
                    render(&ui, &mut s);
                    ui.set_connect_token("".into());
                    ui.set_list_scroll_y(0.0);
                    drop(s);
                    start_session_load(ui.as_weak(), state.clone(), Scope::All, 1, false, false, false);
                }
                Err(error) => {
                    s.connect_error = friendly_error(&error);
                    render(&ui, &mut s);
                    drop(s);
                    show_toast(&ui, "连接失败，请检查地址与 API 令牌");
                }
            }
        });
    });
}

fn wire_callbacks(ui: &AppWindow, state: &Arc<Mutex<State>>) {
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_connect_submit(move |server, token| {
            if let Some(ui) = weak.upgrade() {
                handle_connect_submit(&ui, &state, server.to_string(), token.to_string());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_menu_clicked(move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state_lock(&state);
                render(&ui, &mut s);
                drop(s);
                ui.set_sidebar_open(true);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_search_clicked(move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state_lock(&state);
                if s.screen != 1 && s.screen != 2 {
                    return;
                }
                s.search_return_screen = s.screen;
                s.search_query.clear();
                s.search_searched = false;
                s.search_results.clear();
                s.screen = 5;
                ui.set_search_query("".into());
                render(&ui, &mut s);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_article_clicked(move |id| {
            if let Some(ui) = weak.upgrade() {
                open_detail(&ui, &state, id as i64);
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_sidebar_close(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_sidebar_open(false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_sidebar_row_selected(move |kind, id| {
            if let Some(ui) = weak.upgrade() {
                ui.set_sidebar_open(false);
                let scope = match kind {
                    0 => Scope::All,
                    2 => Scope::Feed(id as i64),
                    _ => return,
                };
                start_list(&ui, &state, scope, 1);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_tab_clicked(move |tab| {
            let Some(ui) = weak.upgrade() else { return; };
            match tab {
                0 => {
                    start_list(&ui, &state, Scope::All, 1);
                }
                1 => {
                    start_list(&ui, &state, Scope::Starred, 2);
                }
                2 => {
                    let mut s = state_lock(&state);
                    s.screen = 3;
                    s.settings_page = 0;
                    s.settings_message = None;
                    render(&ui, &mut s);
                }
                _ => {}
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_search_submit(move |query| {
            if let Some(ui) = weak.upgrade() {
                let query = query.trim().to_string();
                let mut s = state_lock(&state);
                s.search_query = query.clone();
                s.search_searched = !query.is_empty();
                s.search_results = if s.search_searched {
                    filter_search(&s, &query)
                } else {
                    Vec::new()
                };
                s.screen = 5;
                render(&ui, &mut s);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_search_close(move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state_lock(&state);
                s.screen = if s.search_return_screen == 2 { 2 } else { 1 };
                render(&ui, &mut s);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_search_article_clicked(move |id| {
            if let Some(ui) = weak.upgrade() {
                open_detail(&ui, &state, id as i64);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_back(move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state_lock(&state);
                let return_screen = s.return_screen;
                if return_screen == 2 {
                    s.entries.retain(|entry| entry.starred);
                }
                s.detail = None;
                if return_screen == 5 {
                    let query = s.search_query.clone();
                    s.search_results = filter_search(&s, &query);
                    s.search_searched = !query.is_empty();
                    s.screen = 5;
                } else {
                    s.screen = return_screen;
                }
                render(&ui, &mut s);
                ui.set_sidebar_open(false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_star(move || {
            if let Some(ui) = weak.upgrade() {
                let (entry_id, previous, starred, client) = {
                    let mut s = state_lock(&state);
                    let Some(detail) = &mut s.detail else { return; };
                    let entry_id = detail.entry.id;
                    let previous = detail.entry.starred;
                    let starred = !previous;
                    detail.entry.starred = starred;
                    for entry in &mut s.entries {
                        if entry.id == entry_id {
                            entry.starred = starred;
                        }
                    }
                    render(&ui, &mut s);
                    (entry_id, previous, starred, s.client.clone())
                };
                if let Some(client) = client {
                    spawn_set_starred(ui.as_weak(), state.clone(), client, entry_id, starred, previous);
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_share(move || {
            if let Some(ui) = weak.upgrade() {
                let payload = {
                    let s = state_lock(&state);
                    let Some(detail) = &s.detail else { return; };
                    let title = detail.parsed.title.clone();
                    let url = detail_original_url(detail);
                    let text = match url {
                        Some(url) => format!("{title}\n{url}"),
                        None => format!("{title}\n{}", detail.parsed.source),
                    };
                    (title, text)
                };
                if let Err(error) = platform::share_text(&payload.0, &payload.1) {
                    match platform::copy_to_clipboard("Fokus 分享内容", &payload.1) {
                        Ok(()) => show_toast(
                            &ui,
                            format!("无法打开系统分享，内容已复制到剪贴板（{error}）"),
                        ),
                        Err(_) => show_toast(&ui, format!("无法打开系统分享：{error}")),
                    }
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_original(move || {
            if let Some(ui) = weak.upgrade() {
                let url = {
                    let s = state_lock(&state);
                    s.detail.as_ref().and_then(detail_original_url)
                };
                match url {
                    Some(url) => {
                        if let Err(error) = platform::open_url(&url) {
                            show_toast(&ui, format!("无法打开原文：{error}"));
                        }
                    }
                    None => show_toast(&ui, "这条内容没有可用的原文链接"),
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_retry(move || {
            if let Some(ui) = weak.upgrade() {
                let entry_id = {
                    let mut s = state_lock(&state);
                    let entry_id = {
                        let Some(detail) = &mut s.detail else { return; };
                        detail.loading = true;
                        detail.error = None;
                        detail.entry.id
                    };
                    render(&ui, &mut s);
                    entry_id
                };
                spawn_fetch_entry(ui.as_weak(), state.clone(), entry_id);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_image_retry(move |key| {
            if let Some(ui) = weak.upgrade() {
                let (entry_id, url) = {
                    let mut s = state_lock(&state);
                    let (entry_id, url) = {
                        let Some(detail) = &mut s.detail else { return; };
                        detail.image_failed.remove(&key);
                        detail.image_paths.remove(&key);
                        let url = detail
                            .blocks
                            .iter()
                            .find(|block| block.key == key)
                            .and_then(|block| block.image_url.clone());
                        (detail.entry.id, url)
                    };
                    render(&ui, &mut s);
                    (entry_id, url)
                };
                let Some(url) = url else { return; };
                let images = {
                    let s = state_lock(&state);
                    clone_image_store(&s.images)
                };
                let weak2 = ui.as_weak();
                let state2 = state.clone();
                thread::spawn(move || {
                    let result = images.external(&url);
                    let weak3 = weak2.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(ui) = weak3.upgrade() else { return; };
                        let mut s = state_lock(&state2);
                        let matches = s
                            .detail
                            .as_ref()
                            .map(|detail| detail.entry.id == entry_id)
                            .unwrap_or(false);
                        if !matches {
                            return;
                        }
                        if let Some(detail) = &mut s.detail {
                            match result {
                                Ok(path) => {
                                    detail.image_paths.insert(key, path);
                                    detail.image_failed.remove(&key);
                                }
                                Err(_) => {
                                    detail.image_failed.insert(key);
                                }
                            }
                        }
                        render(&ui, &mut s);
                    });
                });
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_detail_play_video(move || {
            if let Some(ui) = weak.upgrade() {
                let (playable, embed, fallback, title) = {
                    let s = state_lock(&state);
                    let Some(detail) = &s.detail else { return; };
                    let fallback = detail_original_url(detail).unwrap_or_default();
                    let video = detail.parsed.video.as_ref();
                    let playable = video.map(|video| video.playable).unwrap_or(false);
                    let embed = video
                        .and_then(|video| video.embed_url.clone())
                        .unwrap_or_else(|| fallback.clone());
                    (playable, embed, fallback, detail.parsed.title.clone())
                };
                if !playable {
                    if fallback.is_empty() {
                        show_toast(&ui, "这个视频没有可用的原页面链接");
                    } else if let Err(error) = platform::open_url(&fallback) {
                        show_toast(&ui, format!("无法打开视频页面：{error}"));
                    }
                    return;
                }
                match platform::play_video(&embed, &fallback, &title) {
                    Ok(()) => {}
                    Err(error) => {
                        if !fallback.is_empty() {
                            match platform::open_url(&fallback) {
                                Ok(()) => show_toast(
                                    &ui,
                                    format!("应用内播放器不可用，已改用浏览器打开（{error}）"),
                                ),
                                Err(open_error) => show_toast(
                                    &ui,
                                    format!("无法打开应用内播放器或浏览器：{error} / {open_error}"),
                                ),
                            }
                        } else {
                            show_toast(&ui, format!("无法打开应用内播放器：{error}"));
                        }
                    }
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_settings_action(move |name, value| {
            if let Some(ui) = weak.upgrade() {
                handle_settings_action(&ui, &state, name.as_str(), value.as_str());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_settings_back(move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state_lock(&state);
                s.settings_page = match s.settings_page {
                    5 | 6 | 7 => 4,
                    _ => 0,
                };
                s.settings_message = None;
                render(&ui, &mut s);
            }
        });
    }
}

pub fn run_app() -> Result<(), slint::PlatformError> {
    let data_dir = platform::data_dir().unwrap_or_else(|| std::env::temp_dir().join("fokus"));
    let state = Arc::new(Mutex::new(State::new(data_dir)));
    let ui = AppWindow::new()?;
    wire_callbacks(&ui, &state);
    {
        let mut s = state_lock(&state);
        let server = s
            .connection
            .as_ref()
            .map(|c| c.base_url.clone())
            .unwrap_or_default();
        ui.set_connect_server(server.into());
        ui.set_connect_token("".into());
        render(&ui, &mut s);
    }
    let connected = {
        let s = state_lock(&state);
        s.client.is_some()
    };
    if connected {
        start_session_load(ui.as_weak(), state.clone(), Scope::All, 1, false, false, false);
    }
    spawn_auto_sync(ui.as_weak(), state.clone());
    let result = ui.run();
    platform::shutdown();
    result
}
