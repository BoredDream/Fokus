//! Shared data types for the Fokus client.
//!
//! Miniflux payloads intentionally deserialize only the fields Fokus needs.
//! The feed object from Miniflux can contain upstream credentials (`cookie`,
//! `username`, `password`); those fields are never declared, so they are
//! discarded at the serde boundary and can never be cached, logged, or shown.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub is_admin: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct Category {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub feed_count: Option<i64>,
    #[serde(default)]
    pub total_unread: Option<i64>,
}

/// Safe subset of a Miniflux feed. Never add upstream credential fields here.
#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct Feed {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub site_url: String,
    #[serde(default)]
    pub feed_url: String,
    #[serde(default)]
    pub category: Option<Category>,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct Enclosure {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub size: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    #[serde(default)]
    pub feed_id: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub changed_at: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub reading_time: i64,
    #[serde(default)]
    pub enclosure: Option<Enclosure>,
    #[serde(default)]
    pub feed: Option<Feed>,
}

impl Entry {
    pub fn is_read(&self) -> bool {
        self.status.eq_ignore_ascii_case("read")
    }

    pub fn effective_feed(&self) -> Option<&Feed> {
        self.feed.as_ref()
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct EntriesPage {
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct FeedsCounters {
    #[serde(default)]
    pub reads: std::collections::HashMap<String, i64>,
    #[serde(default)]
    pub unreads: std::collections::HashMap<String, i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CreateFeedResult {
    #[serde(default)]
    pub feed_id: i64,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ImportResult {
    #[serde(default)]
    pub message: String,
}

/// Where the article list is scoped.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    All,
    Feed(i64),
    Starred,
}

impl Scope {
    pub fn feed_id(&self) -> Option<i64> {
        match self {
            Scope::Feed(id) => Some(*id),
            _ => None,
        }
    }
}
