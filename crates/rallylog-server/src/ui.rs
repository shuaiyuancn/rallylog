//! What every page shares: the design system, the bar at the top, and the
//! small parts that more than one page shows.

use axum::http::header;
use axum::response::IntoResponse;
use maud::{DOCTYPE, Html as MaudHtml, html};

use crate::summary::{Rally, clock};

const STYLE: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/app.css"));
const SCRIPT: MaudHtml = MaudHtml::from_already_escaped_const(include_str!("../assets/app.js"));

/// The place in the bar at the top, and how wide the page is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Games,
    Across,
    Reports,
    /// A page below the games.
    Game,
    /// The same, with room for a video.
    Review,
}

pub(crate) fn layout(title: &str, page: Page, body: &MaudHtml) -> MaudHtml {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " - rallylog" }
                link rel="icon" type="image/svg+xml" href="/assets/icon.svg";
                link rel="preload" href="/assets/figtree-latin.woff2" as="font" type="font/woff2" crossorigin;
                style { (STYLE) }
            }
            body {
                header .top {
                    nav aria-label="Main" {
                        a .brand href="/" { (logo()) span { "rallylog" } }
                        a href="/" aria-current=[(page == Page::Games).then_some("page")] { "Games" }
                        a href="/summary" aria-current=[(page == Page::Across).then_some("page")] { "Across sessions" }
                        a href="/reports" aria-current=[(page == Page::Reports).then_some("page")] { "Reports" }
                    }
                }
                main .full[page == Page::Review] { (body) }
                script { (SCRIPT) }
            }
        }
    }
}

/// A shuttlecock. The tab shows the same one, from `icon.svg`.
fn logo() -> MaudHtml {
    html! {
        svg viewBox="0 0 24 24" aria-hidden="true" {
            rect width="24" height="24" rx="6" {}
            path d="M5.5 6h13L15 14.5H9ZM10 6l1 8.5M14 6l-1 8.5M9 14.5v1.25a3 3 0 0 0 6 0V14.5" {}
        }
    }
}

pub(crate) async fn icon() -> impl IntoResponse {
    file("image/svg+xml", include_bytes!("../assets/icon.svg"))
}

pub(crate) async fn font_latin() -> impl IntoResponse {
    file(
        "font/woff2",
        include_bytes!("../assets/fonts/figtree-latin.woff2"),
    )
}

pub(crate) async fn font_latin_ext() -> impl IntoResponse {
    file(
        "font/woff2",
        include_bytes!("../assets/fonts/figtree-latin-ext.woff2"),
    )
}

fn file(kind: &'static str, bytes: &'static [u8]) -> impl IntoResponse {
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, "public, max-age=604800"),
    ];
    (headers, bytes)
}

/// The way back up. The last part is the page itself.
pub(crate) fn crumbs(parents: &[(&str, &str)], current: &str) -> MaudHtml {
    html! {
        nav .crumbs aria-label="Breadcrumbs" {
            ol {
                @for (url, name) in parents { li { a href=(url) { (name) } } }
                li aria-current="page" { (current) }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Tone {
    Info,
    Warning,
    Failed,
}

/// A message that stays until its cause is gone.
pub(crate) fn banner(tone: Tone, content: &MaudHtml) -> MaudHtml {
    let (class, shape) = match tone {
        Tone::Info => (
            "banner",
            "M8 7.5v3.5M8 5v.01M14.25 8A6.25 6.25 0 1 1 1.75 8a6.25 6.25 0 0 1 12.5 0Z",
        ),
        Tone::Warning => (
            "banner warning",
            "M8 6.25v3M8 11.5v.01M7.1 2.3 1.4 12.2a1 1 0 0 0 .9 1.55h11.4a1 1 0 0 0 .9-1.55L8.9 2.3a1.05 1.05 0 0 0-1.8 0Z",
        ),
        Tone::Failed => (
            "banner failed",
            "M10 6 6 10M6 6l4 4M14.25 8A6.25 6.25 0 1 1 1.75 8a6.25 6.25 0 0 1 12.5 0Z",
        ),
    };
    html! {
        div class=(class) {
            svg .icon viewBox="0 0 16 16" aria-hidden="true" { path d=(shape) {} }
            div { (content) }
        }
    }
}

/// A stored time, such as 2026-12-31T11:08:43.123Z. A script puts it in the
/// reader's own time.
pub(crate) fn time(stored: &str) -> MaudHtml {
    let minutes = stored.get(..16).unwrap_or(stored).replace('T', " ");
    html! { time datetime=(stored) { (minutes) " UTC" } }
}

pub(crate) fn duration(seconds: Option<f64>) -> String {
    seconds.map_or_else(|| "-".to_owned(), clock)
}

/// The rallies as they lie in the video. The numbers are in the text beside it.
pub(crate) fn timeline(rallies: &[Rally], duration_s: f64) -> MaudHtml {
    let place = |s: f64| format!("{:.2}", 1000.0 * s / duration_s.max(1.0));
    html! {
        svg .timeline viewBox="0 0 1000 10" preserveAspectRatio="none" aria-hidden="true" {
            @for rally in rallies {
                rect .unchecked[rally.suggested] x=(place(rally.start_s))
                    width=(place(rally.end_s - rally.start_s)) height="10" {}
            }
        }
    }
}
