//! HTML content parsing and article presentation helpers.
//!
//! This module turns a Miniflux [`Entry`] (untrusted HTML + metadata) into the
//! structured, display-ready [`ParsedContent`] consumed by the home list and
//! the native detail page. It performs no network or disk I/O and never keeps
//! feed credentials (the model does not even deserialize them).
//!
//! # Public contract
//!
//! * [`parse_entry`] returns the full [`ParsedContent`] for the detail page.
//! * [`home_meta`], [`thumbnail_url`] and [`title_line_count`] are lightweight
//!   helpers for the home list row.
//! * [`published_label`] formats a relative/absolute time label with
//!   `chrono::Local`.
//! * [`ContentKind`] is the six-way classification from D02/D05.
//!
//! ## How the pieces fit together
//!
//! * `title` is never empty: the entry title, else the source label, else the
//!   external URL, else `"未命名文章"`.
//! * `author`, `source`, `published_at_label` and `summary` are empty strings
//!   when unavailable; join them via [`ParsedContent::meta_line`] or
//!   [`home_meta`] so no stray `·` separators appear. `external_url` is
//!   `None` when the entry URL is missing or not a safe `http(s)` URL.
//! * `blocks` is the body in document order. `Image` blocks are also listed in
//!   `images` (same order); `Video` blocks appear where a playable video was
//!   embedded. For `ContentKind::Video` the authoritative video card data is
//!   `video` (see below); skip `Block::Video` in `blocks` when mapping the
//!   primary card so it is not rendered twice.
//! * `images` contains only images found in the body HTML, in order; image
//!   enclosures are covers/thumbnails, not gallery images.
//! * `video` is `Some` only for `ContentKind::Video`. `embed_url` is set only
//!   when playback is possible (a `<video>`/`<source>` source, a known video
//!   `<iframe>`, or a video enclosure); `is_link_only == !playable`.
//!   `source_url` is the best "open the original video page" target and is
//!   `None` whenever `external_url` is `None` (so the "原文链接不可用" state is
//!   consistent across the page). `poster_url` follows the same order as
//!   [`thumbnail_url`]: image enclosure, explicit video/iframe poster, first
//!   body image, then a derived YouTube cover. `duration` is best-effort and
//!   may be `None`.
//! * For `LinkOnly`, `blocks` and `images` are empty and `summary` holds the
//!   excerpt (read-more anchor text is excluded; a leading `摘要：`/`Summary:`
//!   label is stripped). `has_readable_content` is `true` because a summary
//!   exists.
//! * For `Empty`, `blocks`, `images`, `summary` and `video` are empty,
//!   `has_readable_content` is `false`, and `external_url` may still be set so
//!   the empty-state card can offer "去原文看看".
//! * `link_only == (kind == ContentKind::LinkOnly)`; link-only video is
//!   reported through `video.is_link_only`.
//! * Inline `<a>` text is flattened into the surrounding block text (the
//!   Slint detail blocks have no inline-link span model). The resolved URLs
//!   are still exposed in `links` (`LinkRef { text, url }`) for future use.
//!   `javascript:`/`data:`/`mailto:`/relative-without-base links are never
//!   recorded or opened.
//! * `has_readable_content` is the read-marking gate: `false` for `Empty`,
//!   and `false` for a link-only video when nothing is shown besides the
//!   video link itself (no description, no cover, no images). Read marking
//!   itself belongs to the controller; this flag only states whether there is
//!   content to show.
//! * `copyright` is the one-line footer text from the prototype:
//!   `"内容来自 {source}，版权归原作者所有"` (or `"版权归原作者所有"` without a
//!   source).
//!
//! # HTML handling and safety
//!
//! `scraper` (html5ever) parses the HTML; entities are decoded by the parser.
//! Whitespace is collapsed and paragraphs are kept apart: `<p>` blocks and
//! block containers break paragraphs, blank lines in direct block-level text
//! nodes keep plain-text paragraphs apart (single newlines collapse to a
//! space), and `<br><br>` is treated as a paragraph break. Only `http`/`https`
//! URLs are accepted for images, videos, links and the external URL; `data:`,
//! `javascript:`, `blob:`, `file:`, `mailto:` and similar schemes are
//! rejected. Relative and protocol-relative URLs resolve against the entry
//! URL, falling back to the feed's `site_url`/`feed_url`. No HTML is generated
//! or executed and no script/style content survives. Noise tags such as
//! `script`, `style`, `noscript`, `template`, `svg`, `nav`, `aside`, `footer`,
//! `form`, `button`, `audio` and non-video `iframe`s are dropped. Dangerous
//! attributes (`on*`, `style`, ...) are simply never read. `<base href>` is
//! not honoured.
//!
//! Image URL candidates are tried in this order: `data-src`, `data-original`,
//! `data-lazy-src`, `data-actualsrc`, `src`, then the first `data-srcset` /
//! `srcset` candidate. Images with `hidden`, `aria-hidden="true"` or a plain
//! pixel width/height of 2 or less are skipped, as are duplicate URLs (the
//! first occurrence and its caption win). Captions
//! come from an adjacent `<figcaption>` (highest priority), `alt`, `title`, or
//! an `<em>`/`<i>` directly following the image (lowest priority; only used
//! when no built-in caption exists). `<h1>` that repeats the entry title is
//! dropped; other `h1`/`h2` become level 2 and `h3`–`h6` become level 3.
//! `<pre>` text keeps its whitespace and newlines. Nested lists are flattened
//! into the outer list's `items`; blockquotes are flattened to one `Quote`
//! block (paragraphs/code joined with newlines, media kept in order); tables
//! become one paragraph per row with cells joined by `" | "`. `<video>`,
//! `<source>`, known video `<iframe>`s, image/video enclosures and known
//! video-platform links are recognized; unknown iframes (ads, maps, comments)
//! are dropped.
//!
//! Entry `title`, `author`, feed title and the URL fields are treated as plain
//! text (Miniflux already delivers them decoded); only the body HTML goes
//! through the entity-decoding parser. Text is never re-serialized as HTML.
//!
//! # Classification heuristics (D05 is still open; these are the working rules)
//!
//! All "characters" below are non-whitespace Unicode scalar values across
//! text-bearing blocks (headings, paragraphs, quotes, list items, code);
//! image captions are not counted.
//!
//! Order of decisions:
//!
//! 1. **Empty** — no body text, no images and no video signal (and therefore
//!    no summary). Also applies when the only text repeats the title, or when
//!    the only content was a read-more link. `has_readable_content = false`.
//! 2. **Video (playable)** — a playable source exists: `<video>`/`<source>`,
//!    a recognized video `<iframe>`, or a video enclosure. Playable video wins
//!    over galleries and link-only video.
//! 3. **Video (entry URL is video)** — the entry URL itself is a known video
//!    platform page or a direct video file: `Video`, `playable = false`. This
//!    wins over a gallery body so video entries are not misread as galleries.
//! 4. **Gallery** — no playable video, entry URL is not a video; and either
//!    `images >= 3` with at most [`GALLERY_MAX_TEXT_CHARS`] (400) text chars,
//!    or exactly 2 images with at most [`GALLERY_TWO_IMAGE_MAX_TEXT_CHARS`]
//!    (120) text chars; and no quote/list/code/video blocks (short headings
//!    are allowed; heading text counts toward the limit). Image
//!    order and numbering are preserved through `images` / `blocks`.
//! 5. **Video (link-only)** — any video signal without a playable source:
//!    a content anchor to a known video platform or direct video file, a bare
//!    `<video>` tag without a usable source, or a video title marker
//!    (`【视频】`, `视频：`, `Video:`, `短视频 |`, `...（视频）`, ...).
//!    `playable = false`, `is_link_only = true`. Note that this outranks
//!    LinkOnly/Short/Article, so a short post that links a YouTube video is a
//!    link-only Video; a long article that merely contains a video link is
//!    also classified as Video (this is intentionally conservative for the
//!    player/CTA and can be tuned once D05 is decided). Galleries still win
//!    over an inline video link when the entry URL itself is not a video.
//! 6. **LinkOnly** — plain text only (paragraphs; no quote/heading/list/code),
//!    no images/video, at most [`SHORT_MAX_CHARS`] (280) text chars, a
//!    non-empty summary, and at least one "this is an excerpt" cue:
//!    * a read-more anchor (`阅读原文`, `阅读全文`, `查看原文`, `Read more`,
//!      `Continue reading`, ...), a self-link to the entry URL, or a summary
//!      wrapper (`class`/`id` token such as `summary`, `excerpt`, `abstract`,
//!      `teaser`, `digest`);
//!    * a leading `摘要：` / `简介：` / `Summary:` / `Abstract:` label (the
//!      label itself is stripped from `summary`);
//!    * the excerpt ends with `…` / `...`;
//!    * or the implicit teaser shape: exactly one paragraph, at most
//!      [`LINK_ONLY_IMPLICIT_MAX_CHARS`] (150) text chars, and the title is not
//!      repeated in the body.
//!    `external_url` is *not* required for the kind: a summary with a missing
//!    external URL stays `LinkOnly` with `external_url = None` so the detail
//!    page can show "原文链接不可用" (T07). `summary` is the paragraphs joined
//!    with a blank line; `blocks` is cleared.
//! 7. **Short** — no images/video, only paragraphs/quotes, at most
//!    [`SHORT_MAX_CHARS`] (280) text chars. A repeated title is removed from
//!    the start of the first paragraph (ignoring whitespace/punctuation);
//!    an exact-title paragraph, an `<h1>` repeating the title, or a repeated
//!    prefix counts as "title repeated" for the implicit teaser rule above.
//! 8. **Article** — everything else (long text or structured content).
//!
//! Known limitations (D05/D08 remain open): there is no separate summary
//! field in the Miniflux entry, so "a short summary" versus "a short post" is
//! inferred from shape/signals as above. A single-paragraph plain-text post of
//! at most 150 chars without a repeated title is treated as a LinkOnly
//! summary; a multi-paragraph plain-text post is Short. Duration is often
//! absent from RSS; it is read from `duration`/`data-duration`/`itemprop`
//! metadata or a `时长`/video-context `MM:SS` token in the body. Video
//! "playability" only means an embed/source URL was found; actual format
//! support is D08. Audio enclosures and non-video media are ignored. No
//! full-text fetching is performed.

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};
use scraper::{ElementRef, Html, Node};
use url::Url;

use crate::model::Entry;

// ---------------------------------------------------------------------------
// Public types and constants
// ---------------------------------------------------------------------------

/// The six content kinds from D02/D05.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContentKind {
    /// Long-form or structured text.
    #[default]
    Article,
    /// Short plain-text post (title may be repeated in the body).
    Short,
    /// Two or more images with little accompanying text.
    Gallery,
    /// Video, either playable or link-only.
    Video,
    /// Short excerpt that only links to the original page.
    LinkOnly,
    /// Nothing readable to show (no text, no media, no summary).
    Empty,
}

impl ContentKind {
    /// Stable lower-case identifier (`article`, `short`, `gallery`, `video`,
    /// `link_only`, `empty`), handy for logs and tests.
    pub fn as_str(self) -> &'static str {
        match self {
            ContentKind::Article => "article",
            ContentKind::Short => "short",
            ContentKind::Gallery => "gallery",
            ContentKind::Video => "video",
            ContentKind::LinkOnly => "link_only",
            ContentKind::Empty => "empty",
        }
    }
}

/// An image extracted from the body HTML, in document order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageRef {
    /// Resolved `http(s)` URL.
    pub url: String,
    /// Caption from `<figcaption>`, `alt`, `title` or an adjacent `<em>`.
    pub caption: Option<String>,
}

/// Video presentation data. `Some` in `ParsedContent::video` only for
/// [`ContentKind::Video`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VideoRef {
    /// Playable embed/player or direct media URL. `None` for link-only video.
    pub embed_url: Option<String>,
    /// Best page to open for "原视频页面"/"在浏览器观看". `None` when the entry
    /// has no usable external URL.
    pub source_url: Option<String>,
    /// Cover image (image enclosure, explicit poster, first body image, or a
    /// derived YouTube cover).
    pub poster_url: Option<String>,
    /// Formatted duration such as `08:36`; `None` when unknown.
    pub duration: Option<String>,
    /// `true` only when `embed_url` is present.
    pub playable: bool,
    /// `true` when no playable source exists (`!playable`).
    pub is_link_only: bool,
}

/// A display block in the detail page body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Sub-heading. `level` is 2 (large) or 3 (small); content `h1`/`h2` map
    /// to 2, `h3`–`h6` map to 3.
    Heading { level: u8, text: String },
    /// A paragraph of plain text (inline links flattened to text).
    Paragraph { text: String },
    /// A blockquote flattened to text (multiple paragraphs joined by `\n`).
    Quote { text: String },
    /// Ordered or unordered list, nested lists flattened into `items`.
    List { ordered: bool, items: Vec<String> },
    /// A `<pre>` code block; whitespace/newlines are preserved.
    Code { text: String },
    /// A body image. Also present in `ParsedContent::images`.
    Image { url: String, caption: Option<String> },
    /// A playable video embedded in the body. For `ContentKind::Video`, the
    /// `ParsedContent::video` card is authoritative; skip this block when
    /// mapping that card.
    Video {
        url: String,
        poster: Option<String>,
        playable: bool,
    },
}

/// An inline link found in readable text. Link text is flattened into the
/// surrounding block; this list keeps the resolved URL available.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinkRef {
    pub text: String,
    pub url: String,
}

/// Everything the home list and detail page need from one entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedContent {
    pub kind: ContentKind,
    /// Never empty; falls back to source, external URL, then `"未命名文章"`.
    pub title: String,
    /// Cleaned author; empty when unavailable.
    pub author: String,
    /// Cleaned feed title (or site host fallback); empty when unavailable.
    pub source: String,
    /// `刚刚` / `N 分钟前` / `N 小时前` / `昨天` / `M月D日` / `YYYY年M月D日`;
    /// empty when no usable timestamp exists.
    pub published_at_label: String,
    /// Excerpt; non-empty only for `LinkOnly`.
    pub summary: String,
    /// Ordered body blocks (see the module docs for the UI contract).
    pub blocks: Vec<Block>,
    /// Body images in order (same order as `Image` blocks).
    pub images: Vec<ImageRef>,
    /// Primary video data; `Some` only for `ContentKind::Video`.
    pub video: Option<VideoRef>,
    /// Safe `http(s)` original entry URL, or `None`.
    pub external_url: Option<String>,
    /// Footer copyright line, e.g. `内容来自 少数派，版权归原作者所有`.
    pub copyright: String,
    /// Resolved inline links found in readable text (read-more CTAs excluded).
    pub links: Vec<LinkRef>,
    /// Whether there is content worth showing / marking as read. `false` for
    /// `Empty` and for a link-only video with no description, cover or image.
    pub has_readable_content: bool,
    /// `true` exactly when `kind == ContentKind::LinkOnly`.
    pub link_only: bool,
}

impl ParsedContent {
    /// `source · author · time`, omitting missing items and separators. This
    /// is the detail header meta line; [`home_meta`] builds the same line from
    /// an entry without parsing the body.
    pub fn meta_line(&self) -> String {
        join_meta_parts([
            self.source.as_str(),
            self.author.as_str(),
            self.published_at_label.as_str(),
        ])
    }
}

/// Maximum non-whitespace text characters for `Short` and `LinkOnly`.
pub const SHORT_MAX_CHARS: usize = 280;
/// Maximum characters for the implicit (single-paragraph) `LinkOnly` teaser.
pub const LINK_ONLY_IMPLICIT_MAX_CHARS: usize = 150;
/// Minimum body images for a `Gallery` with up to 400 text chars.
pub const GALLERY_MIN_IMAGES: usize = 3;
/// Maximum text characters for a 3+ image gallery.
pub const GALLERY_MAX_TEXT_CHARS: usize = 400;
/// Minimum body images for a small `Gallery` (2 images, up to 120 chars).
pub const GALLERY_TWO_IMAGE_MIN_IMAGES: usize = 2;
/// Maximum text characters for a 2-image gallery.
pub const GALLERY_TWO_IMAGE_MAX_TEXT_CHARS: usize = 120;
/// Minimum normalized title length before a repeated title prefix is stripped.
pub const MIN_TITLE_DEDUPE_CHARS: usize = 3;

const TITLE_EM100_NO_THUMB: i32 = 1800;
const TITLE_EM100_WITH_THUMB: i32 = 1200;
const MAX_EMBED_CAPTION_CHARS: usize = 120;
const DEFAULT_TITLE: &str = "未命名文章";

// ---------------------------------------------------------------------------
// Entry-level helpers
// ---------------------------------------------------------------------------

/// Build the home-list meta line: `来源 · 作者 · 相对时间`, with missing items
/// removed together with their separators. Never leaves a stray `·`.
pub fn home_meta(entry: &Entry, now: DateTime<Local>) -> String {
    let source = source_label(entry);
    let author = clean_plain(&entry.author);
    let time = published_label(entry, now);
    join_meta_parts([source.as_str(), author.as_str(), time.as_str()])
}

/// Format `published_at` (falling back to `created_at`) relative to `now`:
///
/// * `< 1 min` (including future timestamps) → `刚刚`
/// * `< 60 min` → `N 分钟前`
/// * `< 24 h` → `N 小时前`
/// * at least 24 h and the previous local calendar day → `昨天`
/// * otherwise local date: `M月D日` in the current year, else
///   `YYYY年M月D日`.
///
/// Returns an empty string when no timestamp can be parsed; callers omit it
/// from meta lines. Only RFC 3339, RFC 2822, `YYYY-MM-DD HH:MM:SS`,
/// `YYYY-MM-DDTHH:MM:SS` and `YYYY-MM-DD` are recognized (Miniflux emits
/// RFC 3339). Naive timestamps are interpreted in the local timezone.
pub fn published_label(entry: &Entry, now: DateTime<Local>) -> String {
    let Some(published) = published_time(entry) else {
        return String::new();
    };
    let diff = now.signed_duration_since(published);
    if diff.num_seconds() < 60 {
        return "刚刚".to_string();
    }
    if diff.num_minutes() < 60 {
        return format!("{} 分钟前", diff.num_minutes());
    }
    if diff.num_hours() < 24 {
        return format!("{} 小时前", diff.num_hours());
    }
    let day_diff = now
        .date_naive()
        .signed_duration_since(published.date_naive())
        .num_days();
    if day_diff == 1 {
        return "昨天".to_string();
    }
    if published.year() == now.year() {
        format!("{}月{}日", published.month(), published.day())
    } else {
        format!(
            "{}年{}月{}日",
            published.year(),
            published.month(),
            published.day()
        )
    }
}

