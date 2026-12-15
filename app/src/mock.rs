//! Temporary mock data for the first home-screen slice.
//!
//! The sample rows mirror `design/screens/home.png`; they are not connected to
//! Miniflux and contain no real account data.

use crate::Article;

pub fn home_articles() -> Vec<Article> {
    vec![
        Article {
            id: 1,
            title: "给手机做减法，我只留下了七个小组件".into(),
            meta: "少数派 · 林川 · 8 分钟前".into(),
            read: false,
            icon_kind: 0,
            thumb_kind: 0,
            badge_text: "".into(),
            title_lines: 1,
        },
        Article {
            id: 2,
            title: "从江之岛到镰仓，坐一趟海边电车".into(),
            meta: "哔哩哔哩 · 岛屿漫游 · 26 分钟前".into(),
            read: false,
            icon_kind: 1,
            thumb_kind: 1,
            badge_text: "08:36".into(),
            title_lines: 2,
        },
        Article {
            id: 3,
            title: "为什么 SQLite 只需要一个文件？".into(),
            meta: "稀土掘金 · 阿澈 · 48 分钟前".into(),
            read: true,
            icon_kind: 2,
            thumb_kind: 0,
            badge_text: "".into(),
            title_lines: 1,
        },
        Article {
            id: 4,
            title: "在川西守候三天，等到了贡嘎的日照金山".into(),
            meta: "图虫 · 山野来信 · 1 小时前".into(),
            read: false,
            icon_kind: 3,
            thumb_kind: 2,
            badge_text: "12".into(),
            title_lines: 2,
        },
        Article {
            id: 5,
            title: "为什么记得住旋律，却总是忘记歌词？".into(),
            meta: "果壳 · 迟夏 · 2 小时前".into(),
            read: false,
            icon_kind: 4,
            thumb_kind: 0,
            badge_text: "".into(),
            title_lines: 1,
        },
        Article {
            id: 6,
            title: "从离线地图到音乐库，这周的开源精选".into(),
            meta: "HelloGitHub · 小黑 · 3 小时前".into(),
            read: false,
            icon_kind: 5,
            thumb_kind: 0,
            badge_text: "".into(),
            title_lines: 1,
        },
        Article {
            id: 7,
            title: "当相机只剩一颗快门按钮".into(),
            meta: "爱范儿 · 江禾 · 4 小时前".into(),
            read: true,
            icon_kind: 6,
            thumb_kind: 0,
            badge_text: "".into(),
            title_lines: 1,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_fixture_matches_reference_shape() {
        let articles = home_articles();
        assert_eq!(articles.len(), 7);
        assert_eq!(articles.iter().filter(|a| a.read).count(), 2);
        assert_eq!(articles.iter().filter(|a| a.thumb_kind > 0).count(), 2);
        assert_eq!(articles.iter().filter(|a| a.icon_kind >= 0).count(), 7);
    }
}
