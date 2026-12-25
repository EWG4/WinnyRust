//! The panel behind Win+. with emoji and signs.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use rs_ui::{
    emoji,
    field::{Field, Reaction},
    geometry::{Rect, rect},
    image::Icon,
    motion::Feel,
    painter::{Align, Painter},
    theme,
    view::{Input, View, request_repaint},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_RETURN},
        WindowsAndMessaging::{WM_CHAR, WM_KEYDOWN},
    },
};

use crate::flyouts::{Act, Owner, dismissal};

/// A symbol for the group, its name, and the entries: the emoji and words to find it by.
type Group = (char, &'static str, &'static [(&'static str, &'static str)]);

#[rustfmt::skip]
const GROUPS: [Group; 7] = [
    ('\u{E76E}', "Faces and people", &[
        ("😀", "grin smile happy"), ("😃", "smile happy"), ("😄", "smile laugh happy"), ("😁", "grin teeth"),
        ("😆", "laugh squint"), ("😅", "sweat laugh nervous"), ("🤣", "rolling laugh rofl"), ("😂", "tears joy laugh lol"),
        ("🙂", "slight smile"), ("🙃", "upside down"), ("😉", "wink"), ("😊", "blush smile"),
        ("😇", "angel halo"), ("🥰", "love hearts"), ("😍", "love heart eyes"), ("🤩", "star eyes wow"),
        ("😘", "kiss love"), ("😗", "kiss"), ("😋", "yum tasty"), ("😛", "tongue"),
        ("😜", "wink tongue crazy"), ("🤪", "crazy zany"), ("🤑", "money"), ("🤗", "hug"),
        ("🤭", "oops hand mouth"), ("🤫", "quiet shush"), ("🤔", "think hmm"), ("🤐", "zipper secret"),
        ("😐", "neutral"), ("😑", "expressionless"), ("😶", "no mouth silent"), ("😏", "smirk"),
        ("😒", "unamused"), ("🙄", "eye roll"), ("😬", "grimace"), ("😌", "relieved"),
        ("😔", "sad pensive"), ("😪", "sleepy"), ("😴", "sleep zzz"), ("😷", "mask ill"),
        ("🤒", "fever ill"), ("🤕", "hurt bandage"), ("🤢", "sick nausea"), ("🤮", "vomit sick"),
        ("🥵", "hot"), ("🥶", "cold freezing"), ("🥴", "dizzy drunk"), ("🤯", "mind blown"),
        ("🤠", "cowboy"), ("🥳", "party birthday"), ("😎", "cool sunglasses"), ("🤓", "nerd"),
        ("😕", "confused"), ("😟", "worried"), ("🙁", "frown sad"), ("😮", "surprised wow"),
        ("😳", "flushed shy"), ("🥺", "please pleading"), ("😨", "fear"), ("😰", "anxious sweat"),
        ("😢", "cry sad"), ("😭", "cry loud sob"), ("😱", "scream shock"), ("😞", "disappointed"),
        ("😩", "weary"), ("😫", "tired"), ("🥱", "yawn bored"), ("😤", "triumph angry"),
        ("😡", "angry rage"), ("😠", "angry mad"), ("🤬", "swear"), ("😈", "devil"),
        ("💀", "skull dead"), ("💩", "poop"), ("🤡", "clown"), ("👻", "ghost"),
        ("👽", "alien"), ("🤖", "robot"), ("😺", "cat smile"), ("🙈", "monkey see no evil"),
    ]),
    ('\u{E8E1}', "Hands and hearts", &[
        ("👋", "wave hello bye"), ("🤚", "hand back"), ("✋", "hand stop high five"), ("👌", "ok perfect"),
        ("🤌", "pinched fingers"), ("🤏", "small pinch"), ("✌️", "victory peace"), ("🤞", "luck crossed fingers"),
        ("🤟", "love you"), ("🤘", "rock"), ("🤙", "call me"), ("👈", "left point"),
        ("👉", "right point"), ("👆", "up point"), ("👇", "down point"), ("☝️", "up one"),
        ("👍", "thumbs up yes good like"), ("👎", "thumbs down no bad dislike"), ("✊", "fist"), ("👊", "punch fist"),
        ("👏", "clap applause"), ("🙌", "raise hands hooray"), ("👐", "open hands"), ("🤲", "palms pray dua"),
        ("🤝", "handshake deal"), ("🙏", "please thanks pray"), ("💪", "strong muscle"), ("🫡", "salute"),
        ("👀", "eyes look"), ("🧠", "brain"), ("👑", "crown king"), ("💍", "ring"),
        ("❤️", "heart love red"), ("🧡", "heart orange"), ("💛", "heart yellow"), ("💚", "heart green"),
        ("💙", "heart blue"), ("💜", "heart purple"), ("🖤", "heart black"), ("🤍", "heart white"),
        ("🤎", "heart brown"), ("💔", "broken heart"), ("💕", "two hearts"), ("💞", "hearts"),
        ("💓", "heart beat"), ("💗", "heart growing"), ("💖", "heart sparkle"), ("💘", "heart arrow"),
        ("💋", "kiss lips"), ("💯", "hundred perfect"), ("💥", "boom collision"), ("💫", "dizzy star"),
        ("💦", "sweat drops"), ("💤", "sleep zzz"), ("💬", "speech message"), ("💭", "thought"),
    ]),
    ('\u{E909}', "Animals and nature", &[
        ("🐶", "dog"), ("🐱", "cat"), ("🐭", "mouse"), ("🐹", "hamster"), ("🐰", "rabbit"), ("🦊", "fox"),
        ("🐻", "bear"), ("🐼", "panda"), ("🐨", "koala"), ("🐯", "tiger"), ("🦁", "lion"), ("🐮", "cow"),
        ("🐷", "pig"), ("🐸", "frog"), ("🐵", "monkey"), ("🐔", "chicken"), ("🐧", "penguin"), ("🐦", "bird"),
        ("🦅", "eagle"), ("🦉", "owl"), ("🐺", "wolf"), ("🐴", "horse"), ("🦄", "unicorn"), ("🐝", "bee"),
        ("🦋", "butterfly"), ("🐢", "turtle"), ("🐍", "snake"), ("🐙", "octopus"), ("🐠", "fish"), ("🐬", "dolphin"),
        ("🐳", "whale"), ("🦈", "shark"), ("🐪", "camel"), ("🐘", "elephant"), ("🐑", "sheep"), ("🐐", "goat"),
        ("🌵", "cactus"), ("🌲", "tree"), ("🌴", "palm tree"), ("🌱", "plant"), ("🍀", "clover luck"), ("🍁", "leaf autumn"),
        ("🌹", "rose flower"), ("🌷", "tulip flower"), ("🌸", "blossom flower"), ("🌻", "sunflower"), ("🌙", "moon crescent"), ("⭐", "star"),
        ("🌟", "star glow"), ("✨", "sparkles"), ("⚡", "lightning power"), ("🔥", "fire hot lit"), ("🌈", "rainbow"), ("☀️", "sun"),
        ("⛅", "cloud sun"), ("🌧️", "rain"), ("❄️", "snow cold"), ("⛄", "snowman"), ("🌊", "wave sea"), ("🌍", "earth world"),
    ]),
    ('\u{ED56}', "Food", &[
        ("🍏", "apple green"), ("🍎", "apple red"), ("🍊", "orange"), ("🍋", "lemon"), ("🍌", "banana"), ("🍉", "watermelon"),
        ("🍇", "grapes"), ("🍓", "strawberry"), ("🍒", "cherry"), ("🍑", "peach"), ("🥭", "mango"), ("🍍", "pineapple"),
        ("🥑", "avocado"), ("🍅", "tomato"), ("🥒", "cucumber"), ("🌶️", "pepper hot"), ("🥕", "carrot"), ("🌽", "corn"),
        ("🥔", "potato"), ("🍞", "bread"), ("🧀", "cheese"), ("🥚", "egg"), ("🍳", "egg cooking"), ("🥩", "meat steak"),
        ("🍗", "chicken leg"), ("🍔", "burger"), ("🍟", "fries"), ("🍕", "pizza"), ("🌭", "hot dog"), ("🥪", "sandwich"),
        ("🥙", "shawarma wrap"), ("🧆", "falafel"), ("🥗", "salad"), ("🍝", "spaghetti"), ("🍜", "noodles soup"), ("🍚", "rice"),
        ("🍣", "sushi"), ("🍦", "ice cream"), ("🍩", "donut"), ("🍪", "cookie"), ("🎂", "cake birthday"), ("🍰", "cake"),
        ("🍫", "chocolate"), ("🍯", "honey"), ("☕", "coffee"), ("🍵", "tea"), ("🥤", "drink"), ("🧃", "juice"), ("🥛", "milk"),
    ]),
    ('\u{E7FC}', "Fun, travel and things", &[
        ("⚽", "football soccer ball"), ("🏀", "basketball"), ("🏐", "volleyball"), ("🎾", "tennis"), ("🏆", "trophy win"), ("🥇", "gold medal first"),
        ("🎮", "game controller"), ("🕹️", "joystick"), ("🎲", "dice"), ("♟️", "chess"), ("🎯", "target dart"), ("🎨", "art paint"),
        ("🎵", "music note"), ("🎧", "headphones"), ("🎤", "microphone sing"), ("🎸", "guitar"), ("🎬", "film movie"), ("📷", "camera"),
        ("🎉", "party celebrate"), ("🎁", "gift present"), ("🎈", "balloon"), ("🚗", "car"), ("🚕", "taxi"), ("🚌", "bus"),
        ("🏍️", "motorcycle"), ("🚲", "bicycle"), ("✈️", "plane flight"), ("🚀", "rocket launch"), ("🚢", "ship"), ("🏠", "house home"),
        ("🏢", "office building"), ("🕌", "mosque"), ("🕋", "kaaba"), ("⏰", "alarm clock"), ("⌚", "watch"), ("📱", "phone mobile"),
        ("💻", "laptop computer"), ("🖥️", "desktop computer"), ("⌨️", "keyboard"), ("🖱️", "mouse computer"), ("💾", "save floppy"), ("🔋", "battery"),
        ("💡", "idea light"), ("🔦", "torch"), ("📚", "books"), ("📖", "book read"), ("✏️", "pencil write"), ("📝", "note memo"),
        ("📅", "calendar date"), ("📌", "pin"), ("📎", "paperclip"), ("✂️", "scissors cut"), ("🔒", "lock"), ("🔓", "unlock"),
        ("🔑", "key"), ("🔨", "hammer"), ("🛠️", "tools"), ("⚙️", "gear settings"), ("💰", "money bag"), ("💵", "money dollar"),
        ("💳", "card pay"), ("📦", "package box"), ("📧", "email mail"), ("📞", "phone call"), ("🔔", "bell"), ("🗑️", "bin trash"),
    ]),
    ('\u{E8FB}', "Marks and flags", &[
        ("✅", "check yes done"), ("❌", "cross no wrong"), ("❓", "question"), ("❗", "exclamation"), ("⚠️", "warning"), ("🚫", "forbidden no"),
        ("⛔", "no entry stop"), ("🆗", "ok"), ("🆕", "new"), ("🔴", "red circle"), ("🟠", "orange circle"), ("🟡", "yellow circle"),
        ("🟢", "green circle"), ("🔵", "blue circle"), ("🟣", "purple circle"), ("⚫", "black circle"), ("⚪", "white circle"), ("🔺", "triangle up"),
        ("🔻", "triangle down"), ("➕", "plus"), ("➖", "minus"), ("➡️", "arrow right"), ("⬅️", "arrow left"), ("⬆️", "arrow up"),
        ("⬇️", "arrow down"), ("🔄", "refresh"), ("🔁", "repeat"), ("▶️", "play"), ("⏸️", "pause"), ("⏹️", "stop"),
        ("🔊", "sound loud"), ("🔇", "mute"), ("♻️", "recycle"), ("🏁", "finish flag"), ("🚩", "red flag"), ("🏳️", "white flag"),
    ]),
    ('\u{ED58}', "Signs", &[
        ("©", "copyright"), ("®", "registered"), ("™", "trademark"), ("°", "degree"), ("±", "plus minus"), ("×", "times multiply"),
        ("÷", "divide"), ("≈", "about almost"), ("≠", "not equal"), ("≤", "less equal"), ("≥", "greater equal"), ("∞", "infinity"),
        ("√", "root"), ("∑", "sum"), ("π", "pi"), ("µ", "micro"), ("Ω", "ohm omega"), ("Δ", "delta"),
        ("½", "half"), ("¼", "quarter"), ("¾", "three quarters"), ("²", "squared"), ("³", "cubed"), ("‰", "per mille"),
        ("€", "euro"), ("£", "pound"), ("¥", "yen"), ("₿", "bitcoin"), ("¢", "cent"), ("§", "section"),
        ("¶", "paragraph"), ("•", "bullet"), ("…", "ellipsis dots"), ("–", "dash"), ("—", "long dash"), ("«", "quote"),
        ("»", "quote"), ("“", "quote"), ("”", "quote"), ("،", "arabic comma"), ("؛", "arabic semicolon"), ("؟", "arabic question"),
        ("←", "arrow left"), ("→", "arrow right"), ("↑", "arrow up"), ("↓", "arrow down"), ("↔", "arrow both"), ("⇒", "arrow then"),
        ("✓", "check"), ("✗", "cross"), ("★", "star"), ("☆", "star"), ("♥", "heart"), ("♪", "note music"),
        ("¯\\_(ツ)_/¯", "shrug"), ("(╯°□°)╯︵ ┻━┻", "table flip"), ("(ಠ_ಠ)", "look disapproval"), ("(づ｡◕‿‿◕｡)づ", "hug"),
        ("ʕ•ᴥ•ʔ", "bear"), ("(•_•)", "face"), ("(ʘ‿ʘ)", "face happy"), ("ヽ(•‿•)ノ", "happy joy"),
    ]),
];
const SIGNS: usize = GROUPS.len() - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id {
    Search,
    Group(usize),
    Item(&'static str),
    Bar,
}

pub struct EmojiCard {
    owner: Rc<dyn Owner>,
    search: Field,
    group: Cell<usize>,
    offset: Cell<f32>,
    hovered: Cell<Option<&'static str>>,
    pictures: RefCell<HashMap<&'static str, Icon>>,
}

const COLUMNS: usize = 8;
const CELL: f32 = 42.0;
const TOP: f32 = 100.0;
const VIEW: f32 = 7.0 * CELL;

impl EmojiCard {
    pub const WIDTH: f32 = COLUMNS as f32 * CELL + 28.0;
    pub const HEIGHT: f32 = TOP + VIEW + 40.0;

    pub fn new(owner: Rc<dyn Owner>) -> Self {
        Self {
            owner,
            search: Field::default(),
            group: Cell::new(0),
            offset: Cell::new(0.0),
            hovered: Cell::new(None),
            pictures: RefCell::default(),
        }
    }

    /// What is shown, and how many columns each entry takes.
    fn places(&self) -> (Vec<(&'static str, Rect)>, f32) {
        let text = self.search.text().trim().to_lowercase();
        let items: Vec<&'static str> = if text.is_empty() {
            GROUPS[self.group.get()].2.iter().map(|(item, _)| *item).collect()
        } else {
            find(&text)
        };
        let (mut column, mut row) = (0, 0);
        let mut places = Vec::with_capacity(items.len());
        for item in items {
            let wide = if item.chars().count() > 3 && item.is_ascii_or_kaomoji() { 4 } else { 1 };
            if column + wide > COLUMNS {
                (column, row) = (0, row + 1);
            }
            let place =
                rect(14.0 + column as f32 * CELL, row as f32 * CELL, wide as f32 * CELL, CELL);
            places.push((item, place));
            column += wide;
        }
        let height = if places.is_empty() { 0.0 } else { (row + 1) as f32 * CELL };
        (places, height)
    }

    fn picture(&self, item: &'static str, scale: f32) -> Option<Icon> {
        if let Some(known) = self.pictures.borrow().get(item) {
            return Some(known.clone());
        }
        let icon = Icon::from(emoji::picture(item, (30.0 * scale).round() as usize).ok()?);
        self.pictures.borrow_mut().insert(item, icon.clone());
        Some(icon)
    }

    fn scroll(&self, to: f32) {
        self.offset.set(to.clamp(0.0, (self.places().1 - VIEW).max(0.0)));
    }
}

trait Shape {
    fn is_ascii_or_kaomoji(&self) -> bool;
}

impl Shape for str {
    /// Faces made of several signs need more room than one emoji, which may also have several
    /// characters.
    fn is_ascii_or_kaomoji(&self) -> bool {
        GROUPS[SIGNS].2.iter().any(|(item, _)| *item == self)
    }
}

fn find(text: &str) -> Vec<&'static str> {
    let mut found: Vec<(bool, &'static str)> = GROUPS
        .iter()
        .flat_map(|(_, _, items)| items.iter())
        .filter(|(item, words)| {
            *item == text || text.split_whitespace().all(|part| words.contains(part))
        })
        .map(|(item, words)| (!words.split(' ').any(|word| word.starts_with(text)), *item))
        .collect();
    // Stable, so the usual ones stay in front.
    found.sort_by_key(|(inside, _)| *inside);
    found.into_iter().map(|(_, item)| item).collect()
}

impl View for EmojiCard {
    type Id = Id;

    fn draw(&self, p: &mut Painter<'_, Id>) {
        p.background();
        let area = p.area();
        let field = rect(14.0, 14.0, area.w - 28.0, 34.0);
        p.card(field, 17.0);
        p.zone(field, Id::Search);
        p.glyph(rect(field.x + 8.0, field.y, 22.0, field.h), '\u{E721}', 13.0, theme::muted());
        let text = field.skip_left(36.0).skip_right(12.0);
        self.search.draw(p, text, theme::BODY, "Find an emoji", true);

        let searching = !self.search.is_empty();
        let tab = (area.w - 28.0) / GROUPS.len() as f32;
        let place = |index: usize| rect(14.0 + index as f32 * tab, 56.0, tab, 34.0);
        if !searching {
            let mark = p.glide("group", place(self.group.get()).inset(3.0, 0.0));
            p.glass(mark, 14.0, 1.0);
        }
        for (index, (glyph, ..)) in GROUPS.iter().enumerate() {
            p.button(place(index).inset(3.0, 0.0), 14.0, Id::Group(index));
            let color = if !searching && index == self.group.get() {
                theme::accent()
            } else {
                theme::muted()
            };
            p.glyph(place(index), *glyph, 15.0, color);
        }

        let view = rect(0.0, TOP, area.w, VIEW);
        let (places, height) = self.places();
        if places.is_empty() {
            p.label(view, "Nothing found", theme::BODY, theme::muted(), Align::Center);
        }
        let offset = p.spring("offset", self.offset.get(), Feel::SMOOTH);
        let scale = p.scale();
        p.clipped(view, |p| {
            for (item, place) in &places {
                let cell = place.offset(0.0, view.y - offset);
                if cell.bottom() < view.y || cell.y > view.bottom() {
                    continue;
                }
                let touch = p.button(cell.inset(1.0, 1.0), 12.0, Id::Item(item));
                let near = p.spring(("near", item), f32::from(touch.hovered), Feel::BOUNCY);
                if item.is_ascii_or_kaomoji() {
                    let kind = if place.w > CELL { theme::CAPTION } else { theme::SUBTITLE };
                    p.label(cell, item, kind, theme::text(), Align::Center);
                } else if let Some(icon) = self.picture(item, scale) {
                    let size = 26.0 + 4.0 * near;
                    p.icon(cell.middle(size, size), &icon, 1.0);
                }
            }
            p.scroll_bar(view, offset, height, Id::Bar);
        });
        let foot = rect(16.0, area.h - 34.0, area.w - 32.0, 26.0);
        let words = self.hovered.get().and_then(|item| {
            let all = GROUPS.iter().flat_map(|(_, _, items)| items.iter());
            all.filter(|(known, _)| *known == item).map(|(_, words)| *words).next()
        });
        let name = words.unwrap_or(GROUPS[self.group.get()].1);
        p.label(foot, name, theme::CAPTION, theme::muted(), Align::Left);
    }

    fn input(&self, hwnd: HWND, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Group(index), .. } => {
                self.group.set(index);
                self.search.set("");
                self.offset.set(0.0);
            }
            Input::Click { id: Id::Item(item), .. } => self.owner.act(Act::Type(item.to_owned())),
            Input::Hover(id) => self.hovered.set(match id {
                Some(Id::Item(item)) => Some(item),
                _ => None,
            }),
            Input::Wheel { notches, sideways: false, .. } => {
                self.scroll(self.offset.get() - notches * 2.0 * CELL);
            }
            _ => return,
        }
        request_repaint(hwnd);
    }

    fn outside(&self, _: HWND) {
        self.owner.dismiss();
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_KEYDOWN if VIRTUAL_KEY(w.0 as u16) == VK_RETURN => {
                if let Some((item, _)) = self.places().0.first() {
                    self.owner.act(Act::Type((*item).to_owned()));
                }
            }
            WM_KEYDOWN if self.search.key(VIRTUAL_KEY(w.0 as u16)) != Reaction::Ignored => {
                self.offset.set(0.0);
            }
            WM_CHAR => {
                self.search.character(w.0 as u16);
                self.offset.set(0.0);
            }
            _ => return dismissal(&*self.owner, msg, w),
        }
        request_repaint(hwnd);
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_there_once_and_can_be_found() {
        let mut all: Vec<&str> =
            GROUPS.iter().flat_map(|(_, _, items)| items.iter().map(|(item, _)| *item)).collect();
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), count);
        assert_eq!(find("thumbs up"), ["👍"]);
        assert!(find("heart").len() > 10);
        assert_eq!(find("cat")[0], "😺");
        assert!(find("zzzz").is_empty());
    }
}
