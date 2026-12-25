//! Headlines from feeds the user can choose.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use rs_ui::{
    field::{Field, Reaction},
    geometry::{Rect, rect},
    image::{self, Icon, Image},
    menu::{self, Item},
    monitor::cursor,
    painter::Align,
    shell, theme,
    view::{Button, Input},
};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_F5, VK_RETURN};

use crate::{
    app::{self, App, Id, Mailbox, P, Scroll, Ui, empty, side_row},
    http,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Feed {
    pub name: String,
    pub url: String,
}

const USUAL: [(&str, &str); 6] = [
    ("BBC World", "https://feeds.bbci.co.uk/news/world/rss.xml"),
    ("Al Jazeera", "https://www.aljazeera.com/xml/rss/all.xml"),
    ("Technology", "https://feeds.bbci.co.uk/news/technology/rss.xml"),
    ("Ars Technica", "https://feeds.arstechnica.com/arstechnica/index"),
    ("Football", "https://feeds.bbci.co.uk/sport/football/rss.xml"),
    ("BBC Arabic", "https://feeds.bbci.co.uk/arabic/rss.xml"),
];

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    feeds: Vec<Feed>,
}

fn saved() -> Vec<Feed> {
    let saved: Saved = app::load("news");
    if !saved.feeds.is_empty() {
        return saved.feeds;
    }
    USUAL.iter().map(|(name, url)| Feed { name: (*name).into(), url: (*url).into() }).collect()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Story {
    pub title: String,
    pub link: String,
    pub text: String,
    pub when: String,
    pub picture: Option<String>,
}

/// Turns `&amp;` and its relatives into what they mean, and leaves out tags.
fn plain(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['<', '&']) {
        result.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('<') {
            let Some(end) = rest.find('>') else { return result.trim().to_owned() };
            rest = &rest[end + 1..];
            result.push(' ');
            continue;
        }
        let end = rest.find(';').filter(|end| *end < 12);
        let sign = end.and_then(|end| {
            let name = &rest[1..end];
            match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "rsquo" | "lsquo" => Some('\''),
                "nbsp" => Some(' '),
                "ndash" | "mdash" => Some('–'),
                "hellip" => Some('…'),
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)
                }
            }
        });
        match (sign, end) {
            (Some(sign), Some(end)) => {
                result.push(sign);
                rest = &rest[end + 1..];
            }
            _ => {
                result.push('&');
                rest = &rest[1..];
            }
        }
    }
    result.push_str(rest);
    result.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What stands between `<name ...>` and `</name>`.
fn inside<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    loop {
        let start = from + text[from..].find(&format!("<{name}"))?;
        let after = start + name.len() + 1;
        // `<title` is not `<titles>`.
        if text[after..].starts_with(['>', ' ', '\t', '\r', '\n']) {
            let open = after + text[after..].find('>')? + 1;
            let end = open + text[open..].find(&format!("</{name}>"))?;
            let body = text[open..end].trim();
            return Some(
                body.strip_prefix("<![CDATA[").and_then(|b| b.strip_suffix("]]>")).unwrap_or(body),
            );
        }
        from = after;
    }
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    [format!(" {name}=\""), format!(" {name}='")].iter().find_map(|start| {
        let from = tag.find(start.as_str())? + start.len();
        let quote = if start.ends_with('"') { '"' } else { '\'' };
        Some(&tag[from..from + tag[from..].find(quote)?])
    })
}

/// The tags with this name, without what is inside them.
fn tags<'a>(text: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let start = format!("<{name}");
    let starts: Vec<usize> = text.match_indices(&start).map(|(at, _)| at).collect();
    starts.into_iter().filter_map(move |at| Some(&text[at..at + text[at..].find('>')?]))
}