/// Choose a small list thumbnail: image enclosure first, then the first body
/// image, then a video cover (explicit `<video poster>`/iframe `data-poster`,
/// or a derived YouTube cover). Non-image enclosures (audio/video/PDF) are
/// ignored and never used as a thumbnail. Returns `None` when nothing suitable
/// exists.
pub fn thumbnail_url(entry: &Entry) -> Option<String> {
    let base = document_base_url(entry);
    if let Some(url) = image_enclosure_url(entry, base.as_ref()) {
        return Some(url);
    }
    let external = external_url(entry);
    let entry_video = external
        .as_deref()
        .and_then(|s| Url::parse(s).ok())
        .and_then(|u| classify_video_url(&u));
    let document = Html::parse_document(&entry.content);
    let mut scan = ThumbScan {
        poster: None,
        image: None,
        youtube_id: entry_video.as_ref().and_then(|info| info.youtube_id.clone()),
    };
    scan_thumbnail_element(document.root_element(), base.as_ref(), &mut scan);
    scan.poster
        .or(scan.image)
        .or_else(|| scan.youtube_id.as_deref().map(youtube_cover_url))
}

/// Roughly estimate how many lines a home-list title occupies: always 1 or 2.
///
/// The home row uses a 17 px title; with a right-hand thumbnail the title
/// column is about 230 px at the 394 dp design width (~13.5 em), without one
/// about 354 px (~20.8 em). A little margin is kept for narrower phones and
/// font differences, so the capacities are 12 em and 18 em. CJK/full-width
/// characters count as 1 em; ASCII and other scripts are estimated narrower.
/// The estimate is deliberately conservative: it may reserve two lines where
/// one would fit, but should not under-reserve and clip a title.
pub fn title_line_count(title: &str, has_thumb: bool) -> i32 {
    let clean = clean_plain(title);
    if clean.is_empty() {
        return 1;
    }
    let width = estimated_em100(&clean);
    let capacity = if has_thumb {
        TITLE_EM100_WITH_THUMB
    } else {
        TITLE_EM100_NO_THUMB
    };
    if width <= capacity { 1 } else { 2 }
}

/// Estimated title width in hundredths of an em.
fn estimated_em100(text: &str) -> i32 {
    text.chars().map(char_em100).sum()
}

fn char_em100(ch: char) -> i32 {
    if ch.is_ascii() {
        return match ch {
            ' ' => 30,
            'a'..='z' => 55,
            'A'..='Z' => 66,
            '0'..='9' => 58,
            '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 34,
            _ => 40,
        };
    }
    let code = ch as u32;
    let wide = (0x2E80..=0xA4CF).contains(&code)
        || (0xAC00..=0xD7A3).contains(&code)
        || (0xF900..=0xFAFF).contains(&code)
        || (0xFE30..=0xFE4F).contains(&code)
        || (0xFF00..=0xFF60).contains(&code)
        || (0xFFE0..=0xFFE6).contains(&code)
        || (0x1F300..=0x1FAFF).contains(&code)
        || (0x20000..=0x3FFFD).contains(&code);
    if wide { 100 } else { 62 }
}

/// Parse one entry into structured, display-ready content.
///
/// Never panics or fails: malformed HTML is handled by html5web's tolerant
/// parser, and missing/unsafe fields are dropped or replaced with safe
/// fallbacks. See the module docs for the classification rules.
pub fn parse_entry(entry: &Entry, now: DateTime<Local>) -> ParsedContent {
    let source = source_label(entry);
    let author = clean_plain(&entry.author);
    let published_at_label = published_label(entry, now);
    let external_url = external_url(entry);
    let base = document_base_url(entry);
    let title = {
        let raw = clean_plain(&entry.title);
        if !raw.is_empty() {
            raw
        } else if !source.is_empty() {
            source.clone()
        } else if let Some(url) = &external_url {
            url.clone()
        } else {
            DEFAULT_TITLE.to_string()
        }
    };
    let title_norm = normalize_for_compare(&title);
    let copyright = if source.is_empty() {
        "版权归原作者所有".to_string()
    } else {
        format!("内容来自 {source}，版权归原作者所有")
    };
    let image_enclosure = image_enclosure_url(entry, base.as_ref());
    let video_enclosure = video_enclosure_url(entry, base.as_ref());
    let entry_video = external_url
        .as_deref()
        .and_then(|s| Url::parse(s).ok())
        .and_then(|u| classify_video_url(&u));
    let entry_video_file = external_url
        .as_deref()
        .and_then(|s| Url::parse(s).ok())
        .is_some_and(|u| looks_like_video_file(&u));
    let title_hint = title_suggests_video(&title);

    let document = Html::parse_document(&entry.content);
    let document_duration = scan_document_duration(&document);
    let mut shared = Shared {
        base,
        external_url: external_url.clone(),
        title_norm: title_norm.clone(),
        image_enclosure,
        video_enclosure,
        entry_video,
        entry_video_file,
        images: Vec::new(),
        links: Vec::new(),
        signals: Signals::default(),
        video: VideoState::default(),
    };
    if let Some(info) = &shared.entry_video {
        if shared.video.youtube_id.is_none() {
            shared.video.youtube_id = info.youtube_id.clone();
        }
    }
    let raw_blocks = {
        let mut walker = Walker::new(&mut shared);
        walker.walk_element(document.root_element());
        walker.finish()
    };
    if shared.video.duration.is_none() {
        shared.video.duration = document_duration;
    }

    let playable = shared.video.playable.is_some() || shared.video_enclosure.is_some();
    let entry_url_video = shared.entry_video.is_some() || shared.entry_video_file;
    let link_signal = entry_url_video
        || shared.video.anchor_link.is_some()
        || shared.video.video_tag_seen
        || title_hint;
    let presence = VideoPresence {
        playable,
        entry_url_video,
        link_signal,
    };
    let classified = classify_content(
        raw_blocks,
        shared.images.len(),
        presence,
        &shared.signals,
        &title_norm,
    );

    let kind = classified.kind;
    let summary = classified.summary;
    let blocks = classified.blocks;
    let link_only = classified.link_only;
    let video = if kind == ContentKind::Video {
        Some(build_video_ref(&shared, &external_url, &blocks))
    } else {
        None
    };
    let has_readable_content = match kind {
        ContentKind::Empty => false,
        ContentKind::LinkOnly => !summary.is_empty(),
        ContentKind::Video => {
            let is_playable = video.as_ref().is_some_and(|v| v.playable);
            let has_cover = video
                .as_ref()
                .and_then(|v| v.poster_url.as_ref())
                .is_some();
            is_playable || has_cover || !blocks.is_empty()
        }
        ContentKind::Article | ContentKind::Short | ContentKind::Gallery => true,
    };

    ParsedContent {
        kind,
        title,
        author,
        source,
        published_at_label,
        summary,
        blocks,
        images: shared.images,
        video,
        external_url,
        copyright,
        links: shared.links,
        has_readable_content,
        link_only,
    }
}

// ---------------------------------------------------------------------------
// Metadata helpers (source / time / URLs)
// ---------------------------------------------------------------------------

fn source_label(entry: &Entry) -> String {
    if let Some(feed) = &entry.feed {
        let title = clean_plain(&feed.title);
        if !title.is_empty() {
            return title;
        }
        for raw in [feed.site_url.as_str(), feed.feed_url.as_str()] {
            if let Some(host) = host_label(raw) {
                return host;
            }
        }
    }
    String::new()
}

fn host_label(raw: &str) -> Option<String> {
    let parsed = parse_absolute_http_url(raw).or_else(|| Url::parse(raw.trim()).ok())?;
    let host = parsed.host_str()?.trim_start_matches("www.").to_string();
    if host.is_empty() { None } else { Some(host) }
}

fn join_meta_parts(parts: [&str; 3]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in parts {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            out.push(trimmed);
        }
    }
    out.join(" · ")
}

fn published_time(entry: &Entry) -> Option<DateTime<Local>> {
    for raw in [entry.published_at.as_str(), entry.created_at.as_str()] {
        if let Some(time) = parse_time_string(raw) {
            return Some(time);
        }
    }
    None
}

fn parse_time_string(raw: &str) -> Option<DateTime<Local>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Local));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(s) {
        return Some(dt.with_timezone(&Local));
    }
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, format) {
            return Local.from_local_datetime(&naive).earliest();
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let naive = date.and_hms_opt(0, 0, 0)?;
        return Local.from_local_datetime(&naive).earliest();
    }
    None
}

fn feed_base_url(entry: &Entry) -> Option<Url> {
    let feed = entry.feed.as_ref()?;
    parse_absolute_http_url(&feed.site_url).or_else(|| parse_absolute_http_url(&feed.feed_url))
}

/// Absolute `http(s)` URL of the entry's original page, or `None`.
fn external_url(entry: &Entry) -> Option<String> {
    if let Some(url) = parse_absolute_http_url(&entry.url) {
        return Some(url.to_string());
    }
    let raw = entry.url.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    let feed_base = feed_base_url(entry);
    resolve_http_url(raw, feed_base.as_ref())
}

/// Base URL used to resolve relative URLs inside the body HTML.
fn document_base_url(entry: &Entry) -> Option<Url> {
    if let Some(url) = parse_absolute_http_url(&entry.url) {
        return Some(url);
    }
    let feed_base = feed_base_url(entry);
    if let Some(ext) = external_url(entry).and_then(|s| Url::parse(&s).ok()) {
        return Some(ext);
    }
    feed_base
}

fn is_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|h| !h.is_empty())
}

/// Parse an absolute URL (or a scheme-less `example.com/path`). Unsafe schemes
/// and protocol-relative URLs return `None`.
fn parse_absolute_http_url(raw: &str) -> Option<Url> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with("//") {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let url = Url::parse(s).ok()?;
        return is_http_url(&url).then_some(url);
    }
    if s.contains("://") || s.contains(':') {
        return None;
    }
    let first = s.split(['/', '?', '#']).next().unwrap_or("");
    if first.contains('.') && !first.contains(' ') && !first.contains('@') {
        let url = Url::parse(&format!("https://{s}")).ok()?;
        return is_http_url(&url).then_some(url);
    }
    None
}

/// Resolve `raw` against `base`, accepting only `http`/`https` results.
/// `data:`, `javascript:`, `blob:`, `mailto:`, `tel:` and other schemes are
/// rejected; fragment-only values are rejected; protocol-relative URLs use the
/// base scheme or `https`; relative values without a base are dropped.
fn resolve_http_url(raw: &str, base: Option<&Url>) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    if let Ok(url) = Url::parse(s) {
        return is_http_url(&url).then(|| url.to_string());
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http:") || lower.starts_with("https:") || s.contains("://") {
        return None;
    }
    if s.starts_with("//") {
        if let Some(b) = base {
            if let Ok(url) = b.join(s) {
                if is_http_url(&url) {
                    return Some(url.to_string());
                }
            }
        }
        let url = Url::parse(&format!("https:{s}")).ok()?;
        return is_http_url(&url).then(|| url.to_string());
    }
    let b = base?;
    let url = b.join(s).ok()?;
    is_http_url(&url).then(|| url.to_string())
}

fn is_same_document(url: &Url, external_url: Option<&str>) -> bool {
    let Some(ext) = external_url else {
        return false;
    };
    let Ok(ext_url) = Url::parse(ext) else {
        return false;
    };
    document_key(url) == document_key(&ext_url)
}

fn document_key(url: &Url) -> String {
    let mut u = url.clone();
    u.set_fragment(None);
    let path = u.path().trim_end_matches('/').to_string();
    let mut key = format!("{}://{}", u.scheme(), u.host_str().unwrap_or(""));
    if let Some(port) = u.port() {
        key.push_str(&format!(":{port}"));
    }
    key.push_str(&path);
    if let Some(query) = u.query() {
        key.push('?');
        key.push_str(query);
    }
    key
}

/// Enclosure URL when the enclosure is an image (by MIME type, or by image
/// extension when the MIME type is missing/generic). Non-image enclosures are
/// ignored.
fn image_enclosure_url(entry: &Entry, base: Option<&Url>) -> Option<String> {
    let enclosure = entry.enclosure.as_ref()?;
    let mime = enclosure.mime_type.trim().to_ascii_lowercase();
    let image_mime = mime.starts_with("image/");
    let generic = mime.is_empty()
        || mime == "application/octet-stream"
        || mime == "binary/octet-stream";
    if !image_mime && !generic {
        return None;
    }
    let url = resolve_http_url(&enclosure.url, base)?;
    let parsed = Url::parse(&url).ok()?;
    if image_mime || looks_like_image_file(&parsed) {
        Some(url)
    } else {
        None
    }
}