/// RSS and Atom.
pub fn parse(text: &str) -> Vec<Story> {
    let atom = !text.contains("<item") && text.contains("<entry");
    let (open, close) = if atom { ("<entry", "</entry>") } else { ("<item", "</item>") };
    text.split(open)
        .skip(1)
        .filter_map(|part| part.split(close).next())
        .filter_map(|part| {
            let title = plain(&plain(inside(part, "title")?));
            let link = if atom {
                let alternate = tags(part, "link")
                    .find(|tag| attribute(tag, "rel").is_none_or(|rel| rel == "alternate"));
                plain(attribute(alternate?, "href")?)
            } else {
                plain(inside(part, "link")?)
            };
            let text = ["description", "summary", "content"]
                .iter()
                .find_map(|name| inside(part, name))
                .unwrap_or_default();
            let when = ["pubDate", "published", "updated", "dc:date"]
                .iter()
                .find_map(|name| inside(part, name))
                .unwrap_or_default();
            let picture = tags(part, "media:thumbnail")
                .chain(tags(part, "media:content"))
                .chain(tags(part, "enclosure"))
                .find_map(|tag| {
                    let url = plain(attribute(tag, "url")?);
                    let kind = attribute(tag, "type").unwrap_or("image");
                    (kind.starts_with("image") && url.starts_with("https://")).then_some(url)
                });
            // Only pages on the internet, never files or programs.
            let safe = link.starts_with("https://") || link.starts_with("http://");
            (safe && !title.is_empty()).then(|| Story {
                title,
                link,
                text: plain(&plain(text)).chars().take(260).collect(),
                when: time_of(when),
                picture,
            })
        })
        .take(60)
        .collect()
}

/// `Fri, 25 Dec 2026 10:15:00 GMT` becomes `25 Dec 10:15`.
fn time_of(text: &str) -> String {
    let parts: Vec<&str> = text.split_whitespace().collect();
    match parts.as_slice() {
        [_, day, month, _, time, ..] => format!("{day} {month} {}", time.get(..5).unwrap_or(time)),
        [one] => one.get(..16).unwrap_or(one).replace('T', " "),
        _ => text.trim().to_owned(),
    }
}

/// The headlines of the first feed, for the widgets.
pub fn first() -> Vec<Story> {
    let Some(feed) = saved().into_iter().next() else { return Vec::new() };
    http::text(&feed.url)
        .inspect_err(|error| tracing::warn!("no news: {error:#}"))
        .map(|text| parse(&text))
        .unwrap_or_default()
}

pub fn open(link: &str) {
    if (link.starts_with("https://") || link.starts_with("http://"))
        && let Err(error) = shell::launch(link)
    {
        tracing::warn!(%error, "could not open the page");
    }
}

enum Message {
    Stories(String, Option<Vec<Story>>),
    Picture(String, Option<Image>),
}

pub struct Reader {
    feeds: RefCell<Vec<Feed>>,
    chosen: Cell<usize>,
    stories: RefCell<HashMap<String, Option<Vec<Story>>>>,
    pictures: RefCell<HashMap<String, Option<Icon>>>,
    address: Field,
    list: Scroll,
    mail: Mailbox<Message>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            feeds: RefCell::new(saved()),
            chosen: Cell::default(),
            stories: RefCell::default(),
            pictures: RefCell::default(),
            address: Field::default(),
            list: Scroll::default(),
            mail: Mailbox::default(),
        }
    }

    fn feed(&self) -> Option<Feed> {
        self.feeds.borrow().get(self.chosen.get()).cloned()
    }

    fn save(&self) {
        app::save("news", &Saved { feeds: self.feeds.borrow().clone() });
    }

    fn load(&self, ui: Ui, again: bool) {
        self.list.to(0.0);
        let Some(feed) = self.feed() else { return };
        if !again && self.stories.borrow().contains_key(&feed.url) {
            return;
        }
        self.stories.borrow_mut().remove(&feed.url);
        self.mail.work(ui, move |post| {
            let stories = http::text(&feed.url)
                .inspect_err(|error| tracing::warn!("no news: {error:#}"))
                .ok()
                .map(|text| parse(&text));
            let pictures: Vec<String> = stories
                .iter()
                .flatten()
                .filter_map(|story| story.picture.clone())
                .take(40)
                .collect();
            if !post.send(Message::Stories(feed.url, stories)) {
                return;
            }
            for url in pictures {
                let picture = http::get(&url)
                    .ok()
                    .and_then(|bytes| image::decode(&bytes).ok())
                    .map(|image| {
                        let (width, height) = image.fitted(320.min(image.width.max(image.height)));
                        image.resize(width, height)
                    });
                if !post.send(Message::Picture(url, picture)) {
                    return;
                }
            }
        });
    }

    fn add(&self, ui: Ui) {
        let url = self.address.text().trim().to_owned();
        let url = if url.contains("://") { url } else { format!("https://{url}") };
        if !url.starts_with("https://") || url.len() < 12 {
            return;
        }
        let name =
            url[8..].split('/').next().unwrap_or_default().trim_start_matches("www.").to_owned();
        self.feeds.borrow_mut().push(Feed { name, url });
        self.chosen.set(self.feeds.borrow().len() - 1);
        self.address.set("");
        self.save();
        self.load(ui, false);
    }
}