/// Enclosure URL when the enclosure is a playable video (video MIME type, or a
/// video extension for a generic/missing MIME type). Audio and other
/// non-video enclosures are ignored.
fn video_enclosure_url(entry: &Entry, base: Option<&Url>) -> Option<String> {
    let enclosure = entry.enclosure.as_ref()?;
    let mime = enclosure.mime_type.trim().to_ascii_lowercase();
    let url = resolve_http_url(&enclosure.url, base)?;
    let parsed = Url::parse(&url).ok()?;
    let video_mime = mime.starts_with("video/");
    let generic = mime.is_empty()
        || mime == "application/octet-stream"
        || mime == "binary/octet-stream";
    let mpegurl = mime.contains("mpegurl");
    let by_ext = looks_like_video_file(&parsed);
    if video_mime || ((generic || mpegurl) && by_ext) {
        Some(url)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Text utilities
// ---------------------------------------------------------------------------

fn collapse_ws(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_ignorable_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(ch);
    }
    out
}

fn clean_plain(raw: &str) -> String {
    collapse_ws(raw)
}

fn is_ignorable_char(ch: char) -> bool {
    matches!(ch, '\u{200B}' | '\u{FEFF}' | '\u{00AD}' | '\u{2060}')
}

fn visible_char_count(s: &str) -> usize {
    s.chars()
        .filter(|c| !c.is_whitespace() && !is_ignorable_char(*c))
        .count()
}

/// Lowercase alphanumerics only: used for title duplicate comparisons and
/// `<h1>` matching (ignores whitespace and punctuation).
fn normalize_for_compare(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

// ---------------------------------------------------------------------------
// HTML parsing internals
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Signals {
    read_more: bool,
    self_link: bool,
    summary_wrapper: bool,
    h1_title_duplicate: bool,
}

#[derive(Default)]
struct VideoState {
    playable: Option<PlayableMedia>,
    /// First content anchor pointing at a known video page or direct video file.
    anchor_link: Option<String>,
    /// YouTube id seen in the entry URL, an embed, or a video link.
    youtube_id: Option<String>,
    /// Explicit `<video poster>` / `<iframe data-poster>` (not the enclosure).
    poster: Option<String>,
    duration: Option<String>,
    video_tag_seen: bool,
}

impl VideoState {
    fn note_link(&mut self, page: String, youtube_id: Option<String>) {
        if self.anchor_link.is_none() {
            self.anchor_link = Some(page);
        }
        if self.youtube_id.is_none() {
            self.youtube_id = youtube_id;
        }
    }

    fn note_playable(&mut self, media: PlayableMedia) {
        if self.youtube_id.is_none() {
            self.youtube_id = media.youtube_id.clone();
        }
        if self.poster.is_none() {
            self.poster = media.poster.clone();
        }
        if self.duration.is_none() {
            self.duration = media.duration.clone();
        }
        if self.playable.is_none() {
            self.playable = Some(media);
        }
    }

    fn note_poster(&mut self, poster: String) {
        if self.poster.is_none() {
            self.poster = Some(poster);
        }
    }

    fn note_duration(&mut self, duration: String) {
        if self.duration.is_none() {
            self.duration = Some(duration);
        }
    }
}

struct PlayableMedia {
    embed_url: String,
    poster: Option<String>,
    duration: Option<String>,
    source_page: Option<String>,
    youtube_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoPlatform {
    YouTube,
    Bilibili,
    Vimeo,
    Other,
}

#[derive(Clone, Debug)]
struct VideoPlatformInfo {
    #[allow(dead_code)]
    platform: VideoPlatform,
    embed_url: Option<String>,
    page_url: Option<String>,
    youtube_id: Option<String>,
}

struct Shared {
    base: Option<Url>,
    external_url: Option<String>,
    title_norm: String,
    image_enclosure: Option<String>,
    video_enclosure: Option<String>,
    entry_video: Option<VideoPlatformInfo>,
    entry_video_file: bool,
    images: Vec<ImageRef>,
    links: Vec<LinkRef>,
    signals: Signals,
    video: VideoState,
}

impl Shared {
    fn push_link(&mut self, text: &str, url: &str) {
        if self
            .links
            .iter()
            .any(|link| link.url == url && link.text == text)
        {
            return;
        }
        self.links.push(LinkRef {
            text: text.to_string(),
            url: url.to_string(),
        });
    }
}

struct Walker<'a> {
    shared: &'a mut Shared,
    out: Vec<Block>,
    text_buf: String,
    suppress_text: bool,
}

impl<'a> Walker<'a> {
    fn new(shared: &'a mut Shared) -> Self {
        Self {
            shared,
            out: Vec::new(),
            text_buf: String::new(),
            suppress_text: false,
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush_paragraph();
        self.out
    }

    fn flush_paragraph(&mut self) {
        let text = self.text_buf.trim().to_string();
        self.text_buf.clear();
        if !text.is_empty() {
            self.out.push(Block::Paragraph { text });
        }
    }

    fn push_text(&mut self, raw: &str) {
        if self.suppress_text {
            return;
        }
        let mut pending_space = false;
        for ch in raw.chars() {
            if is_ignorable_char(ch) {
                continue;
            }
            if ch.is_whitespace() {
                pending_space = true;
                continue;
            }
            if pending_space {
                if !self.text_buf.is_empty() && !self.text_buf.ends_with(' ') {
                    self.text_buf.push(' ');
                }
                pending_space = false;
            }
            self.text_buf.push(ch);
        }
        if pending_space && !self.text_buf.is_empty() && !self.text_buf.ends_with(' ') {
            self.text_buf.push(' ');
        }
    }

    fn walk_children(&mut self, el: ElementRef<'_>) {
        let split_plain_text = is_block_text_parent(el.value().name());
        for child in el.children() {
            match child.value() {
                Node::Text(text) => self.push_text_node(&text.text, split_plain_text),
                Node::Element(_) => {
                    if let Some(child_el) = ElementRef::wrap(child) {
                        self.walk_element(child_el);
                    }
                }
                _ => {}
            }
        }
    }

    /// Append a text node. Plain-text content (no `<p>` tags at all) keeps its
    /// paragraphs by treating blank lines in block-level text nodes as
    /// paragraph breaks; single newlines are still collapsed to a space.
    fn push_text_node(&mut self, raw: &str, split_paragraphs: bool) {
        if self.suppress_text {
            return;
        }
        if !split_paragraphs {
            self.push_text(raw);
            return;
        }
        let chunks = split_blank_line_chunks(raw);
        if chunks.len() <= 1 {
            self.push_text(raw);
            return;
        }
        for (index, chunk) in chunks.iter().enumerate() {
            if index > 0 {
                self.flush_paragraph();
            }
            self.push_text(chunk);
        }
    }

    fn walk_element(&mut self, el: ElementRef<'_>) {
        let tag = el.value().name();
        if is_dropped_tag(tag) {
            return;
        }
        if has_summary_marker(el) {
            self.shared.signals.summary_wrapper = true;
        }
        match tag {
            "a" => self.handle_anchor(el),
            "img" => self.handle_img(el),
            "video" => self.handle_video(el),
            "iframe" => self.handle_iframe(el),
            "figcaption" => self.handle_figcaption(el),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.handle_heading(el, tag),
            "blockquote" => self.handle_quote(el),
            "ul" => self.handle_list(el, false),
            "ol" => self.handle_list(el, true),
            "pre" => self.handle_pre(el),
            "table" => self.handle_table(el),
            "br" => {
                if self.suppress_text {
                    return;
                }
                if previous_non_whitespace_sibling_is_br(el) {
                    // `<br><br>` is the classic plain-HTML paragraph break.
                    self.flush_paragraph();
                } else {
                    self.push_text(" ");
                }
            }
            "hr" => self.flush_paragraph(),
            "em" | "i" => {
                if !self.try_attach_em_caption(el) {
                    self.walk_children(el);
                }
            }
            "p" | "div" | "section" | "article" | "main" | "header" | "address" | "center"
            | "figure" | "details" | "summary" | "dl" | "dt" | "dd" | "fieldset" | "legend"
            | "hgroup" | "search" | "html" | "body" | "li" | "caption" | "tr" | "td" | "th" => {
                self.flush_paragraph();
                self.walk_children(el);
                self.flush_paragraph();
            }
            _ => self.walk_children(el),
        }
    }

    fn handle_anchor(&mut self, el: ElementRef<'_>) {
        let href = el.value().attr("href").map(str::trim).unwrap_or("");
        let resolved = if href.is_empty() || href.starts_with('#') {
            None
        } else {
            resolve_http_url(href, self.shared.base.as_ref())
        };
        let anchor_text = inline_text(el);
        let is_read_more = resolved.is_some() && is_read_more_label(&anchor_text);
        if let Some(url_string) = &resolved {
            if let Ok(url) = Url::parse(url_string) {
                if is_same_document(&url, self.shared.external_url.as_deref()) {
                    self.shared.signals.self_link = true;
                }
                if let Some(info) = classify_video_url(&url) {
                    let page = info.page_url.clone().unwrap_or_else(|| url_string.clone());
                    self.shared.video.note_link(page, info.youtube_id.clone());
                } else if looks_like_video_file(&url) {
                    self.shared.video.note_link(url_string.clone(), None);
                }
            }
            if is_read_more {
                self.shared.signals.read_more = true;
            } else if !self.suppress_text {
                let text = anchor_text.trim();
                if !text.is_empty() {
                    self.shared.push_link(text, url_string);
                }
            }
        }
        if is_read_more {
            let previous = self.suppress_text;
            self.suppress_text = true;
            self.walk_children(el);
            self.suppress_text = previous;
        } else {
            self.walk_children(el);
        }
    }

    fn handle_img(&mut self, el: ElementRef<'_>) {
        if is_hidden_or_tiny_image(el) {
            return;
        }
        let Some(url) = extract_img_url(el, self.shared.base.as_ref()) else {
            return;
        };
        self.flush_paragraph();
        if self.shared.images.iter().any(|image| image.url == url) {
            return;
        }
        let caption = image_caption(el);
        self.shared.images.push(ImageRef {
            url: url.clone(),
            caption: caption.clone(),
        });
        self.out.push(Block::Image { url, caption });
    }

    fn handle_video(&mut self, el: ElementRef<'_>) {
        self.flush_paragraph();
        self.shared.video.video_tag_seen = true;
        let poster = first_attr_resolved(el, &["poster", "data-poster"], self.shared.base.as_ref());
        if let Some(poster) = &poster {
            self.shared.video.note_poster(poster.clone());
        }
        let duration = duration_from_element(el);
        if let Some(duration) = &duration {
            self.shared.video.note_duration(duration.clone());
        }
        // Fallback links inside <video> (e.g. "download/watch" anchors).
        let mut anchors = Vec::new();
        collect_descendants_named(el, "a", &mut anchors);
        for anchor in anchors {
            let Some(href) = anchor.value().attr("href") else {
                continue;
            };
            let Some(url_string) = resolve_http_url(href, self.shared.base.as_ref()) else {
                continue;
            };
            if let Ok(url) = Url::parse(&url_string) {
                if let Some(info) = classify_video_url(&url) {
                    let page = info.page_url.clone().unwrap_or(url_string);
                    self.shared.video.note_link(page, info.youtube_id);
                } else if looks_like_video_file(&url) {
                    self.shared.video.note_link(url_string, None);
                }
            }
        }

        let mut chosen: Option<String> = None;
        for attr in ["src", "data-src", "data-video-src"] {
            if let Some(value) = el.value().attr(attr) {
                if let Some(url) = resolve_http_url(value, self.shared.base.as_ref()) {
                    chosen = Some(url);
                    break;
                }
            }
        }
        if chosen.is_none() {
            let mut sources = Vec::new();
            collect_descendants_named(el, "source", &mut sources);
            let mut first_any: Option<String> = None;
            for source in sources {
                let Some(url) = source
                    .value()
                    .attr("src")
                    .and_then(|value| resolve_http_url(value, self.shared.base.as_ref()))
                else {
                    continue;
                };
                let mime = source
                    .value()
                    .attr("type")
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if mime.starts_with("video/") {
                    chosen = Some(url);
                    break;
                }
                if first_any.is_none() {
                    first_any = Some(url);
                }
            }
            if chosen.is_none() {
                chosen = first_any;
            }
        }
        let Some(src_url) = chosen else {
            return;
        };
        let platform = Url::parse(&src_url)
            .ok()
            .and_then(|url| classify_video_url(&url));
        let (source_page, youtube_id) = match platform {
            Some(info) => (info.page_url.clone(), info.youtube_id),
            None => (None, None),
        };
        self.shared.video.note_playable(PlayableMedia {
            embed_url: src_url.clone(),
            poster: poster.clone(),
            duration,
            source_page,
            youtube_id,
        });
        self.out.push(Block::Video {
            url: src_url,
            poster,
            playable: true,
        });
    }

    fn handle_iframe(&mut self, el: ElementRef<'_>) {
        self.flush_paragraph();
        let Some(raw) = ["src", "data-src", "data-lazy-src", "data-original"]
            .iter()
            .find_map(|attr| el.value().attr(attr))
        else {
            return;
        };
        let Some(resolved) = resolve_http_url(raw, self.shared.base.as_ref()) else {
            return;
        };
        let Ok(parsed) = Url::parse(&resolved) else {
            return;
        };
        // Unknown iframes (ads, maps, comment widgets) are noise and dropped.
        let Some(info) = classify_video_url(&parsed) else {
            return;
        };
        let embed_url = info
            .embed_url
            .clone()
            .unwrap_or_else(|| resolved.clone());
        let poster = first_attr_resolved(el, &["poster", "data-poster"], self.shared.base.as_ref());
        if let Some(poster) = &poster {
            self.shared.video.note_poster(poster.clone());
        }
        let duration = duration_from_element(el);
        if let Some(duration) = &duration {
            self.shared.video.note_duration(duration.clone());
        }
        self.shared.video.note_playable(PlayableMedia {
            embed_url: embed_url.clone(),
            poster: poster.clone(),
            duration,
            source_page: info.page_url.clone(),
            youtube_id: info.youtube_id.clone(),
        });
        self.out.push(Block::Video {
            url: embed_url,
            poster,
            playable: true,
        });
    }

    fn handle_heading(&mut self, el: ElementRef<'_>, tag: &str) {
        self.flush_paragraph();
        let text = inline_text(el);
        if text.is_empty() {
            return;
        }
        if tag == "h1"
            && !self.shared.title_norm.is_empty()
            && normalize_for_compare(&text) == self.shared.title_norm
        {
            self.shared.signals.h1_title_duplicate = true;
            return;
        }
        let level = match tag {
            "h1" | "h2" => 2,
            _ => 3,
        };
        self.out.push(Block::Heading { level, text });
    }

    fn handle_quote(&mut self, el: ElementRef<'_>) {
        self.flush_paragraph();
        let sub_blocks = {
            let mut sub = Walker::new(&mut *self.shared);
            sub.walk_children(el);
            sub.finish()
        };
        let mut quote_text = String::new();
        for block in sub_blocks {
            match block {
                Block::Image { .. } | Block::Video { .. } => {
                    if !quote_text.is_empty() {
                        self.out.push(Block::Quote {
                            text: std::mem::take(&mut quote_text),
                        });
                    }
                    self.out.push(block);
                }
                Block::List { items, .. } => {
                    for item in items {
                        push_piece(&mut quote_text, &item);
                    }
                }
                Block::Heading { text, .. }
                | Block::Paragraph { text }
                | Block::Quote { text }
                | Block::Code { text } => push_piece(&mut quote_text, &text),
            }
        }
        if !quote_text.is_empty() {
            self.out.push(Block::Quote { text: quote_text });
        }
    }

    fn handle_list(&mut self, el: ElementRef<'_>, ordered: bool) {
        self.flush_paragraph();
        let mut items: Vec<String> = Vec::new();
        let mut media: Vec<Block> = Vec::new();
        self.collect_list_items(el, &mut items, &mut media);
        if !items.is_empty() {
            self.out.push(Block::List { ordered, items });
        }
        self.out.extend(media);
    }

    fn collect_list_items(
        &mut self,
        list: ElementRef<'_>,
        items: &mut Vec<String>,
        media: &mut Vec<Block>,
    ) {
        for child in list.children() {
            let Some(child_el) = ElementRef::wrap(child) else {
                continue;
            };
            match child_el.value().name() {
                "li" => {
                    let sub_blocks = {
                        let mut sub = Walker::new(&mut *self.shared);
                        sub.walk_children(child_el);
                        sub.finish()
                    };
                    let mut parts: Vec<String> = Vec::new();
                    let mut nested_items: Vec<String> = Vec::new();
                    for block in sub_blocks {
                        match block {
                            Block::List { items: nested, .. } => nested_items.extend(nested),
                            Block::Image { .. } | Block::Video { .. } => media.push(block),
                            Block::Heading { text, .. }
                            | Block::Paragraph { text }
                            | Block::Quote { text }
                            | Block::Code { text } => {
                                let text = text.trim();
                                if !text.is_empty() {
                                    parts.push(text.to_string());
                                }
                            }
                        }
                    }
                    let text = parts.join(" ");
                    if !text.is_empty() {
                        items.push(text);
                    }
                    items.extend(nested_items);
                }
                "ul" | "ol" => self.collect_list_items(child_el, items, media),
                _ => {}
            }
        }
    }

    fn handle_pre(&mut self, el: ElementRef<'_>) {
        self.flush_paragraph();
        let mut raw = String::new();
        collect_pre_text(el, &mut raw);
        let text = normalize_code_text(&raw);
        if !text.is_empty() {
            self.out.push(Block::Code { text });
        }
    }

    fn handle_table(&mut self, table: ElementRef<'_>) {
        self.flush_paragraph();
        let mut rows: Vec<String> = Vec::new();
        let mut media: Vec<Block> = Vec::new();
        for child in table.children() {
            if let Some(child_el) = ElementRef::wrap(child) {
                if child_el.value().name() == "caption" {
                    let blocks = {
                        let mut sub = Walker::new(&mut *self.shared);
                        sub.walk_children(child_el);
                        sub.finish()
                    };
                    let text = join_block_texts(&blocks);
                    if !text.is_empty() {
                        rows.push(text);
                    }
                    collect_media(blocks, &mut media);
                }
            }
        }
        let mut trs = Vec::new();
        collect_table_rows(table, &mut trs);
        for tr in trs {
            let mut cells: Vec<String> = Vec::new();
            let mut row_media: Vec<Block> = Vec::new();
            for child in tr.children() {
                let Some(cell) = ElementRef::wrap(child) else {
                    continue;
                };
                if !matches!(cell.value().name(), "td" | "th") {
                    continue;
                }
                let blocks = {
                    let mut sub = Walker::new(&mut *self.shared);
                    sub.walk_children(cell);
                    sub.finish()
                };
                let text = join_block_texts(&blocks);
                if !text.is_empty() {
                    cells.push(text);
                }
                collect_media(blocks, &mut row_media);
            }
            if !cells.is_empty() {
                rows.push(cells.join(" | "));
            }
            media.extend(row_media);
        }
        for row in rows {
            self.out.push(Block::Paragraph { text: row });
        }
        self.out.extend(media);
    }

    fn handle_figcaption(&mut self, el: ElementRef<'_>) {
        self.flush_paragraph();
        let text = inline_text(el);
        if text.is_empty() {
            return;
        }
        if matches!(self.out.last(), Some(Block::Image { .. }))
            && is_adjacent_to_content_image(el)
        {
            self.set_caption_on_last_image(&text, true);
        } else {
            self.out.push(Block::Paragraph { text });
        }
    }

    fn try_attach_em_caption(&mut self, el: ElementRef<'_>) -> bool {
        if self.suppress_text || !self.text_buf.trim().is_empty() {
            return false;
        }
        if !matches!(
            self.out.last(),
            Some(Block::Image { caption: None, .. })
        ) {
            return false;
        }
        if !is_adjacent_to_content_image(el) || contains_media(el) {
            return false;
        }
        let text = inline_text(el);
        if text.is_empty() || visible_char_count(&text) > MAX_EMBED_CAPTION_CHARS {
            return false;
        }
        self.set_caption_on_last_image(&text, false)
    }

    fn set_caption_on_last_image(&mut self, caption: &str, override_existing: bool) -> bool {
        let target = match self.out.last() {
            Some(Block::Image { url, caption: existing }) if override_existing || existing.is_none() => {
                url.clone()
            }
            _ => return false,
        };
        if let Some(Block::Image { caption: existing, .. }) = self.out.last_mut() {
            *existing = Some(caption.to_string());
        }
        if let Some(image) = self
            .shared
            .images
            .iter_mut()
            .rev()
            .find(|image| image.url == target)
        {
            image.caption = Some(caption.to_string());
        }
        true
    }
}

// ---------------------------------------------------------------------------
// DOM helpers
// ---------------------------------------------------------------------------

/// Tags whose entire subtree is ignored. `<iframe>`, `<video>` and `<img>` are
/// handled before this check, so only non-video iframes etc. are dropped here.
fn is_dropped_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "template"
            | "svg"
            | "canvas"
            | "math"
            | "object"
            | "embed"
            | "applet"
            | "audio"
            | "source"
            | "track"
            | "param"
            | "nav"
            | "aside"
            | "footer"
            | "menu"
            | "dialog"
            | "form"
            | "button"
            | "select"
            | "option"
            | "optgroup"
            | "textarea"
            | "input"
            | "datalist"
            | "output"
            | "head"
            | "title"
            | "meta"
            | "link"
            | "base"
            | "map"
            | "area"
    )
}

fn inline_text(el: ElementRef<'_>) -> String {
    let mut raw = String::new();
    collect_inline_text(el, &mut raw);
    collapse_ws(&raw)
}

fn collect_inline_text(el: ElementRef<'_>, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(text) => out.push_str(&text.text),
            Node::Element(element) => {
                let tag = element.name();
                if is_dropped_tag(tag)
                    || matches!(tag, "img" | "video" | "iframe" | "picture" | "figure" | "hr")
                {
                    continue;
                }
                if tag == "br" {
                    out.push(' ');
                    continue;
                }
                if let Some(child_el) = ElementRef::wrap(child) {
                    collect_inline_text(child_el, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_pre_text(el: ElementRef<'_>, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(text) => out.push_str(&text.text),
            Node::Element(element) => {
                let tag = element.name();
                if tag == "br" {
                    out.push('\n');
                    continue;
                }
                if is_dropped_tag(tag) || matches!(tag, "img" | "video" | "iframe" | "picture") {
                    continue;
                }
                if let Some(child_el) = ElementRef::wrap(child) {
                    collect_pre_text(child_el, out);
                }
            }
            _ => {}
        }
    }
}

fn normalize_code_text(raw: &str) -> String {
    let text = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = text.split('\n').map(|line| line.trim_end()).collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn has_summary_marker(el: ElementRef<'_>) -> bool {
    for attr in ["class", "id"] {
        if let Some(value) = el.value().attr(attr) {
            for token in value.split(|c: char| !c.is_ascii_alphanumeric()) {
                if matches!(
                    token.to_ascii_lowercase().as_str(),
                    "summary" | "excerpt" | "abstract" | "teaser" | "digest" | "truncated"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_read_more_label(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    let compact: String = lowered
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    if compact.is_empty() {
        return false;
    }
    const ZH: [&str; 12] = [
        "阅读原文",
        "阅读全文",
        "查看原文",
        "查看全文",
        "继续阅读",
        "阅读更多",
        "阅读完整",
        "展开全文",
        "原文链接",
        "点击查看",
        "查看原网页",
        "完整文章",
    ];
    if ZH.iter().any(|keyword| compact.contains(keyword)) {
        return true;
    }
    const EN: [&str; 12] = [
        "readmore",
        "readthefull",
        "continuereading",
        "readfull",
        "fullstory",
        "vieworiginal",
        "originalarticle",
        "gotooriginal",
        "keepreading",
        "readthearticle",
        "fullarticle",
        "viewfull",
    ];
    if EN.iter().any(|keyword| compact.contains(keyword)) {
        return true;
    }
    matches!(
        compact.as_str(),
        "more" | "原文" | "全文" | "readon" | "read" | "continue" | "original"
    )
}

fn strip_summary_label(text: &str) -> (String, bool) {
    let trimmed = text.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    for label in ["内容摘要", "摘要", "简介", "导语", "summary", "abstract"] {
        if lower.starts_with(label) {
            let rest = &trimmed[label.len()..];
            let valid = match rest.chars().next() {
                None => true,
                Some(ch) => {
                    ch.is_whitespace()
                        || matches!(ch, ':' | '：' | '|' | '｜' | '-' | '—' | '–' | '·')
                }
            };
            if valid {
                let rest = rest.trim_start_matches(|ch: char| {
                    ch.is_whitespace()
                        || matches!(ch, ':' | '：' | '|' | '｜' | '-' | '—' | '–' | '·')
                });
                return (rest.trim().to_string(), true);
            }
        }
    }
    (trimmed.to_string(), false)
}

fn ends_with_ellipsis(text: &str) -> bool {
    let trimmed = text.trim_end();
    trimmed.ends_with('…') || trimmed.ends_with("...") || trimmed.ends_with('⋯')
}

fn push_piece(acc: &mut String, piece: &str) {
    let piece = piece.trim();
    if piece.is_empty() {
        return;
    }
    if !acc.is_empty() {
        acc.push('\n');
    }
    acc.push_str(piece);
}

fn join_block_texts(blocks: &[Block]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        match block {
            Block::Heading { text, .. }
            | Block::Paragraph { text }
            | Block::Quote { text }
            | Block::Code { text } => {
                let text = text.trim();
                if !text.is_empty() {
                    parts.push(text.to_string());
                }
            }
            Block::List { items, .. } => {
                for item in items {
                    let item = item.trim();
                    if !item.is_empty() {
                        parts.push(item.to_string());
                    }
                }
            }
            Block::Image { .. } | Block::Video { .. } => {}
        }
    }
    parts.join(" ")
}

fn collect_media(blocks: Vec<Block>, out: &mut Vec<Block>) {
    for block in blocks {
        if matches!(block, Block::Image { .. } | Block::Video { .. }) {
            out.push(block);
        }
    }
}

fn block_is_text(block: &Block) -> bool {
    matches!(
        block,
        Block::Heading { .. }
            | Block::Paragraph { .. }
            | Block::Quote { .. }
            | Block::List { .. }
            | Block::Code { .. }
    )
}

fn block_text(block: &Block) -> String {
    match block {
        Block::Heading { text, .. }
        | Block::Paragraph { text }
        | Block::Quote { text }
        | Block::Code { text } => text.clone(),
        Block::List { items, .. } => items.join("\n"),
        Block::Image { .. } | Block::Video { .. } => String::new(),
    }
}

fn blocks_text_chars(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .filter(|block| block_is_text(block))
        .map(|block| visible_char_count(&block_text(block)))
        .sum()
}

fn collect_descendants_named<'a>(el: ElementRef<'a>, name: &str, out: &mut Vec<ElementRef<'a>>) {
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            if child_el.value().name() == name {
                out.push(child_el);
            }
            collect_descendants_named(child_el, name, out);
        }
    }
}

fn collect_table_rows<'a>(el: ElementRef<'a>, out: &mut Vec<ElementRef<'a>>) {
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            match child_el.value().name() {
                "tr" => out.push(child_el),
                // A nested table is handled by the sub-walker of its cell.
                "table" => {}
                _ => collect_table_rows(child_el, out),
            }
        }
    }
}

/// Block-level parents whose direct text nodes may contain plain-text
/// paragraphs separated by blank lines.
fn is_block_text_parent(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "section"
            | "article"
            | "main"
            | "header"
            | "address"
            | "center"
            | "figure"
            | "details"
            | "summary"
            | "dl"
            | "dt"
            | "dd"
            | "fieldset"
            | "legend"
            | "hgroup"
            | "search"
            | "html"
            | "body"
            | "blockquote"
            | "li"
            | "caption"
            | "tr"
            | "td"
            | "th"
            | "figcaption"
    )
}

fn split_blank_line_chunks(raw: &str) -> Vec<&str> {
    let mut chunks: Vec<&str> = Vec::new();
    let mut current_start: Option<usize> = None;
    let mut offset = 0usize;
    for line in raw.split_inclusive('\n') {
        if line.trim().is_empty() {
            if let Some(start) = current_start.take() {
                chunks.push(&raw[start..offset]);
            }
        } else if current_start.is_none() {
            current_start = Some(offset);
        }
        offset += line.len();
    }
    if let Some(start) = current_start {
        chunks.push(&raw[start..]);
    }
    chunks
}

fn previous_non_whitespace_sibling_is_br(el: ElementRef<'_>) -> bool {
    let mut current = el.prev_sibling();
    while let Some(node) = current {
        match node.value() {
            Node::Text(text) if text.text.trim().is_empty() => {
                current = node.prev_sibling();
            }
            Node::Element(element) if element.name() == "br" => return true,
            _ => return false,
        }
    }
    false
}

fn contains_media(el: ElementRef<'_>) -> bool {
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            let tag = child_el.value().name();
            if matches!(tag, "img" | "video" | "iframe" | "audio" | "svg" | "figure") {
                return true;
            }
            if contains_media(child_el) {
                return true;
            }
        }
    }
    false
}