impl App for Reader {
    fn size(&self) -> (f32, f32) {
        (940.0, 680.0)
    }

    fn opened(&self, ui: Ui) {
        self.load(ui, false);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let area = area.inset(12.0, 12.0);
        let side = 210.0f32.min(area.w * 0.36);
        for (index, feed) in self.feeds.borrow().iter().enumerate() {
            let row = rect(area.x, area.y + index as f32 * 42.0, side, 38.0);
            side_row(
                p,
                row,
                '\u{E8A1}',
                &feed.name,
                index == self.chosen.get(),
                Id::Item("feed", index),
            );
        }
        let place = rect(area.x, area.bottom() - 38.0, side, 36.0);
        app::field(
            p,
            place,
            &self.address,
            "Address of a feed",
            !self.address.is_empty(),
            Id::Act("address"),
        );
        let list = area.skip_left(side + 14.0);
        let Some(feed) = self.feed() else { return };
        let all = self.stories.borrow();
        let stories = match all.get(&feed.url) {
            None => return empty(p, list, '\u{E895}', "Fetching the news…", ""),
            Some(None) => {
                return empty(
                    p,
                    list,
                    '\u{EB55}',
                    "No news",
                    "Is there a connection to the internet?",
                );
            }
            Some(Some(stories)) if stories.is_empty() => {
                return empty(
                    p,
                    list,
                    '\u{E8A1}',
                    "Nothing here",
                    "This address has no headlines.",
                );
            }
            Some(Some(stories)) => stories,
        };
        let pictures = self.pictures.borrow();
        let row = 126.0;
        self.list.draw(p, list, stories.len() as f32 * row, "list", |p, top| {
            for (index, story) in stories.iter().enumerate() {
                let card = rect(list.x, top + index as f32 * row, list.w - 12.0, row - 10.0);
                if card.bottom() < list.y || card.y > list.bottom() {
                    continue;
                }
                p.card(card, 18.0);
                p.button(card, 18.0, Id::Item("story", index));
                let mut text = card.inset(16.0, 10.0);
                let wide = card.w > 420.0;
                if wide && let Some(url) = &story.picture {
                    let place = rect(card.right() - 162.0, card.y + 10.0, 150.0, card.h - 20.0);
                    p.well(place, 12.0, 0.25);
                    if let Some(Some(icon)) = pictures.get(url) {
                        let (w, h) = (icon.image.width as f32, icon.image.height as f32);
                        let side = w.max(h) * (place.w / w).max(place.h / h);
                        p.clipped(place, |p| p.icon(place.middle(side, side), icon, 1.0));
                    }
                    text = text.skip_right(162.0);
                }
                p.paragraph(
                    Rect { h: 42.0, ..text },
                    &story.title,
                    theme::STRONG,
                    theme::text(),
                    Align::Left,
                    2,
                );
                let body = rect(text.x, text.y + 44.0, text.w, 34.0);
                p.paragraph(body, &story.text, theme::CAPTION, theme::muted(), Align::Left, 2);
                let line = rect(text.x, text.bottom() - 15.0, text.w, 15.0);
                p.label(line, &story.when, theme::SMALL, theme::faint(), Align::Left);
            }
        });
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Item("feed", index), button, .. } => {
                self.chosen.set(index);
                self.load(ui, false);
                if button == Button::Right {
                    let items = vec![
                        Item::new(1, "Move to the top").glyph('\u{E74A}').enabled(index > 0),
                        Item::new(2, "Update").glyph('\u{E72C}'),
                        Item::new(3, "Remove").glyph('\u{E74D}').danger(),
                    ];
                    match menu::show(items, cursor(), false) {
                        Some(1) => {
                            let feed = self.feeds.borrow_mut().remove(index);
                            self.feeds.borrow_mut().insert(0, feed);
                            self.chosen.set(0);
                            self.save();
                        }
                        Some(2) => self.load(ui, true),
                        Some(3) => {
                            self.feeds.borrow_mut().remove(index);
                            self.chosen.set(0);
                            self.save();
                            self.load(ui, false);
                        }
                        _ => {}
                    }
                }
            }
            Input::Click { id: Id::Item("story", index), button: Button::Left, .. } => {
                let link = self.feed().and_then(|feed| {
                    let all = self.stories.borrow();
                    Some(all.get(&feed.url)?.as_ref()?.get(index)?.link.clone())
                });
                if let Some(link) = link {
                    open(&link);
                }
            }
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Wheel { notches, .. } => self.list.wheel(notches),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_RETURN => self.add(ui),
            VK_ESCAPE => self.address.set(""),
            VK_F5 => self.load(ui, true),
            _ => return self.address.key(key) != Reaction::Ignored,
        }
        true
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        self.address.character(unit)
    }

    fn news(&self, _: Ui) {
        while let Some(message) = self.mail.take() {
            match message {
                Message::Stories(url, stories) => {
                    _ = self.stories.borrow_mut().insert(url, stories)
                }
                Message::Picture(url, picture) => {
                    self.pictures.borrow_mut().insert(url, picture.map(Icon::from));
                }
            }
        }
    }

    fn closing(&self, ui: Ui) -> bool {
        app::remember_place("news", ui);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &str = r#"<rss><channel><title>Feed</title>
        <item><title><![CDATA[Cats &amp; dogs]]></title><link>https://a.b/1?x=1&amp;y=2</link>
        <description>&lt;p&gt;First&lt;/p&gt; &#8211; text</description><pubDate>Fri, 25 Dec 2026 10:15:00 GMT</pubDate>
        <media:thumbnail width="240" url="https://a.b/p.jpg?a=1&amp;b=2"/></item>
        <item><title>خبر عاجل</title><link>https://a.b/2</link></item>
        <item><title>Bad</title><link>file:///C:/x.exe</link></item></channel></rss>"#;

    #[test]
    fn feeds() {
        let stories = parse(RSS);
        assert_eq!(stories.len(), 2, "no links to files");
        assert_eq!(stories[0].title, "Cats & dogs");
        assert_eq!(stories[0].link, "https://a.b/1?x=1&y=2");
        assert_eq!(stories[0].text, "First – text");
        assert_eq!(stories[0].when, "25 Dec 10:15");
        assert_eq!(stories[0].picture.as_deref(), Some("https://a.b/p.jpg?a=1&b=2"));
        let atom = r#"<feed><title>F</title><entry><title type="html">One</title><link rel="self" href="https://x/s"/>
            <link rel="alternate" href="https://x/1"/><updated>2026-12-25T09:30:00Z</updated></entry></feed>"#;
        let stories = parse(atom);
        assert_eq!(
            (stories[0].link.as_str(), stories[0].when.as_str()),
            ("https://x/1", "2026-12-25 09:30")
        );
        for bad in ["", "<item>", "<item><title>x", "<item><title>a</title><link>", "&&&;<"] {
            assert!(parse(bad).is_empty());
        }
        assert_eq!(plain("a & b &unknown; &#x41;"), "a & b &unknown; A");
    }

    #[test]
    fn can_be_drawn() {
        let reader = Reader::new();
        let url = reader.feed().unwrap().url;
        reader.stories.borrow_mut().insert(url, Some(parse(RSS)));
        app::picture(reader, "news", (940.0, 680.0), 1.0);
    }
}