fn contains_img(el: ElementRef<'_>) -> bool {
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            if child_el.value().name() == "img" || contains_img(child_el) {
                return true;
            }
        }
    }
    false
}

/// True when the element directly follows an image (or a figure/link/picture
/// containing one), ignoring whitespace-only text and `<br>`. Used for
/// `figcaption` and adjacent `<em>`/`<i>` captions.
fn is_adjacent_to_content_image(el: ElementRef<'_>) -> bool {
    let mut current = el.prev_sibling();
    while let Some(node) = current {
        match node.value() {
            Node::Text(text) if text.text.trim().is_empty() => {
                current = node.prev_sibling();
            }
            Node::Element(element) if element.name() == "br" => {
                current = node.prev_sibling();
            }
            Node::Element(element) if element.name() == "img" => return true,
            Node::Element(element)
                if matches!(element.name(), "figure" | "a" | "picture" | "span") =>
            {
                return ElementRef::wrap(node).is_some_and(contains_img);
            }
            _ => return false,
        }
    }
    false
}

fn is_hidden_or_tiny_image(el: ElementRef<'_>) -> bool {
    if el.value().attr("hidden").is_some() {
        return true;
    }
    if el
        .value()
        .attr("aria-hidden")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    small_dimension(el, "width") || small_dimension(el, "height")
}

fn small_dimension(el: ElementRef<'_>, attr: &str) -> bool {
    let Some(raw) = el.value().attr(attr) else {
        return false;
    };
    let trimmed = raw.trim();
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return false;
    }
    let rest = trimmed[digits.len()..].trim().to_ascii_lowercase();
    if !(rest.is_empty() || rest == "px") {
        return false;
    }
    digits
        .parse::<u32>()
        .map(|value| value <= 2)
        .unwrap_or(false)
}

fn image_caption(el: ElementRef<'_>) -> Option<String> {
    for attr in ["alt", "title"] {
        if let Some(value) = el.value().attr(attr) {
            let caption = clean_plain(value);
            if !caption.is_empty() {
                return Some(caption);
            }
        }
    }
    None
}

fn first_srcset_candidate(srcset: &str) -> Option<&str> {
    for candidate in srcset.split(',') {
        let candidate = candidate.trim();
        if candidate.is_empty() {
            continue;
        }
        let url = candidate.split_whitespace().next().unwrap_or("");
        if !url.is_empty() {
            return Some(url);
        }
    }
    None
}

fn extract_img_url(el: ElementRef<'_>, base: Option<&Url>) -> Option<String> {
    for attr in [
        "data-src",
        "data-original",
        "data-lazy-src",
        "data-actualsrc",
        "src",
    ] {
        if let Some(value) = el.value().attr(attr) {
            if let Some(url) = resolve_http_url(value, base) {
                return Some(url);
            }
        }
    }
    for attr in ["data-srcset", "srcset"] {
        if let Some(value) = el.value().attr(attr) {
            if let Some(first) = first_srcset_candidate(value) {
                if let Some(url) = resolve_http_url(first, base) {
                    return Some(url);
                }
            }
        }
    }
    None
}

fn first_attr_resolved(el: ElementRef<'_>, attrs: &[&str], base: Option<&Url>) -> Option<String> {
    for attr in attrs {
        if let Some(value) = el.value().attr(attr) {
            if let Some(url) = resolve_http_url(value, base) {
                return Some(url);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Video detection
// ---------------------------------------------------------------------------

fn strip_host_prefixes(host: &str) -> &str {
    let mut current = host;
    loop {
        if let Some(rest) = current.strip_prefix("www.") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix("m.") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix("mobile.") {
            current = rest;
        } else {
            return current;
        }
    }
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn clean_url_string(url: &Url) -> String {
    let mut copy = url.clone();
    copy.set_fragment(None);
    copy.to_string()
}

fn is_youtube_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "videoseries"
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_bilibili_bvid(id: &str) -> bool {
    id.len() > 2
        && id.starts_with("BV")
        && id[2..].chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_bilibili_video_id(id: &str) -> bool {
    if is_bilibili_bvid(id) {
        return true;
    }
    id.len() > 2 && id.starts_with("av") && id[2..].chars().all(|c| c.is_ascii_digit())
}

fn looks_like_video_file(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    let last = path.rsplit('/').next().unwrap_or("");
    let Some((_, ext)) = last.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "mp4" | "m4v" | "webm" | "mov" | "m3u8" | "ogv" | "mkv" | "flv" | "avi" | "3gp"
    )
}

fn looks_like_image_file(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    let last = path.rsplit('/').next().unwrap_or("");
    let Some((_, ext)) = last.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif" | "bmp" | "svg" | "heic" | "heif"
    )
}

fn youtube_cover_url(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
}

/// Recognize known video-platform URLs and derive an embed URL / canonical
/// page URL where possible. Returns `None` for non-video pages and unknown
/// hosts.
fn classify_video_url(url: &Url) -> Option<VideoPlatformInfo> {
    if !is_http_url(url) {
        return None;
    }
    let host_owned = url.host_str()?.to_ascii_lowercase();
    let host = strip_host_prefixes(&host_owned);
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let path_lower = url.path().to_ascii_lowercase();
    let trimmed_path = path_lower.trim_end_matches('/');

    // ---- YouTube / YouTube Shorts / youtu.be ----
    if host == "youtu.be" {
        let id = segments.first().copied()?;
        if !is_youtube_id(id) {
            return None;
        }
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::YouTube,
            embed_url: Some(format!("https://www.youtube.com/embed/{id}")),
            page_url: Some(format!("https://www.youtube.com/watch?v={id}")),
            youtube_id: Some(id.to_string()),
        });
    }
    if host == "youtube.com" || host == "youtube-nocookie.com" || host == "music.youtube.com" {
        let mut id: Option<String> = None;
        match segments.first().copied() {
            Some("embed") | Some("shorts") | Some("live") | Some("v") | Some("e") => {
                if let Some(segment) = segments.get(1) {
                    if is_youtube_id(segment) {
                        id = Some((*segment).to_string());
                    }
                }
            }
            Some("watch") => {
                if let Some(value) = query_param(url, "v") {
                    if is_youtube_id(&value) {
                        id = Some(value);
                    }
                }
            }
            _ => {}
        }
        let id = id?;
        let embed_host = if host == "youtube-nocookie.com" {
            "www.youtube-nocookie.com"
        } else {
            "www.youtube.com"
        };
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::YouTube,
            embed_url: Some(format!("https://{embed_host}/embed/{id}")),
            page_url: Some(format!("https://www.youtube.com/watch?v={id}")),
            youtube_id: Some(id),
        });
    }

    // ---- Bilibili / b23.tv ----
    if host == "b23.tv" {
        if segments.is_empty() {
            return None;
        }
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Bilibili,
            embed_url: None,
            page_url: Some(clean_url_string(url)),
            youtube_id: None,
        });
    }
    if host == "bilibili.com" || host == "player.bilibili.com" {
        let is_player = host == "player.bilibili.com" || trimmed_path.ends_with("/player.html");
        if is_player {
            let bvid = query_param(url, "bvid").filter(|value| is_bilibili_bvid(value));
            let aid = query_param(url, "aid")
                .filter(|value| !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()));
            let page = bvid
                .as_ref()
                .map(|id| format!("https://www.bilibili.com/video/{id}"))
                .or_else(|| aid.as_ref().map(|id| format!("https://www.bilibili.com/video/av{id}")));
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Bilibili,
                embed_url: Some(clean_url_string(url)),
                page_url: page,
                youtube_id: None,
            });
        }
        if let Some(video_id) = segments
            .windows(2)
            .find(|pair| pair[0] == "video")
            .map(|pair| pair[1])
            .filter(|id| is_bilibili_video_id(id))
        {
            let page = format!("https://www.bilibili.com/video/{video_id}");
            let embed = if video_id.starts_with("BV") {
                format!("https://player.bilibili.com/player.html?bvid={video_id}")
            } else {
                format!(
                    "https://player.bilibili.com/player.html?aid={}",
                    video_id.trim_start_matches("av")
                )
            };
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Bilibili,
                embed_url: Some(embed),
                page_url: Some(page),
                youtube_id: None,
            });
        }
        if trimmed_path.starts_with("/bangumi/play/") {
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Bilibili,
                embed_url: None,
                page_url: Some(clean_url_string(url)),
                youtube_id: None,
            });
        }
        return None;
    }

    // ---- Vimeo ----
    if host == "vimeo.com" || host == "player.vimeo.com" {
        let candidate = if segments.first().copied() == Some("video") {
            segments.get(1).copied()
        } else {
            segments.last().copied()
        };
        let id = candidate.filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))?;
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Vimeo,
            embed_url: Some(format!("https://player.vimeo.com/video/{id}")),
            page_url: Some(format!("https://vimeo.com/{id}")),
            youtube_id: None,
        });
    }

    // ---- Dailymotion ----
    if host == "dailymotion.com" || host == "dai.ly" {
        let candidate = if host == "dai.ly" {
            segments.first().copied()
        } else if segments.first().copied() == Some("video") {
            segments.get(1).copied()
        } else if segments.first().copied() == Some("embed") {
            segments.get(2).copied()
        } else {
            None
        };
        let id = candidate.filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))?;
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: Some(format!("https://www.dailymotion.com/embed/video/{id}")),
            page_url: Some(format!("https://www.dailymotion.com/video/{id}")),
            youtube_id: None,
        });
    }

    // ---- Youku ----
    if host == "player.youku.com" && trimmed_path.starts_with("/embed/") {
        let id = segments.get(1).copied().unwrap_or("");
        let page = (!id.is_empty()).then(|| format!("https://v.youku.com/v_show/id_{id}.html"));
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: Some(clean_url_string(url)),
            page_url: page,
            youtube_id: None,
        });
    }
    if host == "v.youku.com" && path_lower.contains("/v_show/") {
        let id = url
            .path()
            .split("id_")
            .nth(1)
            .and_then(|rest| rest.split('.').next())
            .filter(|id| !id.is_empty());
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: id.map(|id| format!("https://player.youku.com/embed/{id}")),
            page_url: Some(clean_url_string(url)),
            youtube_id: None,
        });
    }

    // ---- Tencent Video (v.qq.com) ----
    if host == "v.qq.com" {
        if path_lower.starts_with("/x/page/")
            || path_lower.starts_with("/x/cover/")
            || path_lower.starts_with("/x/play/")
        {
            let vid = segments
                .last()
                .copied()
                .map(|segment| segment.trim_end_matches(".html"))
                .filter(|segment| !segment.is_empty());
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Other,
                embed_url: vid.map(|vid| format!("https://v.qq.com/txp/iframe/player.html?vid={vid}")),
                page_url: Some(clean_url_string(url)),
                youtube_id: None,
            });
        }
        if path_lower.starts_with("/txp/iframe/") || path_lower.starts_with("/iframe/") {
            let vid = query_param(url, "vid");
            let page = vid.map(|vid| format!("https://v.qq.com/x/page/{vid}.html"));
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Other,
                embed_url: Some(clean_url_string(url)),
                page_url: page,
                youtube_id: None,
            });
        }
        return None;
    }

    // ---- iQiyi ----
    if host == "iqiyi.com" || host.ends_with(".iqiyi.com") {
        if (path_lower.starts_with("/v_") && path_lower.ends_with(".html"))
            || path_lower.contains("/player/")
        {
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Other,
                embed_url: Some(clean_url_string(url)),
                page_url: Some(clean_url_string(url)),
                youtube_id: None,
            });
        }
        return None;
    }

    // ---- Douyin / Xigua ----
    if host == "douyin.com" || host == "iesdouyin.com" || host == "v.douyin.com" {
        if host == "v.douyin.com"
            || path_lower.starts_with("/video/")
            || path_lower.starts_with("/note/")
            || path_lower.starts_with("/share/video/")
        {
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Other,
                embed_url: None,
                page_url: Some(clean_url_string(url)),
                youtube_id: None,
            });
        }
        return None;
    }
    if host == "xigua.com" || host == "ixigua.com" {
        let numeric_only = segments.len() == 1
            && segments[0].chars().all(|c| c.is_ascii_digit())
            && !segments[0].is_empty();
        if path_lower.starts_with("/video/") || numeric_only {
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Other,
                embed_url: None,
                page_url: Some(clean_url_string(url)),
                youtube_id: None,
            });
        }
        return None;
    }

    // ---- Twitch ----
    if host == "twitch.tv" {
        if path_lower.starts_with("/videos/") {
            return Some(VideoPlatformInfo {
                platform: VideoPlatform::Other,
                embed_url: None,
                page_url: Some(clean_url_string(url)),
                youtube_id: None,
            });
        }
        return None;
    }
    if host == "player.twitch.tv" {
        let page = query_param(url, "video").map(|id| format!("https://www.twitch.tv/videos/{id}"));
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: Some(clean_url_string(url)),
            page_url: page,
            youtube_id: None,
        });
    }

    // ---- AcFun / Niconico / Weibo video ----
    if host == "acfun.cn" && path_lower.starts_with("/v/") {
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: None,
            page_url: Some(clean_url_string(url)),
            youtube_id: None,
        });
    }
    if host == "nicovideo.jp" && path_lower.starts_with("/watch/") {
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: None,
            page_url: Some(clean_url_string(url)),
            youtube_id: None,
        });
    }
    if host == "video.weibo.com"
        || ((host == "weibo.com" || host == "weibo.cn")
            && (path_lower.starts_with("/tv/") || path_lower.starts_with("/show/")))
    {
        return Some(VideoPlatformInfo {
            platform: VideoPlatform::Other,
            embed_url: None,
            page_url: Some(clean_url_string(url)),
            youtube_id: None,
        });
    }

    None
}

/// Conservative title-based video hint for link-only video entries without a
/// media source or video URL. Matches leading `视频：`/`短视频 |`/`Video:`/
/// `Watch:` markers, bracketed markers like `【视频】` or `（视频）`, and a
/// trailing `视频` after a separator. Merely containing the word (e.g.
/// `如何剪辑视频`) does not match.
fn title_suggests_video(title: &str) -> bool {
    let title = collapse_ws(title);
    if title.is_empty() {
        return false;
    }
    let lower = title.to_ascii_lowercase();
    for marker in [
        "【视频】",
        "[视频]",
        "（视频）",
        "(视频)",
        "【視頻】",
        "【video】",
        "[video]",
        "（video）",
        "(video)",
        "【短片】",
        "[短片]",
    ] {
        if lower.contains(marker) {
            return true;
        }
    }
    let trimmed = title.trim_start_matches(|c: char| c.is_whitespace() || "[【(（".contains(c));
    let lower_trimmed = trimmed.to_ascii_lowercase();
    for prefix in ["短视频", "视频", "視頻", "video", "watch"] {
        if lower_trimmed.starts_with(prefix) {
            let rest = &lower_trimmed[prefix.len()..];
            let matched = match rest.chars().next() {
                None => true,
                Some(ch) if ch.is_whitespace() => prefix == "短视频" || prefix == "视频" || prefix == "視頻",
                Some(ch) => matches!(
                    ch,
                    ':' | '：' | '|' | '｜' | '-' | '—' | '–' | '·' | ']' | '】' | ')' | '）'
                ),
            };
            if matched {
                return true;
            }
        }
    }
    for suffix in ["视频", "視頻", "video"] {
        if let Some(pos) = lower.rfind(suffix) {
            if pos + suffix.len() == lower.len() {
                let before = lower[..pos].trim_end();
                if let Some(last) = before.chars().last() {
                    if last.is_whitespace()
                        || matches!(last, '|' | '｜' | '-' | '—' | '–' | '·' | ':' | '：')
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Duration helpers (best effort)
// ---------------------------------------------------------------------------

fn format_seconds(total: u32) -> Option<String> {
    if total == 0 {
        return None;
    }
    if total >= 3600 {
        Some(format!(
            "{:02}:{:02}:{:02}",
            total / 3600,
            (total % 3600) / 60,
            total % 60
        ))
    } else {
        Some(format!("{:02}:{:02}", total / 60, total % 60))
    }
}

fn format_clock_duration(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    if parts
        .iter()
        .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let nums: Vec<u32> = parts
        .iter()
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    match nums.as_slice() {
        [minutes, seconds] => {
            if *seconds >= 60 {
                return None;
            }
            Some(format!("{:02}:{:02}", minutes, seconds))
        }
        [hours, minutes, seconds] => {
            if *minutes >= 60 || *seconds >= 60 {
                return None;
            }
            Some(format!("{:02}:{:02}:{:02}", hours, minutes, seconds))
        }
        _ => None,
    }
}

fn parse_iso8601_seconds(raw: &str) -> Option<u32> {
    let rest = raw.strip_prefix('P')?;
    let mut total: u64 = 0;
    let mut in_time = false;
    let mut number: Option<u64> = None;
    let mut any = false;
    for ch in rest.chars() {
        if ch == 'T' {
            in_time = true;
            number = None;
            continue;
        }
        if ch.is_ascii_digit() {
            let digit = (ch as u8 - b'0') as u64;
            number = Some(number.unwrap_or(0) * 10 + digit);
            continue;
        }
        let value = number.take()?;
        let multiplier = match (ch, in_time) {
            ('H', true) => 3600,
            ('M', true) => 60,
            ('S', true) => 1,
            ('D', false) => 86_400,
            ('W', false) => 604_800,
            _ => return None,
        };
        total += value * multiplier;
        any = true;
    }
    if number.is_some() || !any || total == 0 || total > 24 * 3600 {
        return None;
    }
    Some(total as u32)
}

/// Parse a duration value: clock (`MM:SS`, `HH:MM:SS`), ISO 8601 (`PT8M36S`),
/// or a plain number of seconds. Returns a normalized `MM:SS` / `HH:MM:SS`.
fn parse_duration_value(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.contains(':') {
        return format_clock_duration(s);
    }
    let upper = s.to_ascii_uppercase();
    if upper.starts_with('P') {
        return parse_iso8601_seconds(&upper).and_then(format_seconds);
    }
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let rest = s[digits.len()..].trim().to_ascii_lowercase();
    let unit_ok = rest.is_empty()
        || matches!(
            rest.as_str(),
            "s" | "sec" | "secs" | "second" | "seconds" | "秒" | "秒钟"
        );
    if !unit_ok {
        return None;
    }
    let seconds = digits.parse::<u32>().ok()?;
    if seconds == 0 || seconds >= 24 * 3600 {
        return None;
    }
    format_seconds(seconds)
}

fn duration_on_element(el: ElementRef<'_>) -> Option<String> {
    for attr in [
        "duration",
        "data-duration",
        "data-video-duration",
        "data-duration-seconds",
    ] {
        if let Some(value) = el.value().attr(attr) {
            if let Some(duration) = parse_duration_value(value) {
                return Some(duration);
            }
        }
    }
    let is_duration = el.value().attr("itemprop").is_some_and(|value| {
        value
            .split_whitespace()
            .any(|token| token.eq_ignore_ascii_case("duration"))
    });
    if is_duration {
        if let Some(value) = el
            .value()
            .attr("content")
            .or_else(|| el.value().attr("datetime"))
        {
            if let Some(duration) = parse_duration_value(value) {
                return Some(duration);
            }
        }
    }
    None
}

fn duration_from_element(el: ElementRef<'_>) -> Option<String> {
    if let Some(duration) = duration_on_element(el) {
        return Some(duration);
    }
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            let tag = child_el.value().name();
            if is_dropped_tag(tag) && !matches!(tag, "meta" | "source") {
                continue;
            }
            if let Some(duration) = duration_from_element(child_el) {
                return Some(duration);
            }
        }
    }
    None
}

fn scan_document_duration(document: &Html) -> Option<String> {
    scan_duration_node(document.root_element())
}

fn scan_duration_node(el: ElementRef<'_>) -> Option<String> {
    let tag = el.value().name();
    if matches!(
        tag,
        "script" | "style" | "noscript" | "template" | "svg" | "canvas" | "audio"
    ) {
        return None;
    }
    if tag == "meta" {
        let key = el
            .value()
            .attr("property")
            .or_else(|| el.value().attr("name"))
            .or_else(|| el.value().attr("itemprop"))
            .unwrap_or("")
            .to_ascii_lowercase();
        if key.contains("duration") {
            if let Some(value) = el.value().attr("content") {
                if let Some(duration) = parse_duration_value(value) {
                    return Some(duration);
                }
            }
        }
        return None;
    }
    // Only trust itemprop/`data-duration`-style metadata during the document
    // pass; a bare `duration` attribute on arbitrary elements is ignored.
    let itemprop_duration = el.value().attr("itemprop").is_some_and(|value| {
        value
            .split_whitespace()
            .any(|token| token.eq_ignore_ascii_case("duration"))
    });
    if itemprop_duration {
        if let Some(value) = el
            .value()
            .attr("content")
            .or_else(|| el.value().attr("datetime"))
        {
            if let Some(duration) = parse_duration_value(value) {
                return Some(duration);
            }
        }
    }
    for attr in ["data-duration", "data-video-duration"] {
        if let Some(value) = el.value().attr(attr) {
            if let Some(duration) = parse_duration_value(value) {
                return Some(duration);
            }
        }
    }
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            if let Some(duration) = scan_duration_node(child_el) {
                return Some(duration);
            }
        }
    }
    None
}

/// Look for a `MM:SS` / `HH:MM:SS` token in the body that is either the whole
/// text or preceded by a duration/video keyword (e.g. `时长 08:36`).
fn duration_from_text(blocks: &[Block]) -> Option<String> {
    for block in blocks {
        let texts: Vec<&str> = match block {
            Block::Heading { text, .. }
            | Block::Paragraph { text }
            | Block::Quote { text } => vec![text.as_str()],
            Block::List { items, .. } => items.iter().map(String::as_str).collect(),
            Block::Code { .. } | Block::Image { .. } | Block::Video { .. } => continue,
        };
        for text in texts {
            if let Some(duration) = clock_duration_with_context(text) {
                return Some(duration);
            }
        }
    }
    None
}

fn clock_duration_with_context(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if !chars[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
        let mut parts: Vec<String> = vec![chars[start..index].iter().collect()];
        while index < chars.len() && chars[index] == ':' && parts.len() < 3 {
            let mut cursor = index + 1;
            let digits_start = cursor;
            while cursor < chars.len() && chars[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor == digits_start || cursor - digits_start > 2 {
                break;
            }
            parts.push(chars[digits_start..cursor].iter().collect());
            index = cursor;
        }
        if parts.len() >= 2 {
            let token: String = chars[start..index].iter().collect();
            if let Some(formatted) = format_clock_duration(&token) {
                let before_start = start.saturating_sub(16);
                let before: String = chars[before_start..start].iter().collect();
                let before_lower = before.to_ascii_lowercase();
                let has_keyword = ["时长", "片长", "视频", "duration", "length", "video"]
                    .iter()
                    .any(|keyword| before_lower.contains(keyword) || before.contains(keyword));
                let whole = text.trim().trim_matches(|c: char| {
                    c.is_whitespace() || "（）()[]【】|｜-—–·:：".contains(c)
                });
                if has_keyword || whole == token {
                    return Some(formatted);
                }
            }
        }
        if index == start {
            index += 1;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Classification
// ---------------------------------------------------------------------------

struct VideoPresence {
    playable: bool,
    entry_url_video: bool,
    link_signal: bool,
}

struct Classified {
    kind: ContentKind,
    summary: String,
    blocks: Vec<Block>,
    link_only: bool,
}

/// Remove leading paragraphs that are exactly the title (ignoring whitespace
/// and punctuation). Returns `true` if anything was removed.
fn remove_exact_title_paragraphs(blocks: &mut Vec<Block>, title_norm: &str) -> bool {
    if title_norm.chars().count() < 2 {
        return false;
    }
    let mut removed = false;
    while matches!(
        blocks.first(),
        Some(Block::Paragraph { text }) if normalize_for_compare(text) == title_norm
    ) {
        blocks.remove(0);
        removed = true;
    }
    removed
}

/// Find where the normalized title prefix ends in `text`; returns the byte
/// offset just after the matching character. Punctuation/whitespace in `text`
/// are skipped.
fn match_title_prefix(text: &str, title_norm: &str) -> Option<usize> {
    let target: Vec<char> = title_norm.chars().collect();
    if target.is_empty() {
        return None;
    }
    let mut matched = 0;
    for (offset, ch) in text.char_indices() {
        if !ch.is_alphanumeric() {
            continue;
        }
        for lowered in ch.to_lowercase() {
            if matched >= target.len() || target[matched] != lowered {
                return None;
            }
            matched += 1;
        }
        if matched == target.len() {
            return Some(offset + ch.len_utf8());
        }
    }
    None
}

/// Strip a repeated title from the start of the first paragraph/quote. Returns
/// `true` if the title was stripped (even if the whole block was removed).
fn strip_repeated_title_prefix(blocks: &mut Vec<Block>, title_norm: &str) -> bool {
    if title_norm.chars().count() < MIN_TITLE_DEDUPE_CHARS {
        return false;
    }
    let text = match blocks.first() {
        Some(Block::Paragraph { text }) | Some(Block::Quote { text }) => text.clone(),
        _ => return false,
    };
    let Some(end_byte) = match_title_prefix(&text, title_norm) else {
        return false;
    };
    let rest = text[end_byte..]
        .trim_start_matches(|c: char| c.is_whitespace() || !c.is_alphanumeric())
        .to_string();
    if rest.is_empty() {
        blocks.remove(0);
    } else {
        match blocks.first_mut() {
            Some(Block::Paragraph { text }) | Some(Block::Quote { text }) => *text = rest,
            _ => {}
        }
    }
    true
}

fn build_summary(blocks: &[Block]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if let Block::Paragraph { text } = block {
            let text = if index == 0 {
                strip_summary_label(text).0
            } else {
                text.trim().to_string()
            };
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    parts.join("\n\n")
}

/// Decide the content kind and post-process blocks/summary.
fn classify_content(
    mut raw_blocks: Vec<Block>,
    image_count: usize,
    video: VideoPresence,
    signals: &Signals,
    title_norm: &str,
) -> Classified {
    // Exact-title paragraphs are removed for every kind (a paragraph that only
    // repeats the title adds nothing and must not be counted as body text).
    let exact_removed = remove_exact_title_paragraphs(&mut raw_blocks, title_norm);
    let mut candidate = raw_blocks.clone();
    let prefix_stripped = strip_repeated_title_prefix(&mut candidate, title_norm);
    let title_repeated = signals.h1_title_duplicate || exact_removed || prefix_stripped;

    let raw_chars = blocks_text_chars(&raw_blocks);
    let candidate_chars = blocks_text_chars(&candidate);
    let has_images = image_count > 0;
    let any_video = video.playable || video.link_signal;

    // 1. Empty: nothing readable at all.
    if raw_chars == 0 && !has_images && !any_video {
        return Classified {
            kind: ContentKind::Empty,
            summary: String::new(),
            blocks: Vec::new(),
            link_only: false,
        };
    }

    // 2. Playable video always wins.
    if video.playable {
        return Classified {
            kind: ContentKind::Video,
            summary: String::new(),
            blocks: raw_blocks,
            link_only: false,
        };
    }

    // 3. The entry URL itself is a video page/file: a link-only video takes
    //    precedence over a gallery body.
    if video.entry_url_video {
        return Classified {
            kind: ContentKind::Video,
            summary: String::new(),
            blocks: raw_blocks,
            link_only: false,
        };
    }

    // 4. Gallery: image-dominant with little text and no rich structure.
    //    Short headings are allowed (photo essays often have section titles);
    //    quotes, lists, code and video blocks mark a structured article.
    let gallery_rich = raw_blocks.iter().any(|block| {
        matches!(
            block,
            Block::Quote { .. }
                | Block::List { .. }
                | Block::Code { .. }
                | Block::Video { .. }
        )
    });
    let gallery = !gallery_rich
        && ((image_count >= GALLERY_MIN_IMAGES && raw_chars <= GALLERY_MAX_TEXT_CHARS)
            || (image_count == GALLERY_TWO_IMAGE_MIN_IMAGES
                && raw_chars <= GALLERY_TWO_IMAGE_MAX_TEXT_CHARS));
    if gallery {
        return Classified {
            kind: ContentKind::Gallery,
            summary: String::new(),
            blocks: raw_blocks,
            link_only: false,
        };
    }

    // 5. Any remaining video signal (content anchor, video tag without source,
    //    title marker) → link-only video.
    if video.link_signal {
        return Classified {
            kind: ContentKind::Video,
            summary: String::new(),
            blocks: raw_blocks,
            link_only: false,
        };
    }

    // 6. LinkOnly: plain, short paragraphs with a summary cue.
    let only_paragraphs = !candidate.is_empty()
        && candidate
            .iter()
            .all(|block| matches!(block, Block::Paragraph { .. }));
    let label_found = match candidate.first() {
        Some(Block::Paragraph { text }) => strip_summary_label(text).1,
        _ => false,
    };
    let draft_summary = if only_paragraphs {
        build_summary(&candidate)
    } else {
        String::new()
    };
    let paragraph_count = candidate
        .iter()
        .filter(|block| matches!(block, Block::Paragraph { .. }))
        .count();
    let implicit_teaser = only_paragraphs
        && paragraph_count == 1
        && candidate_chars <= LINK_ONLY_IMPLICIT_MAX_CHARS
        && !title_repeated;
    let explicit_cue = signals.read_more
        || signals.self_link
        || signals.summary_wrapper
        || label_found
        || ends_with_ellipsis(&draft_summary);
    if !has_images
        && !any_video
        && only_paragraphs
        && !draft_summary.is_empty()
        && candidate_chars <= SHORT_MAX_CHARS
        && (explicit_cue || implicit_teaser)
    {
        return Classified {
            kind: ContentKind::LinkOnly,
            summary: draft_summary,
            blocks: Vec::new(),
            link_only: true,
        };
    }

    // 7. Short: short plain text (paragraphs/quotes) with no media.
    let plain_short = !has_images
        && !any_video
        && !candidate.is_empty()
        && candidate
            .iter()
            .all(|block| matches!(block, Block::Paragraph { .. } | Block::Quote { .. }))
        && candidate_chars > 0
        && candidate_chars <= SHORT_MAX_CHARS;
    if plain_short {
        return Classified {
            kind: ContentKind::Short,
            summary: String::new(),
            blocks: candidate,
            link_only: false,
        };
    }

    // 8. Article: everything else.
    Classified {
        kind: ContentKind::Article,
        summary: String::new(),
        blocks: raw_blocks,
        link_only: false,
    }
}

fn build_video_ref(shared: &Shared, external_url: &Option<String>, blocks: &[Block]) -> VideoRef {
    let content_playable = shared.video.playable.as_ref();
    let embed_url = content_playable
        .map(|media| media.embed_url.clone())
        .or_else(|| shared.video_enclosure.clone());
    let playable = embed_url.is_some();
    let source_url = if external_url.is_none() {
        // "原文链接不可用": keep every original-page action unavailable so the
        // UI can show one consistent unavailable state (T06/T12).
        None
    } else if shared.entry_video.is_some() || shared.entry_video_file {
        external_url.clone()
    } else {
        content_playable
            .and_then(|media| media.source_page.clone())
            .or_else(|| shared.video.anchor_link.clone())
            .or_else(|| external_url.clone())
    };
    let poster_url = shared
        .image_enclosure
        .clone()
        .or_else(|| shared.video.poster.clone())
        .or_else(|| shared.images.first().map(|image| image.url.clone()))
        .or_else(|| {
            shared
                .video
                .youtube_id
                .as_deref()
                .map(youtube_cover_url)
        });
    let duration = shared
        .video
        .duration
        .clone()
        .or_else(|| duration_from_text(blocks));
    VideoRef {
        embed_url,
        source_url,
        poster_url,
        duration,
        playable,
        is_link_only: !playable,
    }
}

// ---------------------------------------------------------------------------
// Thumbnail scan (lightweight, same noise rules as the parser)
// ---------------------------------------------------------------------------

struct ThumbScan {
    poster: Option<String>,
    image: Option<String>,
    youtube_id: Option<String>,
}

fn scan_thumbnail_element(el: ElementRef<'_>, base: Option<&Url>, scan: &mut ThumbScan) {
    let tag = el.value().name();
    if is_dropped_tag(tag) {
        return;
    }
    match tag {
        "img" => {
            if scan.image.is_none() && !is_hidden_or_tiny_image(el) {
                scan.image = extract_img_url(el, base);
            }
            return;
        }
        "video" => {
            if scan.poster.is_none() {
                scan.poster = first_attr_resolved(el, &["poster", "data-poster"], base);
            }
            return;
        }
        "iframe" => {
            if scan.poster.is_none() {
                scan.poster = first_attr_resolved(el, &["poster", "data-poster"], base);
            }
            if scan.youtube_id.is_none() {
                if let Some(raw) = ["src", "data-src", "data-lazy-src"]
                    .iter()
                    .find_map(|attr| el.value().attr(attr))
                {
                    if let Some(resolved) = resolve_http_url(raw, base) {
                        if let Ok(url) = Url::parse(&resolved) {
                            if let Some(info) = classify_video_url(&url) {
                                scan.youtube_id = info.youtube_id;
                            }
                        }
                    }
                }
            }
            return;
        }
        "a" => {
            if scan.youtube_id.is_none() {
                if let Some(raw) = el.value().attr("href") {
                    if let Some(resolved) = resolve_http_url(raw, base) {
                        if let Ok(url) = Url::parse(&resolved) {
                            if let Some(info) = classify_video_url(&url) {
                                scan.youtube_id = info.youtube_id;
                            }
                        }
                    }
                }
            }
            // Keep scanning children: a linked image is still a body image.
        }
        "source" | "track" | "param" | "br" | "hr" => return,
        _ => {}
    }
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            scan_thumbnail_element(child_el, base, scan);
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Enclosure, Feed};
    use chrono::{TimeDelta, TimeZone};

    fn local_dt(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(year, month, day, hour, minute, second)
            .single()
            .expect("valid local datetime")
    }

    /// 2026-12-16 10:00 local time.
    fn fixed_now() -> DateTime<Local> {
        local_dt(2026, 12, 16, 10, 0, 0)
    }

    fn base_entry() -> Entry {
        Entry {
            id: 1,
            feed_id: 1,
            status: "unread".to_string(),
            title: "测试标题".to_string(),
            url: "https://example.com/posts/1".to_string(),
            published_at: local_dt(2026, 12, 15, 22, 0, 0).to_rfc3339(),
            content: String::new(),
            author: "林川".to_string(),
            feed: Some(Feed {
                id: 1,
                title: "示例来源".to_string(),
                site_url: "https://example.com".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn parse_content(title: &str, content: &str) -> ParsedContent {
        let mut entry = base_entry();
        entry.title = title.to_string();
        entry.content = content.to_string();
        parse_entry(&entry, fixed_now())
    }

    fn block_kinds(blocks: &[Block]) -> Vec<&'static str> {
        blocks
            .iter()
            .map(|block| match block {
                Block::Heading { .. } => "h",
                Block::Paragraph { .. } => "p",
                Block::Quote { .. } => "quote",
                Block::List { .. } => "list",
                Block::Code { .. } => "code",
                Block::Image { .. } => "image",
                Block::Video { .. } => "video",
            })
            .collect()
    }

    fn paragraph_texts(blocks: &[Block]) -> Vec<&str> {
        blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn headings(blocks: &[Block]) -> Vec<(u8, &str)> {
        blocks
            .iter()
            .filter_map(|block| match block {
                Block::Heading { level, text } => Some((*level, text.as_str())),
                _ => None,
            })
            .collect()
    }

    fn image_blocks(blocks: &[Block]) -> Vec<(&str, Option<&str>)> {
        blocks
            .iter()
            .filter_map(|block| match block {
                Block::Image { url, caption } => Some((url.as_str(), caption.as_deref())),
                _ => None,
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Long-form articles and HTML handling
    // -----------------------------------------------------------------------

    #[test]
    fn long_article_keeps_structure_images_links_and_relative_urls() {
        let mut entry = base_entry();
        entry.title = "给手机做减法，我只留下了七个小组件".into();
        entry.url = "https://sspai.com/post/0001".into();
        entry.author = "林川".into();
        entry.feed = Some(Feed {
            id: 2,
            title: "少数派".into(),
            site_url: "https://sspai.com".into(),
            ..Default::default()
        });
        entry.content = r#"
            <h1>给手机做减法，我只留下了七个小组件</h1>
            <p>上个月我把手机恢复出厂设置，只装回了七个小组件 &amp; 一点耐心。</p>
            <h2>先删掉「可能会用」</h2>
            <p>最难删的不是社交软件，而是那些“以后可能会用”的工具。</p>
            <blockquote><p>如果一个工具需要我先想起它，那它大概率没有在帮我。</p></blockquote>
            <h2>留下的七个</h2>
            <ol>
              <li>日历：只看接下来三天。</li>
              <li>备忘录：输入框放在第一屏。<ul><li>子项 A</li><li>子项 B</li></ul></li>
              <li>相机：不需要解锁就能打开。</li>
            </ol>
            <h3>一个小例子</h3>
            <p>把注意力留给<a href="/about">真正重要的事</a>，才是。</p>
            <pre><code>{
  "name": "少数派",
  "route": "/sspai/index"
}</code></pre>
            <figure><img src="/img/cover.jpg" alt="封面图"><figcaption>清晨的光</figcaption></figure>
            <p><img data-src="images/lazy.png" alt="懒加载"></p>
            <p><img srcset="/img/a-1x.jpg 1x, /img/a-2x.jpg 2x" alt="第一张"></p>
        "#.into();
        let parsed = parse_entry(&entry, fixed_now());

        assert_eq!(parsed.kind, ContentKind::Article);
        assert_eq!(parsed.title, "给手机做减法，我只留下了七个小组件");
        assert_eq!(parsed.source, "少数派");
        assert_eq!(parsed.author, "林川");
        assert_eq!(parsed.published_at_label, "12 小时前");
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://sspai.com/post/0001")
        );
        assert_eq!(parsed.copyright, "内容来自 少数派，版权归原作者所有");
        assert_eq!(parsed.meta_line(), "少数派 · 林川 · 12 小时前");
        assert!(!parsed.link_only);
        assert!(parsed.has_readable_content);
        assert!(parsed.video.is_none());
        assert!(parsed.summary.is_empty());

        // h1 repeating the title is dropped; h2 → 2, h3 → 3.
        assert_eq!(
            block_kinds(&parsed.blocks),
            vec![
                "p", "h", "p", "quote", "h", "list", "h", "p", "code", "image", "image",
                "image"
            ]
        );
        assert_eq!(
            parsed.blocks[0],
            Block::Paragraph {
                text: "上个月我把手机恢复出厂设置，只装回了七个小组件 & 一点耐心。".into()
            }
        );
        assert_eq!(headings(&parsed.blocks), vec![(2, "先删掉「可能会用」"), (2, "留下的七个"), (3, "一个小例子")]);
        assert_eq!(
            parsed.blocks[3],
            Block::Quote {
                text: "如果一个工具需要我先想起它，那它大概率没有在帮我。".into()
            }
        );
        assert_eq!(
            parsed.blocks[5],
            Block::List {
                ordered: true,
                items: vec![
                    "日历：只看接下来三天。".into(),
                    "备忘录：输入框放在第一屏。".into(),
                    "子项 A".into(),
                    "子项 B".into(),
                    "相机：不需要解锁就能打开。".into(),
                ],
            }
        );
        assert_eq!(
            parsed.blocks[7],
            Block::Paragraph {
                text: "把注意力留给真正重要的事，才是。".into()
            }
        );
        assert_eq!(
            parsed.blocks[8],
            Block::Code {
                text: "{\n  \"name\": \"少数派\",\n  \"route\": \"/sspai/index\"\n}".into()
            }
        );

        assert_eq!(
            image_blocks(&parsed.blocks),
            vec![
                ("https://sspai.com/img/cover.jpg", Some("清晨的光")),
                ("https://sspai.com/post/images/lazy.png", Some("懒加载")),
                ("https://sspai.com/img/a-1x.jpg", Some("第一张")),
            ]
        );
        assert_eq!(parsed.images.len(), 3);
        assert_eq!(parsed.images[0].caption.as_deref(), Some("清晨的光"));
        assert_eq!(
            parsed.links,
            vec![LinkRef {
                text: "真正重要的事".into(),
                url: "https://sspai.com/about".into(),
            }]
        );
    }

    #[test]
    fn scripts_styles_noise_and_unsafe_urls_are_dropped() {
        let content = r#"
            <h2>小节</h2>
            <p>Hello&nbsp;&amp; welcome <b>bold</b> <em>italic</em> &lt;tag&gt;.</p>
            <script>alert("script-secret")</script>
            <style>.x { color: red; }</style>
            <noscript><p>noscript-secret</p></noscript>
            <svg><text>svg-secret</text></svg>
            <iframe src="https://ads.example.com/frame"></iframe>
            <p><a href="javascript:alert(1)">bad link text</a> and <a href="data:text/html,hi">data link</a>.</p>
            <p><img src="data:image/png;base64,AAAA" alt="data image"><img src="javascript:alert(1)" alt="js image"></p>
        "#;
        let parsed = parse_content("测试标题", content);
        assert_eq!(parsed.kind, ContentKind::Article);
        assert_eq!(
            paragraph_texts(&parsed.blocks),
            vec![
                "Hello & welcome bold italic <tag>.",
                "bad link text and data link.",
            ]
        );
        assert!(parsed.images.is_empty());
        assert!(parsed.links.is_empty());
        assert!(parsed.video.is_none());
        assert_eq!(block_kinds(&parsed.blocks), vec!["h", "p", "p"]);
        let dump = format!("{parsed:?}");
        for forbidden in [
            "script-secret",
            "color: red",
            "noscript-secret",
            "svg-secret",
            "javascript:",
            "data:image",
        ] {
            assert!(!dump.contains(forbidden), "unexpected {forbidden} in {dump}");
        }
    }

    #[test]
    fn inline_links_are_recorded_and_unsafe_schemes_are_not() {
        let parsed = parse_content(
            "链接",
            r#"<p>先看 <a href="/next">下一页</a>，再看 <a href="https://example.com/ext?a=1&amp;b=2">外部链接</a>，最后 <a href="mailto:x@example.com">邮件</a>。</p><h2>小节</h2>"#,
        );
        assert_eq!(
            parsed.links,
            vec![
                LinkRef {
                    text: "下一页".into(),
                    url: "https://example.com/next".into(),
                },
                LinkRef {
                    text: "外部链接".into(),
                    url: "https://example.com/ext?a=1&b=2".into(),
                },
            ]
        );
        assert_eq!(
            paragraph_texts(&parsed.blocks),
            vec!["先看 下一页，再看 外部链接，最后 邮件。"]
        );
        assert_eq!(parsed.kind, ContentKind::Article);
    }

    #[test]
    fn pre_code_keeps_indentation_and_decodes_entities() {
        let title = "代码示例";
        let content = "<pre><code>fn main() {\n    let x = 1 &lt; 2; // 缩进保留\n    println!(\"&amp;\");\n}</code></pre>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::Article);
        assert_eq!(
            parsed.blocks,
            vec![Block::Code {
                text: "fn main() {\n    let x = 1 < 2; // 缩进保留\n    println!(\"&\");\n}".into()
            }]
        );
    }

    #[test]
    fn plain_text_blank_lines_and_double_br_keep_paragraphs() {
        let plain = parse_content("测试标题", "第一段内容。\n\n第二段内容。\n\n第三段内容。");
        assert_eq!(
            paragraph_texts(&plain.blocks),
            vec!["第一段内容。", "第二段内容。", "第三段内容。"]
        );
        assert_eq!(plain.kind, ContentKind::Short);

        let single_newlines = parse_content("测试标题", "第一行\n第二行\n\n第三段");
        assert_eq!(
            paragraph_texts(&single_newlines.blocks),
            vec!["第一行 第二行", "第三段"]
        );

        let brs = parse_content("测试标题", "<p>第一段<br><br>第二段</p><h2>小节</h2>");
        assert_eq!(paragraph_texts(&brs.blocks), vec!["第一段", "第二段"]);
        assert_eq!(brs.kind, ContentKind::Article);
    }

    #[test]
    fn malformed_html_is_parsed_without_panicking() {
        let parsed = parse_content(
            "测试标题",
            "<div><p>第一段 <b>未闭合的加粗<p>第二段 <a href=\"https://example.com/x\">链接</div><ul><li>条目",
        );
        assert!(parsed.has_readable_content);
        let joined = paragraph_texts(&parsed.blocks).join(" ");
        assert!(joined.contains("第一段"), "joined={joined}");
        assert!(joined.contains("未闭合的加粗"), "joined={joined}");
        assert!(joined.contains("第二段"), "joined={joined}");
        assert!(joined.contains("链接"), "joined={joined}");
        assert!(parsed
            .blocks
            .iter()
            .any(|block| matches!(block, Block::List { items, .. } if items.iter().any(|item| item.contains("条目")))));
    }

    #[test]
    fn relative_entry_url_and_protocol_relative_media_resolve_against_feed() {
        let mut entry = base_entry();
        entry.url = "/posts/2".into();
        entry.title = "测试标题".into();
        entry.content = r#"<p><img src="images/pic.jpg" alt="图"></p><p><img src="//cdn.example.com/x.png" alt=""></p><p>正文。</p>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://example.com/posts/2")
        );
        let urls: Vec<&str> = parsed.images.iter().map(|image| image.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/posts/images/pic.jpg",
                "https://cdn.example.com/x.png",
            ]
        );
        assert!(paragraph_texts(&parsed.blocks).contains(&"正文。"));
    }

    #[test]
    fn headings_map_levels_and_duplicate_h1_is_dropped() {
        let parsed = parse_content(
            "测试标题",
            "<h1>测试标题</h1><h1>另一个大标题</h1><h2>二级</h2><h3>三级</h3><h4>四级</h4><p>正文。</p>",
        );
        assert_eq!(
            headings(&parsed.blocks),
            vec![
                (2, "另一个大标题"),
                (2, "二级"),
                (3, "三级"),
                (3, "四级"),
            ]
        );
        assert_eq!(parsed.kind, ContentKind::Article);
    }

    #[test]
    fn lists_quotes_tables_and_adjacent_em_captions() {
        let list = parse_content(
            "清单",
            "<ul><li>一</li><li>二<ul><li>二点一</li></ul></li><li>三</li></ul>",
        );
        assert_eq!(
            list.blocks,
            vec![Block::List {
                ordered: false,
                items: vec!["一".into(), "二".into(), "二点一".into(), "三".into()],
            }]
        );
        assert_eq!(list.kind, ContentKind::Article);

        let ordered = parse_content("步骤", "<ol><li>第一步</li><li>第二步</li></ol>");
        assert_eq!(
            ordered.blocks,
            vec![Block::List {
                ordered: true,
                items: vec!["第一步".into(), "第二步".into()],
            }]
        );

        let quote = parse_content(
            "引用",
            "<blockquote><p>第一段引用。</p><p>第二段引用。</p></blockquote>",
        );
        assert_eq!(
            quote.blocks,
            vec![Block::Quote {
                text: "第一段引用。\n第二段引用。".into()
            }]
        );
        assert_eq!(quote.kind, ContentKind::Short);

        let table = parse_content(
            "价格表",
            "<table><caption>价格</caption><tr><th>名称</th><th>价格</th></tr><tr><td>苹果</td><td>3 元</td></tr></table><h2>说明</h2><p>以上为示例。</p>",
        );
        assert_eq!(
            block_kinds(&table.blocks),
            vec!["p", "p", "p", "h", "p"]
        );
        assert_eq!(
            paragraph_texts(&table.blocks),
            vec!["价格", "名称 | 价格", "苹果 | 3 元", "以上为示例。"]
        );
        assert_eq!(table.kind, ContentKind::Article);

        let em = parse_content(
            "图片",
            "<p><img src=\"https://cdn.example.com/x.jpg\"><em>图注文字</em></p>",
        );
        assert_eq!(
            em.blocks,
            vec![Block::Image {
                url: "https://cdn.example.com/x.jpg".into(),
                caption: Some("图注文字".into()),
            }]
        );
        assert_eq!(em.images[0].caption.as_deref(), Some("图注文字"));
    }

    // -----------------------------------------------------------------------
    // Short posts
    // -----------------------------------------------------------------------

    #[test]
    fn short_post_with_repeated_title_dedupes_body() {
        let title = "为什么记得住旋律，却总是忘记歌词？";
        let content = "<p>为什么记得住旋律，却总是忘记歌词？旋律和语言走的是两条不同的记忆通路。</p><p>下次再忘词时，先哼一遍副歌。</p>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::Short);
        assert_eq!(
            paragraph_texts(&parsed.blocks),
            vec![
                "旋律和语言走的是两条不同的记忆通路。",
                "下次再忘词时，先哼一遍副歌。",
            ]
        );
        assert!(parsed.images.is_empty());
        assert!(parsed.summary.is_empty());
        assert!(!parsed.link_only);
        assert!(parsed.has_readable_content);
        assert_eq!(parsed.title, title); // title is shown once, only in the header
    }

    #[test]
    fn repeated_title_dedupe_ignores_punctuation_and_whitespace() {
        let title = "为什么记得住旋律，却总是忘记歌词？";
        let content = "<p>为什么 记得住旋律 却总是忘记歌词 旋律和语言走的是两条不同的记忆通路。</p>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::Short);
        assert_eq!(
            paragraph_texts(&parsed.blocks),
            vec!["旋律和语言走的是两条不同的记忆通路。"]
        );
    }

    #[test]
    fn short_post_with_title_as_separate_paragraph_stays_short() {
        let title = "今日早报：三件小事";
        let content = "<p>今日早报：三件小事</p><p>第一件小事是楼下新开了一家面包店，第二件是地铁终于准点了。</p>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::Short);
        assert_eq!(
            paragraph_texts(&parsed.blocks),
            vec!["第一件小事是楼下新开了一家面包店，第二件是地铁终于准点了。"]
        );
        assert!(parsed.summary.is_empty());
    }

    #[test]
    fn short_post_with_h1_title_stays_short() {
        let title = "为什么记得住旋律，却总是忘记歌词？";
        let content = "<h1>为什么记得住旋律，却总是忘记歌词？</h1><p>旋律和语言走的是两条不同的记忆通路，所以一段旋律可以在脑海里循环一整天。</p>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::Short);
        assert_eq!(block_kinds(&parsed.blocks), vec!["p"]);
        assert!(parsed.summary.is_empty());
    }

    #[test]
    fn short_post_without_repeated_title_and_two_paragraphs_is_short() {
        let title = "为什么记得住旋律，却总是忘记歌词？";
        let content = "<p>旋律和语言走的是两条不同的记忆通路。前者靠节奏、音高和情绪绑定，后者依赖语义和顺序。</p><p>下次再忘词时，先哼一遍副歌——旋律往往比文字更诚实。</p>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::Short);
        assert_eq!(parsed.blocks.len(), 2);
        assert!(parsed.summary.is_empty());
        assert!(parsed.has_readable_content);
    }

    // -----------------------------------------------------------------------
    // Link-only summaries and empty content
    // -----------------------------------------------------------------------

    #[test]
    fn single_short_paragraph_without_title_repeat_is_link_only() {
        let title = "街头观察";
        let content = "<p>城市里的树比去年多了一些，行道树的影子落在每个等红灯的人身上。</p>";
        let parsed = parse_content(title, content);
        assert_eq!(parsed.kind, ContentKind::LinkOnly);
        assert_eq!(
            parsed.summary,
            "城市里的树比去年多了一些，行道树的影子落在每个等红灯的人身上。"
        );
        assert!(parsed.blocks.is_empty());
        assert!(parsed.images.is_empty());
        assert!(parsed.links.is_empty());
        assert!(parsed.link_only);
        assert!(parsed.has_readable_content);
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://example.com/posts/1")
        );
        assert!(parsed.video.is_none());
    }

    #[test]
    fn link_only_with_read_more_anchor_and_summary_label() {
        let mut entry = base_entry();
        entry.title = "当相机只剩一颗快门按钮".into();
        entry.url = "https://www.ifanr.com/0001".into();
        entry.author = "江禾".into();
        entry.feed = Some(Feed {
            id: 3,
            title: "爱范儿".into(),
            site_url: "https://www.ifanr.com".into(),
            ..Default::default()
        });
        entry.content = r#"
            <p>摘要：据爱范儿报道，一家影像公司正在测试一种只保留快门按钮的相机原型。</p>
            <p>该原型取消了模式转盘、回放键与大部分菜单。</p>
            <p><a href="https://www.ifanr.com/0001">阅读原文 →</a></p>
        "#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::LinkOnly);
        assert_eq!(
            parsed.summary,
            "据爱范儿报道，一家影像公司正在测试一种只保留快门按钮的相机原型。\n\n该原型取消了模式转盘、回放键与大部分菜单。"
        );
        assert!(parsed.blocks.is_empty());
        assert!(parsed.images.is_empty());
        assert!(parsed.links.is_empty(), "read-more CTA must not be a body link");
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://www.ifanr.com/0001")
        );
        assert!(parsed.has_readable_content);
        assert!(parsed.link_only);
        assert_eq!(parsed.meta_line(), "爱范儿 · 江禾 · 12 小时前");
        assert_eq!(parsed.copyright, "内容来自 爱范儿，版权归原作者所有");
    }

    #[test]
    fn link_only_without_external_url_stays_link_only_for_unavailable_state() {
        let mut entry = base_entry();
        entry.title = "当相机只剩一颗快门按钮".into();
        entry.url = String::new();
        entry.content = "<p>据爱范儿报道，一家影像公司正在测试一种只保留快门按钮的相机原型，试图把拍摄决策重新交还给使用者。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::LinkOnly);
        assert_eq!(parsed.external_url, None);
        assert_eq!(
            parsed.summary,
            "据爱范儿报道，一家影像公司正在测试一种只保留快门按钮的相机原型，试图把拍摄决策重新交还给使用者。"
        );
        assert!(parsed.link_only);
        assert!(parsed.has_readable_content);
        // The external URL is unavailable, but the excerpt is still shown.
        assert!(parsed.summary.len() > 30);
    }

    #[test]
    fn link_only_summary_wrapper_truncated_excerpt_and_english_label() {
        let wrapped = parse_content(
            "一篇摘要",
            r#"<div class="entry-summary"><p>第一段摘要文字。</p><p>第二段摘要文字。</p></div>"#,
        );
        assert_eq!(wrapped.kind, ContentKind::LinkOnly);
        assert_eq!(wrapped.summary, "第一段摘要文字。\n\n第二段摘要文字。");

        let truncated = parse_content("一篇摘要", "<p>第一段摘要文字。</p><p>第二段摘要文字……</p>");
        assert_eq!(truncated.kind, ContentKind::LinkOnly);
        assert_eq!(truncated.summary, "第一段摘要文字。\n\n第二段摘要文字……");

        let english = parse_content(
            "An article",
            "<p>Summary: A short English summary that describes the linked article.</p>",
        );
        assert_eq!(english.kind, ContentKind::LinkOnly);
        assert_eq!(
            english.summary,
            "A short English summary that describes the linked article."
        );
    }

    #[test]
    fn read_more_link_only_means_no_summary_and_empty() {
        let parsed = parse_content(
            "只有链接",
            r#"<p><a href="https://example.com/posts/1">阅读原文</a></p>"#,
        );
        assert_eq!(parsed.kind, ContentKind::Empty);
        assert!(!parsed.has_readable_content);
        assert!(parsed.blocks.is_empty());
        assert!(parsed.summary.is_empty());
        assert!(!parsed.link_only);
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://example.com/posts/1")
        );
    }

    #[test]
    fn empty_body_is_empty_and_keeps_metadata_for_the_state_card() {
        let entry = base_entry();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Empty);
        assert_eq!(parsed.title, "测试标题");
        assert_eq!(parsed.source, "示例来源");
        assert_eq!(parsed.author, "林川");
        assert_eq!(parsed.published_at_label, "12 小时前");
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://example.com/posts/1")
        );
        assert_eq!(parsed.copyright, "内容来自 示例来源，版权归原作者所有");
        assert!(!parsed.has_readable_content);
        assert!(!parsed.link_only);
        assert!(parsed.blocks.is_empty());
        assert!(parsed.images.is_empty());
        assert!(parsed.video.is_none());
        assert!(parsed.summary.is_empty());
        assert!(parsed.links.is_empty());
        assert_eq!(parsed.meta_line(), "示例来源 · 林川 · 12 小时前");
    }

    #[test]
    fn title_only_or_noise_only_bodies_are_empty() {
        let title = "测试标题";
        for content in [
            "<p>测试标题</p>",
            "<h1>测试标题</h1>",
            "<script>var secret = 1;</script><style>p { color: red; }</style>",
            "   &nbsp;  ",
        ] {
            let parsed = parse_content(title, content);
            assert_eq!(parsed.kind, ContentKind::Empty, "content={content}");
            assert!(parsed.blocks.is_empty(), "content={content}");
            assert!(!parsed.has_readable_content, "content={content}");
        }
    }

    #[test]
    fn title_and_metadata_fall_back_without_empty_separators() {
        // Empty title → source label.
        let mut entry = base_entry();
        entry.title = String::new();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.title, "示例来源");

        // Empty title and no feed → external URL.
        let mut entry = base_entry();
        entry.title = String::new();
        entry.feed = None;
        entry.content = "<h2>小标题</h2><p>正文。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.title, "https://example.com/posts/1");
        assert_eq!(parsed.source, "");
        assert_eq!(parsed.author, "林川");

        // Feed title missing → site host fallback.
        let mut entry = base_entry();
        entry.title = String::new();
        entry.feed = Some(Feed {
            id: 1,
            title: "  ".into(),
            site_url: "https://www.example.org/section".into(),
            ..Default::default()
        });
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.source, "example.org");
        assert_eq!(parsed.title, "example.org");
        assert_eq!(home_meta(&entry, fixed_now()), "example.org · 林川 · 12 小时前");

        // Everything missing → safe defaults, no stray separators.
        let entry = Entry::default();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.title, "未命名文章");
        assert_eq!(parsed.source, "");
        assert_eq!(parsed.author, "");
        assert_eq!(parsed.published_at_label, "");
        assert_eq!(parsed.meta_line(), "");
        assert_eq!(parsed.external_url, None);
        assert_eq!(parsed.copyright, "版权归原作者所有");
        assert_eq!(parsed.kind, ContentKind::Empty);
        assert!(!parsed.has_readable_content);
    }

    #[test]
    fn unsafe_entry_url_is_rejected_and_title_does_not_leak_it() {
        let mut entry = base_entry();
        entry.title = String::new();
        entry.url = "javascript:alert(1)".into();
        entry.content = "<h2>小标题</h2><p>正文。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.external_url, None);
        assert_eq!(parsed.title, "示例来源");
        assert_eq!(parsed.source, "示例来源");
        assert!(!format!("{parsed:?}").contains("javascript:"));

        let mut entry = base_entry();
        entry.url = "data:text/html,<script>alert(1)</script>".into();
        assert_eq!(parse_entry(&entry, fixed_now()).external_url, None);
    }

    #[test]
    fn feed_credentials_are_not_leaked_into_output() {
        let mut entry = base_entry();
        entry.title = "长文".into();
        entry.author = "林川".into();
        entry.feed = Some(Feed {
            id: 7,
            title: String::new(),
            site_url: String::new(),
            feed_url: "https://user:supersecret@feeds.example.com/private.xml?token=abc123".into(),
            ..Default::default()
        });
        entry.content = "<p>一篇足够长的正文，用来确认输出里不会带上订阅源的认证信息。</p><p>第二段内容。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.source, "feeds.example.com");
        assert_eq!(parsed.title, "长文");
        let dump = format!("{:?} {:?}", parsed, home_meta(&entry, fixed_now()));
        assert!(!dump.contains("supersecret"));
        assert!(!dump.contains("token=abc123"));
        assert!(!dump.contains("user:"));
    }

    // -----------------------------------------------------------------------
    // Galleries
    // -----------------------------------------------------------------------

    #[test]
    fn gallery_with_five_images_keeps_order_intro_and_captions() {
        let mut entry = base_entry();
        entry.title = "在川西守候三天，等到了贡嘎的日照金山".into();
        entry.content = r#"
            <p>第三次上到垭口，云层终于在东边裂开一道缝。</p>
            <figure><img src="https://cdn.example.com/g1.jpg" alt="山脊"><figcaption>清晨六点，第一束光落在山脊上</figcaption></figure>
            <figure><img src="https://cdn.example.com/g2.jpg" alt="云海"><figcaption>云海散开，山体露出轮廓</figcaption></figure>
            <p><img src="https://cdn.example.com/g3.jpg" alt="垭口背阴处还留着残雪"></p>
            <p><img src="https://cdn.example.com/g4.jpg" alt="下撤路上的溪谷"></p>
            <p><img src="https://cdn.example.com/g5.jpg" alt="回程时，山谷重新被云填满"></p>
        "#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Gallery);
        assert_eq!(block_kinds(&parsed.blocks), vec!["p", "image", "image", "image", "image", "image"]);
        assert_eq!(
            paragraph_texts(&parsed.blocks),
            vec!["第三次上到垭口，云层终于在东边裂开一道缝。"]
        );
        assert_eq!(
            image_blocks(&parsed.blocks),
            vec![
                ("https://cdn.example.com/g1.jpg", Some("清晨六点，第一束光落在山脊上")),
                ("https://cdn.example.com/g2.jpg", Some("云海散开，山体露出轮廓")),
                ("https://cdn.example.com/g3.jpg", Some("垭口背阴处还留着残雪")),
                ("https://cdn.example.com/g4.jpg", Some("下撤路上的溪谷")),
                ("https://cdn.example.com/g5.jpg", Some("回程时，山谷重新被云填满")),
            ]
        );
        assert_eq!(parsed.images.len(), 5);
        assert!(parsed.has_readable_content);
        assert!(!parsed.link_only);
        assert!(parsed.video.is_none());
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/g1.jpg")
        );
    }

    #[test]
    fn gallery_thresholds_fall_back_to_article() {
        let img = |name: &str| {
            format!(r#"<img src="https://cdn.example.com/{name}.jpg" alt="{name}">"#)
        };
        let two_short = format!("<p>简短导语。</p>{} {}", img("a"), img("b"));
        assert_eq!(parse_content("图集", &two_short).kind, ContentKind::Gallery);

        let two_long = format!(
            "<p>{}</p>{} {}",
            "这是一段相当长的正文，用来把内容推离图集阈值。".repeat(6),
            img("a"),
            img("b")
        );
        assert_eq!(parse_content("图集", &two_long).kind, ContentKind::Article);

        // Short headings are allowed in a gallery when the text stays small.
        let three_with_heading = format!(
            "<h2>标题</h2><p>短导语。</p>{} {} {}",
            img("a"),
            img("b"),
            img("c")
        );
        assert_eq!(
            parse_content("图集", &three_with_heading).kind,
            ContentKind::Gallery
        );

        let three_long = format!(
            "<p>{}</p>{} {} {}",
            "很长的正文内容".repeat(80),
            img("a"),
            img("b"),
            img("c")
        );
        assert_eq!(parse_content("图集", &three_long).kind, ContentKind::Article);

        // A list makes it a structured article even with several images.
        let three_with_list = format!(
            "<p>短导语。</p><ul><li>一</li><li>二</li></ul>{} {} {}",
            img("a"),
            img("b"),
            img("c")
        );
        assert_eq!(
            parse_content("图集", &three_with_list).kind,
            ContentKind::Article
        );
    }

    #[test]
    fn gallery_wins_over_inline_video_link_but_entry_url_video_wins_gallery() {
        let mut images = String::new();
        for index in 1..=5 {
            images.push_str(&format!(
                r#"<img src="https://cdn.example.com/g{index}.jpg" alt="图 {index}">"#
            ));
        }
        let content = format!(
            r#"<p>短导语。</p>{images}<p><a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">相关视频</a></p>"#
        );
        let parsed = parse_content("图集", &content);
        assert_eq!(parsed.kind, ContentKind::Gallery);
        assert!(parsed.video.is_none());
        assert_eq!(parsed.images.len(), 5);
        assert!(parsed
            .links
            .iter()
            .any(|link| link.url == "https://www.youtube.com/watch?v=dQw4w9WgXcQ"));

        let mut entry = base_entry();
        entry.title = "图集".into();
        entry.url = "https://www.bilibili.com/video/BV1xx411c7mD".into();
        entry.content = content;
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        let video = parsed.video.as_ref().expect("video");
        assert!(!video.playable);
        assert!(video.is_link_only);
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://www.bilibili.com/video/BV1xx411c7mD")
        );
        assert_eq!(parsed.images.len(), 5);
    }

    #[test]
    fn duplicate_tracking_and_hidden_images_are_skipped() {
        let content = r#"
            <p><img src="https://cdn.example.com/a.jpg" alt="A"></p>
            <p><img src="https://cdn.example.com/a.jpg" alt="A again"></p>
            <p><img src="https://cdn.example.com/b.jpg" alt="B"></p>
            <p><img src="https://cdn.example.com/tracker.gif" width="1" height="1" alt=""></p>
            <p><img src="https://cdn.example.com/hidden.jpg" hidden alt=""></p>
            <p><img src="https://cdn.example.com/c.jpg" alt="C"></p>
            <p><img src="data:image/png;base64,AAAA" alt=""></p>
        "#;
        let parsed = parse_content("图集", content);
        assert_eq!(parsed.kind, ContentKind::Gallery);
        let urls: Vec<&str> = parsed.images.iter().map(|image| image.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://cdn.example.com/a.jpg",
                "https://cdn.example.com/b.jpg",
                "https://cdn.example.com/c.jpg",
            ]
        );
        assert_eq!(parsed.images[0].caption.as_deref(), Some("A"));
        assert!(paragraph_texts(&parsed.blocks).is_empty());
    }

    #[test]
    fn single_image_without_text_is_article_not_gallery_or_empty() {
        let parsed = parse_content(
            "一张图",
            "<p><img src=\"https://cdn.example.com/only.jpg\" alt=\"唯一\"></p>",
        );
        assert_eq!(parsed.kind, ContentKind::Article);
        assert!(parsed.has_readable_content);
        assert_eq!(parsed.images.len(), 1);
        assert_eq!(block_kinds(&parsed.blocks), vec!["image"]);
    }

    // -----------------------------------------------------------------------
    // Video
    // -----------------------------------------------------------------------

    #[test]
    fn youtube_iframe_is_playable_video_with_derived_cover() {
        let mut entry = base_entry();
        entry.title = "从江之岛到镰仓，坐一趟海边电车".into();
        entry.url = "https://example.com/posts/train".into();
        entry.content = r#"<p>从江之岛出发，沿着湘南海岸线一路坐到镰仓。</p><iframe src="https://www.youtube.com/embed/dQw4w9WgXcQ" allowfullscreen></iframe>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        assert!(parsed.has_readable_content);
        assert!(!parsed.link_only);
        let video = parsed.video.as_ref().expect("video");
        assert!(video.playable);
        assert!(!video.is_link_only);
        assert_eq!(
            video.embed_url.as_deref(),
            Some("https://www.youtube.com/embed/dQw4w9WgXcQ")
        );
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            video.poster_url.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );
        assert_eq!(video.duration, None);
        assert_eq!(block_kinds(&parsed.blocks), vec!["p", "video"]);
        assert_eq!(
            parsed.blocks[1],
            Block::Video {
                url: "https://www.youtube.com/embed/dQw4w9WgXcQ".into(),
                poster: None,
                playable: true,
            }
        );
        assert!(parsed.images.is_empty());
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );
    }

    #[test]
    fn video_element_source_poster_and_duration() {
        let mut entry = base_entry();
        entry.title = "视频：海边电车".into();
        entry.url = "https://example.com/posts/clip".into();
        entry.content = r#"<video poster="/img/poster.jpg" data-duration="PT8M36S" controls><source src="https://cdn.example.com/clip.webm" type="video/webm"><source src="https://cdn.example.com/clip.mp4" type="video/mp4"></video><p>说明文字。</p>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        let video = parsed.video.as_ref().expect("video");
        assert!(video.playable);
        assert_eq!(
            video.embed_url.as_deref(),
            Some("https://cdn.example.com/clip.webm")
        );
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://example.com/posts/clip")
        );
        assert_eq!(
            video.poster_url.as_deref(),
            Some("https://example.com/img/poster.jpg")
        );
        assert_eq!(video.duration.as_deref(), Some("08:36"));
        assert_eq!(block_kinds(&parsed.blocks), vec!["video", "p"]);
        assert_eq!(
            parsed.blocks[0],
            Block::Video {
                url: "https://cdn.example.com/clip.webm".into(),
                poster: Some("https://example.com/img/poster.jpg".into()),
                playable: true,
            }
        );
        assert!(parsed.images.is_empty(), "poster is not a body image");
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://example.com/img/poster.jpg")
        );
    }

    #[test]
    fn bilibili_iframe_and_body_text_duration() {
        let mut entry = base_entry();
        entry.title = "视频：海边电车".into();
        entry.url = "https://example.com/posts/clip".into();
        entry.content = r#"<p>视频时长：08:36，记录了沿途的小站。</p><iframe src="https://player.bilibili.com/player.html?bvid=BV1xx411c7mD"></iframe>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        let video = parsed.video.as_ref().expect("video");
        assert!(video.playable);
        assert_eq!(video.duration.as_deref(), Some("08:36"));
        assert_eq!(
            video.embed_url.as_deref(),
            Some("https://player.bilibili.com/player.html?bvid=BV1xx411c7mD")
        );
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://www.bilibili.com/video/BV1xx411c7mD")
        );
        assert_eq!(video.poster_url, None);
        assert!(paragraph_texts(&parsed.blocks)[0].contains("视频时长：08:36"));
    }

    #[test]
    fn video_entry_url_is_link_only_with_cover_and_description() {
        let mut entry = base_entry();
        entry.title = "从江之岛到镰仓，坐一趟海边电车".into();
        entry.url = "https://www.bilibili.com/video/BV1xx411c7mD".into();
        entry.content = r#"<p>从江之岛出发，沿着湘南海岸线一路坐到镰仓。</p><p>视频里记录了几个沿途的小站。</p><img src="https://i0.hdslb.com/cover.jpg" alt="封面">"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        assert_eq!(
            parsed.external_url.as_deref(),
            Some("https://www.bilibili.com/video/BV1xx411c7mD")
        );
        let video = parsed.video.as_ref().expect("video");
        assert!(!video.playable);
        assert!(video.is_link_only);
        assert_eq!(video.embed_url, None);
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://www.bilibili.com/video/BV1xx411c7mD")
        );
        assert_eq!(
            video.poster_url.as_deref(),
            Some("https://i0.hdslb.com/cover.jpg")
        );
        assert_eq!(block_kinds(&parsed.blocks), vec!["p", "p", "image"]);
        assert_eq!(parsed.images.len(), 1);
        assert!(parsed.has_readable_content);
        assert!(!parsed.link_only);
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://i0.hdslb.com/cover.jpg")
        );
    }

    #[test]
    fn content_video_anchor_is_link_only_with_derived_cover() {
        let mut entry = base_entry();
        entry.title = "这周看到一个很有意思的短片".into();
        entry.url = "https://example.com/posts/watch".into();
        entry.content = r#"<p>周末刷到一个介绍海边电车的短片，拍得很舒服。</p><p><a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">在 YouTube 上观看</a></p>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        assert!(!parsed.link_only);
        let video = parsed.video.as_ref().expect("video");
        assert!(!video.playable);
        assert!(video.is_link_only);
        assert_eq!(video.embed_url, None);
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            video.poster_url.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );
        assert_eq!(block_kinds(&parsed.blocks), vec!["p", "p"]);
        assert!(paragraph_texts(&parsed.blocks)[1].contains("在 YouTube 上观看"));
        assert_eq!(
            parsed.links,
            vec![LinkRef {
                text: "在 YouTube 上观看".into(),
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            }]
        );
        assert!(parsed.has_readable_content);
    }

    #[test]
    fn link_only_video_with_missing_external_url_keeps_one_unavailable_state() {
        let mut entry = base_entry();
        entry.title = "视频：海边电车".into();
        entry.url = String::new();
        entry.content = r#"<p>一段简短的说明。</p><p><a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">看视频</a></p>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        assert_eq!(parsed.external_url, None);
        let video = parsed.video.as_ref().expect("video");
        assert!(!video.playable);
        assert!(video.is_link_only);
        assert_eq!(video.embed_url, None);
        assert_eq!(video.source_url, None);
        assert_eq!(
            video.poster_url.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );
        assert!(parsed.has_readable_content);
        assert!(thumbnail_url(&entry).is_some());

        // Description only (no video anchor): still link-only, still readable.
        let mut entry = base_entry();
        entry.title = "视频：海边电车".into();
        entry.url = String::new();
        entry.content = "<p>一段简短的说明。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        assert!(parsed
            .video
            .as_ref()
            .is_some_and(|video| video.is_link_only && video.source_url.is_none()));
        assert!(parsed.has_readable_content);
        assert_eq!(
            parsed.blocks,
            vec![Block::Paragraph {
                text: "一段简短的说明。".into()
            }]
        );
    }

    #[test]
    fn bare_link_only_video_without_description_or_cover_is_not_readable() {
        for (title, content) in [("视频：海边电车", ""), ("海边电车", "<video></video>")] {
            let mut entry = base_entry();
            entry.title = title.into();
            entry.url = String::new();
            entry.content = content.into();
            let parsed = parse_entry(&entry, fixed_now());
            assert_eq!(parsed.kind, ContentKind::Video, "title={title}");
            let video = parsed.video.as_ref().expect("video");
            assert!(!video.playable, "title={title}");
            assert!(video.is_link_only, "title={title}");
            assert_eq!(video.source_url, None, "title={title}");
            assert_eq!(video.poster_url, None, "title={title}");
            assert!(!parsed.has_readable_content, "title={title}");
            assert!(parsed.blocks.is_empty(), "title={title}");
            assert_eq!(thumbnail_url(&entry), None, "title={title}");
        }
    }

    #[test]
    fn video_enclosure_is_playable_and_uses_external_url_for_original() {
        let mut entry = base_entry();
        entry.title = "本期节目".into();
        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/episode.mp4".into(),
            mime_type: "video/mp4".into(),
            size: None,
        });
        entry.content = "<p>这一期聊了聊内容解析。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        let video = parsed.video.as_ref().expect("video");
        assert!(video.playable);
        assert!(!video.is_link_only);
        assert_eq!(
            video.embed_url.as_deref(),
            Some("https://cdn.example.com/episode.mp4")
        );
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://example.com/posts/1")
        );
        assert_eq!(video.poster_url, None);
        assert_eq!(block_kinds(&parsed.blocks), vec!["p"]);
        assert!(parsed.has_readable_content);
        assert_eq!(thumbnail_url(&entry), None);
    }

    #[test]
    fn audio_enclosure_is_ignored() {
        let mut entry = base_entry();
        entry.title = "播客".into();
        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/episode.mp3".into(),
            mime_type: "audio/mpeg".into(),
            size: None,
        });
        entry.content = "<p>第一段节目介绍。</p><p>第二段节目介绍。</p>".into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Short);
        assert!(parsed.video.is_none());
        assert_eq!(thumbnail_url(&entry), None);
    }

    #[test]
    fn video_title_markers_and_non_markers() {
        let video_titles = [
            "视频：海边电车",
            "【视频】海边电车",
            "海边电车（视频）",
            "短视频 | 三分钟看懂",
            "Video: Seaside train",
            "Watch: Seaside train",
            "海边电车 | 视频",
        ];
        for title in video_titles {
            let mut entry = base_entry();
            entry.title = title.into();
            entry.content = "<p>一段介绍文字。</p>".into();
            let parsed = parse_entry(&entry, fixed_now());
            assert_eq!(parsed.kind, ContentKind::Video, "title={title}");
            let video = parsed.video.as_ref().expect("video");
            assert!(!video.playable && video.is_link_only, "title={title}");
            assert_eq!(
                video.source_url.as_deref(),
                Some("https://example.com/posts/1"),
                "title={title}"
            );
        }

        let article_titles = ["如何剪辑视频", "视频教程：从零开始", "Video games are changing"];
        for title in article_titles {
            let mut entry = base_entry();
            entry.title = title.into();
            entry.content = "<h2>正文标题</h2><p>这里是一段带结构的正文内容，用来确认它不会被误判成视频。</p>".into();
            let parsed = parse_entry(&entry, fixed_now());
            assert_eq!(parsed.kind, ContentKind::Article, "title={title}");
            assert!(parsed.video.is_none(), "title={title}");
        }
    }

    #[test]
    fn vimeo_iframe_is_playable_and_unknown_iframe_is_dropped() {
        let mut entry = base_entry();
        entry.title = "一支短片".into();
        entry.url = "https://example.com/posts/vimeo".into();
        entry.content = r#"<iframe src="https://player.vimeo.com/video/123456"></iframe><p>短片说明。</p>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        let video = parsed.video.as_ref().expect("video");
        assert!(video.playable);
        assert_eq!(
            video.embed_url.as_deref(),
            Some("https://player.vimeo.com/video/123456")
        );
        assert_eq!(video.source_url.as_deref(), Some("https://vimeo.com/123456"));

        let mut entry = base_entry();
        entry.title = "地图".into();
        entry.url = "https://example.com/posts/map".into();
        entry.content = r#"<iframe src="https://maps.example.com/embed"></iframe><h2>小标题</h2><p>正文内容。</p>"#.into();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Article);
        assert!(parsed.video.is_none());
        assert_eq!(
            parsed.blocks,
            vec![
                Block::Heading {
                    level: 2,
                    text: "小标题".into()
                },
                Block::Paragraph {
                    text: "正文内容。".into()
                },
            ]
        );
    }

    #[test]
    fn direct_video_file_entry_url_is_link_only_video() {
        let mut entry = base_entry();
        entry.title = "一段视频".into();
        entry.url = "https://cdn.example.com/clip.mp4".into();
        entry.content = String::new();
        let parsed = parse_entry(&entry, fixed_now());
        assert_eq!(parsed.kind, ContentKind::Video);
        let video = parsed.video.as_ref().expect("video");
        assert!(!video.playable);
        assert!(video.is_link_only);
        assert_eq!(video.embed_url, None);
        assert_eq!(
            video.source_url.as_deref(),
            Some("https://cdn.example.com/clip.mp4")
        );
        assert_eq!(video.poster_url, None);
        assert!(!parsed.has_readable_content);
        assert_eq!(thumbnail_url(&entry), None);
    }

    // -----------------------------------------------------------------------
    // Thumbnail, title line count, time label and home meta
    // -----------------------------------------------------------------------

    #[test]
    fn thumbnail_prefers_image_enclosure_and_ignores_non_image_enclosures() {
        let mut entry = base_entry();
        entry.content = r#"<p>正文。</p><img src="https://cdn.example.com/body.jpg" alt="正文图">"#.into();

        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/enclosure.jpg".into(),
            mime_type: "image/jpeg".into(),
            size: None,
        });
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/enclosure.jpg")
        );

        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/episode.mp4".into(),
            mime_type: "video/mp4".into(),
            size: None,
        });
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/body.jpg")
        );

        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/episode.mp3".into(),
            mime_type: "audio/mpeg".into(),
            size: None,
        });
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/body.jpg")
        );

        // Generic MIME plus image extension counts as an image.
        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/cover.jpg".into(),
            mime_type: String::new(),
            size: None,
        });
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/cover.jpg")
        );

        // Extensionless URL with non-image MIME is ignored.
        entry.enclosure = Some(Enclosure {
            url: "https://cdn.example.com/download".into(),
            mime_type: "application/pdf".into(),
            size: None,
        });
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/body.jpg")
        );
    }

    #[test]
    fn thumbnail_scans_body_images_lazily_and_skips_junk() {
        let mut entry = base_entry();
        entry.content = r#"
            <p><img src="data:image/gif;base64,AAAA" alt="placeholder"></p>
            <p><img src="https://tracker.example.com/pixel.gif" width="1" height="1" alt=""></p>
            <noscript><img src="https://cdn.example.com/noscript.jpg" alt=""></noscript>
            <script>var img = "<img src='https://cdn.example.com/script.jpg'>";</script>
            <p><img data-src="/img/lazy.jpg" src="/img/placeholder.png" alt="懒加载"></p>
        "#.into();
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://example.com/img/lazy.jpg")
        );

        entry.content = r#"<p><img srcset="https://cdn.example.com/small.jpg 480w, https://cdn.example.com/large.jpg 960w" alt=""></p>"#.into();
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/small.jpg")
        );

        entry.content = "<p>没有图片。</p>".into();
        assert_eq!(thumbnail_url(&entry), None);
    }

    #[test]
    fn thumbnail_uses_video_poster_or_youtube_cover() {
        let mut entry = base_entry();
        entry.url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into();
        entry.content = String::new();
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );

        let mut entry = base_entry();
        entry.url = "https://example.com/posts/clip".into();
        entry.content = r#"<p>说明。</p><video poster="https://cdn.example.com/poster.jpg" src="https://cdn.example.com/clip.mp4"></video>"#.into();
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/poster.jpg")
        );

        let mut entry = base_entry();
        entry.url = "https://example.com/posts/watch".into();
        entry.content = r#"<p>说明。</p><a href="https://youtu.be/dQw4w9WgXcQ">视频</a>"#.into();
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );

        // A body image wins over the derived YouTube cover.
        let mut entry = base_entry();
        entry.url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into();
        entry.content = r#"<img src="https://cdn.example.com/thumb.jpg" alt="">"#.into();
        assert_eq!(
            thumbnail_url(&entry).as_deref(),
            Some("https://cdn.example.com/thumb.jpg")
        );
    }

    #[test]
    fn title_line_count_estimates_one_or_two_lines() {
        assert_eq!(title_line_count("", false), 1);
        assert_eq!(title_line_count("短标题", false), 1);
        assert_eq!(title_line_count("短标题", true), 1);
        assert_eq!(title_line_count("  短\n标题  ", false), 1);

        // 18 full-width characters: 1 line full-width, 2 lines beside a thumb.
        let eighteen = "在川西守候三天，等到了贡嘎的日照金山";
        assert_eq!(title_line_count(eighteen, false), 1);
        assert_eq!(title_line_count(eighteen, true), 2);
        let nineteen = format!("{eighteen}啊");
        assert_eq!(title_line_count(&nineteen, false), 2);

        // Mixed ASCII + CJK: fits one full-width line, needs two beside a thumb.
        let mixed = "AI 时代的七个小组件和它们背后的故事";
        assert_eq!(title_line_count(mixed, false), 1);
        assert_eq!(title_line_count(mixed, true), 2);

        assert_eq!(title_line_count("AI news", true), 1);
        assert_eq!(
            title_line_count(
                "This is a fairly long English title that should need two lines",
                false
            ),
            2
        );
        assert_eq!(title_line_count(&"长".repeat(40), true), 2);
    }

    #[test]
    fn published_label_covers_relative_and_calendar_forms() {
        let now = fixed_now();
        let mut entry = base_entry();
        let set = |entry: &mut Entry, published: DateTime<Local>| {
            entry.published_at = published.to_rfc3339();
            entry.created_at.clear();
        };

        set(&mut entry, now - TimeDelta::seconds(30));
        assert_eq!(published_label(&entry, now), "刚刚");
        set(&mut entry, now + TimeDelta::minutes(5));
        assert_eq!(published_label(&entry, now), "刚刚");
        set(&mut entry, now - TimeDelta::seconds(60));
        assert_eq!(published_label(&entry, now), "1 分钟前");
        set(&mut entry, now - TimeDelta::minutes(59));
        assert_eq!(published_label(&entry, now), "59 分钟前");
        set(&mut entry, now - TimeDelta::minutes(60));
        assert_eq!(published_label(&entry, now), "1 小时前");
        set(&mut entry, now - TimeDelta::hours(23));
        assert_eq!(published_label(&entry, now), "23 小时前");
        set(&mut entry, now - TimeDelta::hours(24));
        assert_eq!(published_label(&entry, now), "昨天");
        set(&mut entry, local_dt(2026, 12, 15, 0, 0, 0));
        assert_eq!(published_label(&entry, now), "昨天");
        set(&mut entry, local_dt(2026, 12, 14, 23, 0, 0));
        assert_eq!(published_label(&entry, now), "12月14日");
        set(&mut entry, local_dt(2026, 12, 10, 0, 0, 0));
        assert_eq!(published_label(&entry, now), "12月10日");
        set(&mut entry, local_dt(2025, 12, 31, 12, 0, 0));
        assert_eq!(published_label(&entry, now), "2025年12月31日");

        // Naive timestamps are interpreted in the local timezone.
        entry.published_at = "2026-12-15 22:00:00".into();
        assert_eq!(published_label(&entry, now), "12 小时前");
        entry.published_at = "2026-12-10".into();
        assert_eq!(published_label(&entry, now), "12月10日");

        // Empty/unparseable → empty label; created_at is the fallback.
        entry.published_at = "not a date".into();
        entry.created_at.clear();
        assert_eq!(published_label(&entry, now), "");
        entry.created_at = (now - TimeDelta::minutes(5)).to_rfc3339();
        assert_eq!(published_label(&entry, now), "5 分钟前");
        entry.published_at = (now - TimeDelta::hours(2)).to_rfc3339();
        assert_eq!(published_label(&entry, now), "2 小时前");
    }

    #[test]
    fn home_meta_omits_missing_parts_and_separators() {
        let now = fixed_now();
        let mut entry = base_entry();
        assert_eq!(home_meta(&entry, now), "示例来源 · 林川 · 12 小时前");

        entry.author = "  ".into();
        assert_eq!(home_meta(&entry, now), "示例来源 · 12 小时前");

        entry.author = " 林 川 ".into();
        entry.published_at.clear();
        entry.created_at.clear();
        assert_eq!(home_meta(&entry, now), "示例来源 · 林 川");

        entry.author.clear();
        assert_eq!(home_meta(&entry, now), "示例来源");

        entry.feed = None;
        assert_eq!(home_meta(&entry, now), "");

        entry.author = "林川".into();
        assert_eq!(home_meta(&entry, now), "林川");

        entry.author.clear();
        entry.created_at = (now - TimeDelta::minutes(5)).to_rfc3339();
        assert_eq!(home_meta(&entry, now), "5 分钟前");
    }

    #[test]
    fn meta_line_matches_home_meta_and_kind_identifiers() {
        let entry = base_entry();
        let now = fixed_now();
        let parsed = parse_entry(&entry, now);
        assert_eq!(parsed.meta_line(), home_meta(&entry, now));
        assert_eq!(ContentKind::Article.as_str(), "article");
        assert_eq!(ContentKind::Short.as_str(), "short");
        assert_eq!(ContentKind::Gallery.as_str(), "gallery");
        assert_eq!(ContentKind::Video.as_str(), "video");
        assert_eq!(ContentKind::LinkOnly.as_str(), "link_only");
        assert_eq!(ContentKind::Empty.as_str(), "empty");
        assert_eq!(ContentKind::default(), ContentKind::Article);
    }
}
