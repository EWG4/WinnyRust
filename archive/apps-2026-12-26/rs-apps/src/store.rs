//! Shows what the Microsoft Store offers, and finds, installs, updates and removes programs with
//! winget, the package manager of Windows.

mod catalog;
mod shop;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};
use rs_ui::{
    field::{Field, Reaction},
    geometry::{Color, Rect, rect},
    host,
    image::{self, Icon, Image},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    shell,
    text::Type,
    theme,
    view::{Button, Input},
};
use windows::{
    Win32::UI::{
        Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_F5, VK_RETURN},
        WindowsAndMessaging::{FindWindowW, IsIconic, SwitchToThisWindow},
    },
    core::w,
};

use self::shop::{Page, Shop, State, Wish};
use crate::app::{
    self, App, Id, Mailbox, P, Post, Scroll, Ui, button, empty, main_button, side_row, tabs,
};

const PAGES: [(&str, char); 7] = [
    ("Home", '\u{E80F}'),
    ("Apps", '\u{E71D}'),
    ("Games", '\u{E7FC}'),
    ("Deals", '\u{E8EC}'),
    ("More programs", '\u{E74C}'),
    ("Updates", '\u{E895}'),
    ("Installed", '\u{E8F1}'),
];
const QUESTION_TIMER: usize = 1;
/// The first pages are those of the Microsoft Store.
const SHOP: [Page; 4] = [Page::Home, Page::Apps, Page::Games, Page::Deals];
const DISCOVER: usize = 4;
const UPDATES: usize = 5;
/// Not in the list at the side.
const SEARCH: usize = PAGES.len();

/// The app of Xbox, and the Microsoft Store with a product.
const XBOX: &str = r"shell:AppsFolder\Microsoft.GamingApp_8wekyb3d8bbwe!Microsoft.Xbox.App";
const STORE: &str = "ms-windows-store://pdp/?productid=";

/// Name, id, and what it is.
type Known = (&'static str, &'static str, &'static str);

const SHELVES: [(&str, &[Known]); 6] = [
    (
        "Browsers",
        &[
            ("Mozilla Firefox", "Mozilla.Firefox", "Browser that respects your privacy"),
            ("Google Chrome", "Google.Chrome", "The most used browser"),
            ("Brave", "Brave.Brave", "Browser that blocks advertising"),
            ("Opera", "Opera.Opera", "Browser with a side bar"),
        ],
    ),
    (
        "Chat",
        &[
            ("Telegram", "Telegram.TelegramDesktop", "Fast messages and groups"),
            ("Discord", "Discord.Discord", "Voice and chat for groups"),
            ("Signal", "OpenWhisperSystems.Signal", "Private messages"),
            ("Zoom", "Zoom.Zoom", "Video meetings"),
        ],
    ),
    (
        "Music and films",
        &[
            ("VLC", "VideoLAN.VLC", "Plays every format"),
            ("Spotify", "Spotify.Spotify", "Music from the internet"),
            ("OBS Studio", "OBSProject.OBSStudio", "Records and streams the screen"),
            ("Audacity", "Audacity.Audacity", "Cuts and changes sound"),
            ("HandBrake", "HandBrake.HandBrake", "Turns films into other formats"),
        ],
    ),
    (
        "Tools",
        &[
            ("7-Zip", "7zip.7zip", "Opens every kind of archive"),
            ("Notepad++", "Notepad++.Notepad++", "Text editor with many functions"),
            ("Everything", "voidtools.Everything", "Finds files by name at once"),
            ("ShareX", "ShareX.ShareX", "Screenshots with many functions"),
            ("PowerToys", "Microsoft.PowerToys", "Extras for Windows"),
            ("qBittorrent", "qBittorrent.qBittorrent", "Downloads torrents"),
        ],
    ),
    (
        "Games",
        &[
            ("Steam", "Valve.Steam", "The largest shop for games"),
            ("Epic Games", "EpicGames.EpicGamesLauncher", "Shop with free games"),
            ("Playnite", "Playnite.Playnite", "All your games in one list"),
        ],
    ),
    (
        "Work and pictures",
        &[
            ("LibreOffice", "TheDocumentFoundation.LibreOffice", "Documents, tables and slides"),
            ("Visual Studio Code", "Microsoft.VisualStudioCode", "Editor for code"),
            ("GIMP", "GIMP.GIMP.3", "Changes pictures"),
            ("Blender", "BlenderFoundation.Blender", "Three-dimensional pictures and films"),
            ("Inkscape", "Inkscape.Inkscape", "Drawings that can be scaled"),
            ("Krita", "KDE.Krita", "Painting"),
        ],
    ),
];

#[derive(Debug, Clone, Default, PartialEq)]
struct Package {
    name: String,
    id: String,
    version: String,
    /// A newer version.
    available: String,
}

/// Reads one of winget's tables: names over columns, a line, then the rows. The names are in the
/// language of Windows, but the order is always the same.
fn table(text: &str) -> Vec<Vec<String>> {
    // Progress is drawn over itself with carriage returns.
    let lines: Vec<&str> =
        text.lines().map(|line| line.rsplit('\r').next().unwrap_or(line)).collect();
    let is_line = |line: &str| line.len() > 20 && line.chars().all(|c| c == '-');
    let mut rows = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if lines.get(index + 1).is_some_and(|next| is_line(next)) {
            // Columns begin where a word follows at least one space, except in the first name.
            let chars: Vec<char> = line.chars().collect();
            starts = (0..chars.len())
                .filter(|&at| chars[at] != ' ' && (at == 0 || chars[at - 1] == ' '))
                .collect();
            continue;
        }
        if is_line(line) {
            continue;
        }
        if line.trim().is_empty() {
            starts.clear();
        }
        if starts.len() < 3 {
            continue;
        }
        let chars = widths(line);
        let cell = |from: usize, to: usize| -> String {
            chars
                .iter()
                .filter(|(_, at)| (from..to).contains(at))
                .map(|(c, _)| *c)
                .collect::<String>()
                .trim()
                .to_owned()
        };
        let cells: Vec<String> = starts
            .iter()
            .enumerate()
            .map(|(column, from)| {
                cell(*from, starts.get(column + 1).copied().unwrap_or(usize::MAX))
            })
            .collect();
        // A sentence below the table has nothing in its columns.
        if cells.len() > 2
            && !cells[1].is_empty()
            && !cells[1].contains(' ')
            && !cells[2].is_empty()
        {
            rows.push(cells);
        }
    }
    rows
}

/// Every sign with the column of the console it starts in. Signs of the far east take two.
fn widths(line: &str) -> Vec<(char, usize)> {
    let mut at = 0;
    line.chars()
        .map(|c| {
            let start = at;
            let wide = matches!(c as u32, 0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1faff);
            at += if wide { 2 } else { 1 };
            (c, start)
        })
        .collect()
}

fn winget(arguments: &[&str]) -> Result<Command> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let local = std::env::var_os("LOCALAPPDATA").context("no LOCALAPPDATA")?;
    let program = std::path::PathBuf::from(local).join(r"Microsoft\WindowsApps\winget.exe");
    // An alias has no content of its own, so only its presence can be tested.
    if program.symlink_metadata().is_err() {
        bail!("winget is not installed. It is part of \"App Installer\" by Microsoft.");
    }
    let mut command = Command::new(program);
    command
        .args(arguments)
        .arg("--disable-interactivity")
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW);
    Ok(command)
}

fn ask(arguments: &[&str]) -> Result<String> {
    let output = winget(arguments)?.output().context("could not start winget")?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // "Nothing found" is an error for winget, but not for us.
    const NOTHING: i32 = 0x8A15_0014_u32 as i32;
    const NO_UPDATES: i32 = 0x8A15_002B_u32 as i32;
    match output.status.code() {
        Some(0 | NOTHING | NO_UPDATES) => Ok(text),
        code => bail!("winget failed ({code:x?}): {}", last_line(&text)),
    }
}

fn last_line(text: &str) -> String {
    let mut lines = text.lines().map(|line| line.rsplit('\r').next().unwrap_or(line).trim());
    lines.rfind(|line| line.chars().any(char::is_alphanumeric)).unwrap_or_default().to_owned()
}

fn packages(rows: Vec<Vec<String>>, updates: bool) -> Vec<Package> {
    rows.into_iter()
        .map(|mut row| {
            row.resize(5, String::new());
            let [name, id, version, more, _] = <[String; 5]>::try_from(row).unwrap_or_default();
            Package { name, id, version, available: if updates { more } else { String::new() } }
        })
        .collect()
}

/// Where winget has a program from. Those of the Microsoft Store have a number, all others the
/// name of the maker and a dot.
fn source(id: &str) -> &'static str {
    let is_number = id.len() >= 12
        && id.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && id.bytes().any(|byte| byte.is_ascii_digit());
    if is_number { "msstore" } else { "winget" }
}

/// Asks both sources. The Microsoft Store may be blocked or out of reach, which should not hide
/// what the other one has.
fn from_both(arguments: &[&str], updates: bool) -> Result<Vec<Package>> {
    let list = |source: &str| -> Result<Vec<Package>> {
        let more = ["--source", source, "--accept-source-agreements"];
        Ok(packages(table(&ask(&[arguments, &more].concat())?), updates))
    };
    std::thread::scope(|scope| {
        let store = scope.spawn(|| list("msstore"));
        let mut all = list("winget");
        match store.join() {
            Ok(Ok(found)) => match &mut all {
                Ok(all) => all.extend(found),
                Err(_) => all = Ok(found),
            },
            Ok(Err(error)) => tracing::warn!("the Microsoft Store does not answer: {error:#}"),
            Err(_) => tracing::warn!("asking the Microsoft Store failed"),
        }
        all
    })
}

/// How well a name fits what was searched for: the same, then the same start, then the rest.
fn distance(name: &str, words: &str) -> u8 {
    let (name, words) = (name.to_lowercase(), words.to_lowercase());
    match name.strip_prefix(&words) {
        Some("") => 0,
        Some(_) => 1,
        None if name.contains(&words) => 2,
        None => 3,
    }
}

fn search(words: &str) -> Result<Vec<Package>> {
    let question = ["search", "--query", words, "--count", "60"];
    // The Microsoft Store has a page of its own for what it finds, if it is there.
    let mut found = if catalog::is_there() {
        let more = ["--source", "winget", "--accept-source-agreements"];
        packages(table(&ask(&[&question[..], &more].concat())?), false)
    } else {
        from_both(&question, false)?
    };
    // Stable, so that programs which fit equally well stay in winget's order.
    found.sort_by_key(|package| distance(&package.name, words));
    Ok(found)
}

fn updates() -> Result<Vec<Package>> {
    from_both(&["upgrade"], true)
}

fn installed() -> Result<Vec<Package>> {
    // `Available` is only there if one of them has an update, before `Source`.
    from_both(&["list"], false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Task {
    Install,
    Update,
    Remove,
}

/// How far an installation has come, from the last thing winget has drawn.
fn percent(text: &str) -> Option<f32> {
    let last = text.rsplit(['\r', '\n']).find(|part| !part.trim().is_empty())?;
    if let Some(at) = last.rfind('%') {
        let digits = last[..at].trim_end();
        let start = digits
            .rfind(|c: char| !c.is_ascii_digit())
            .map_or(0, |at| at + digits[at..].chars().next().map_or(1, char::len_utf8));
        return digits[start..].parse::<f32>().ok().map(|value| (value / 100.0).min(1.0));
    }
    // `12.0 MB / 48.0 MB`
    let (before, after) = last.rsplit_once(" / ")?;
    let bytes = |text: &str, first: bool| -> Option<f32> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let (value, unit) = if first {
            (*words.get(words.len().checked_sub(2)?)?, *words.last()?)
        } else {
            (*words.first()?, *words.get(1)?)
        };
        let factor = match unit {
            "KB" => 1.0,
            "MB" => 1024.0,
            "GB" => 1024.0 * 1024.0,
            _ => return None,
        };
        value.parse::<f32>().ok().map(|value| value * factor)
    };
    let (done, all) = (bytes(before, true)?, bytes(after, false)?);
    (all > 0.0).then(|| (done / all).min(1.0))
}

fn progress(task: Task, share: Option<f32>) -> String {
    match (task, share) {
        (Task::Remove, _) => "Removing…".into(),
        (_, Some(share)) if share < 1.0 => format!("{}%", (share * 100.0) as u32),
        (_, Some(_)) => "Installing…".into(),
        (_, None) => "Waiting…".into(),
    }
}

/// Opens what only parts of Windows can show. Where they need explorer.exe, that becomes the shell
/// for a while.
fn with_explorer(what: &str) -> windows::core::Result<()> {
    if shell::explorer_is_running() || host::is_there() {
        shell::launch(what)
    } else {
        shell::borrow_explorer(what)
    }
}

fn confirm(id: &str) -> bool {
    let items = vec![
        Item::new(1, format!("Remove {id} now")).glyph('\u{E74D}').danger(),
        Item::new(2, "Keep it").glyph('\u{E711}'),
    ];
    menu::show(items, cursor(), false) == Some(1)
}

/// An installer may ask Windows for more rights. winget has no window, so the question would wait
/// behind the others. The user has just pressed the button and looks at this window.
fn raise_question() {
    // SAFETY: a static class name; handles are passed by value and may be stale.
    unsafe {
        let class = w!("$$$Secure UAP Dummy Window Class For Interim Dialog");
        if let Ok(question) = FindWindowW(class, None)
            && IsIconic(question).as_bool()
        {
            SwitchToThisWindow(question, true);
        }
    }
}

fn carry_out(id: &str, task: Task, post: &Post<News>) -> Result<()> {
    // Not `--silent`: an installer that may not say anything cannot ask for rights either.
    let mut arguments = vec![
        match task {
            Task::Install => "install",
            Task::Update => "upgrade",
            Task::Remove => "uninstall",
        },
        "--id",
        id,
        "--exact",
        "--source",
        source(id),
        "--accept-source-agreements",
    ];
    if task != Task::Remove {
        // The page says so next to the button.
        arguments.push("--accept-package-agreements");
    }
    let mut child =
        winget(&arguments)?.stdout(Stdio::piped()).spawn().context("could not start winget")?;
    let mut output = child.stdout.take().context("no output")?;
    let (mut bytes, mut buffer) = (Vec::new(), [0; 4096]);
    let mut last = None;
    loop {
        let count = output.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
        let text = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(2000)..]).into_owned();
        let share = percent(&text);
        if share != last {
            last = share;
            post.send(News::Progress(id.to_owned(), share));
        }
    }
    let status = child.wait()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if !status.success() {
        bail!("{}", last_line(&text));
    }
    Ok(())
}

enum News {
    Found(String, Result<Vec<Package>>),
    Updates(Result<Vec<Package>>),
    Installed(Result<Vec<Package>>),
    Progress(String, Option<f32>),
    Done(String, Task, Result<()>),
    Picture(String, Option<Image>),
}

type List = RefCell<Option<std::result::Result<Vec<Package>, String>>>;

pub struct Store {
    page: Cell<usize>,
    shop: Shop,
    /// Which of the two sources of a search is shown.
    source: Cell<usize>,
    /// What the notice offers to open while explorer.exe is the shell.
    offer: Cell<Option<&'static str>>,
    search: Field,
    found: List,
    asked: RefCell<String>,
    updates: List,
    installed: List,
    /// What is being done, and how far it is.
    busy: RefCell<HashMap<String, (Task, Option<f32>)>>,
    pictures: RefCell<HashMap<String, Option<Icon>>>,
    notice: RefCell<Option<(String, bool)>>,
    list: Scroll,
    mail: Mailbox<News>,
}

impl Store {
    pub fn new() -> Self {
        Self {
            page: Cell::default(),
            shop: Shop::new(),
            source: Cell::default(),
            offer: Cell::default(),
            search: Field::default(),
            found: RefCell::default(),
            asked: RefCell::default(),
            updates: RefCell::default(),
            installed: RefCell::default(),
            busy: RefCell::default(),
            pictures: RefCell::default(),
            notice: RefCell::default(),
            list: Scroll::default(),
            mail: Mailbox::default(),
        }
    }

    fn look(&self, ui: Ui) {
        self.updates.take();
        self.installed.take();
        self.mail.work(ui, |post| _ = post.send(News::Updates(updates())));
        self.mail.work(ui, |post| {
            post.send(News::Installed(installed()));
        });
    }

    fn find(&self, ui: Ui) {
        let words = self.search.text().trim().to_owned();
        if words.is_empty() {
            return;
        }
        self.page.set(SEARCH);
        self.notice.take();
        self.offer.take();
        self.list.to(0.0);
        self.found.take();
        self.shop.search(&words);
        self.asked.replace(words.clone());
        self.mail.work(ui, move |post| {
            let found = search(&words);
            post.send(News::Found(words, found));
        });
    }

    fn start(&self, ui: Ui, id: &str, task: Task) {
        if self.busy.borrow().contains_key(id) {
            return;
        }
        self.notice.take();
        self.busy.borrow_mut().insert(id.to_owned(), (task, None));
        ui.timer(QUESTION_TIMER, 1000);
        let id = id.to_owned();
        self.mail.work(ui, move |post| {
            let result = carry_out(&id, task, post);
            post.send(News::Done(id, task, result));
        });
    }

    /// For the pages of the Microsoft Store.
    fn state(&self, id: &str) -> State {
        if let Some((task, share)) = self.busy.borrow().get(id) {
            return State::Busy(progress(*task, *share), *share);
        }
        match (self.has(id), self.newer(id)) {
            (_, true) => State::Old,
            (true, _) => State::Installed,
            _ => State::New,
        }
    }

    fn fulfil(&self, ui: Ui, wish: Wish) {
        match wish {
            Wish::Install(id) => self.start(ui, &id, Task::Install),
            Wish::Update(id) => self.start(ui, &id, Task::Update),
            Wish::Remove(id) => {
                if confirm(&self.shop.name_of(&id).unwrap_or_else(|| id.clone())) {
                    self.start(ui, &id, Task::Remove);
                }
            }
            Wish::Buy(id) => {
                let items = vec![
                    Item::new(1, "Buy on Microsoft's website").glyph('\u{E774}'),
                    Item::new(2, "Buy in the Microsoft Store app").glyph('\u{E719}'),
                    Item::separator(),
                    Item::new(3, "Not now").glyph('\u{E711}'),
                ];
                let result = match menu::show(items, cursor(), false) {
                    Some(1) => shell::launch(&format!("https://apps.microsoft.com/detail/{id}")),
                    Some(2) => with_explorer(&format!("{STORE}{id}")),
                    _ => return,
                };
                if let Err(error) = result {
                    self.notice.replace(Some((format!("Could not open it: {error}"), true)));
                }
            }
        }
    }

    fn has(&self, id: &str) -> bool {
        self.installed.borrow().as_ref().is_some_and(|list| {
            list.as_ref()
                .is_ok_and(|list| list.iter().any(|package| package.id.eq_ignore_ascii_case(id)))
        })
    }

    fn newer(&self, id: &str) -> bool {
        self.updates.borrow().as_ref().is_some_and(|list| {
            list.as_ref()
                .is_ok_and(|list| list.iter().any(|package| package.id.eq_ignore_ascii_case(id)))
        })
    }

    /// The program's icon if it is installed, otherwise its first letter on a color.
    fn draw_icon(&self, p: &mut P<'_>, area: Rect, name: &str, id: &str) {
        if let Some(Some(icon)) = self.pictures.borrow().get(name) {
            return p.icon(area, icon, 1.0);
        }
        if self.shop.draw_logo(p, area, name) {
            return;
        }
        const COLORS: [u32; 8] =
            [0x4a90ff, 0xe5685e, 0x35b37e, 0x9a6bff, 0xf0a030, 0x2fb5c7, 0xe0609a, 0x6f7bd9];
        let sum =
            id.bytes().fold(0usize, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
        p.tinted_glass(area, area.w * 0.26, Color::rgb(COLORS[sum % COLORS.len()]), 1.0);
        let letter: String = name
            .chars()
            .find(|c| c.is_alphanumeric())
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        p.label(area, &letter, Type::display(area.h * 0.5, 600), Color::WHITE, Align::Center);
    }

    /// The button at the end of a row, or how far it is.
    fn draw_action(&self, p: &mut P<'_>, area: Rect, id: &str, index: usize) {
        if let Some((task, share)) = self.busy.borrow().get(id) {
            let text = progress(*task, *share);
            p.label(
                Rect { h: area.h - 8.0, ..area },
                &text,
                theme::CAPTION,
                theme::muted(),
                Align::Center,
            );
            let track = rect(area.x, area.bottom() - 6.0, area.w, 4.0);
            p.fill(track, 2.0, theme::piece());
            let share = p.spring(("share", index), share.unwrap_or(0.04), Feel::SMOOTH);
            p.fill(Rect { w: track.w * share.clamp(0.0, 1.0), ..track }, 2.0, theme::accent());
            return;
        }
        match (self.has(id), self.newer(id)) {
            (_, true) => main_button(p, area, None, "Update", Id::Item("update", index)),
            (true, _) => button(p, area, None, "Remove", Id::Item("remove", index)),
            _ => main_button(p, area, None, "Install", Id::Item("install", index)),
        }
    }

    fn draw_discover(&self, p: &mut P<'_>, area: Rect) {
        let columns = (area.w / 270.0).floor().max(1.0) as usize;
        let w = (area.w - 12.0) / columns as f32;
        let h = 78.0;
        let heights: Vec<f32> = SHELVES
            .iter()
            .map(|(_, known)| 40.0 + known.len().div_ceil(columns) as f32 * h)
            .collect();
        self.list.draw(p, area, heights.iter().sum::<f32>() + 10.0, "list", |p, top| {
            let mut y = top;
            let mut number = 0;
            for ((name, known), height) in SHELVES.iter().zip(&heights) {
                p.label(
                    rect(area.x + 4.0, y, area.w, 34.0),
                    name,
                    theme::SUBTITLE,
                    theme::text(),
                    Align::Left,
                );
                for (index, (name, id, text)) in known.iter().enumerate() {
                    let card = rect(
                        area.x + (index % columns) as f32 * w,
                        y + 38.0 + (index / columns) as f32 * h,
                        w,
                        h,
                    )
                    .inset(4.0, 4.0);
                    let at = number + index;
                    if card.bottom() < area.y || card.y > area.bottom() {
                        continue;
                    }
                    p.card(card, 16.0);
                    self.draw_icon(
                        p,
                        rect(card.x + 12.0, card.center().1 - 21.0, 42.0, 42.0),
                        name,
                        id,
                    );
                    let words = rect(card.x + 64.0, card.y + 10.0, card.w - 160.0, 22.0);
                    p.label(words, name, theme::STRONG, theme::text(), Align::Left);
                    let line = rect(words.x, words.y + 21.0, words.w, 30.0);
                    p.paragraph(line, text, theme::SMALL, theme::muted(), Align::Left, 2);
                    let action = rect(card.right() - 90.0, card.center().1 - 15.0, 80.0, 30.0);
                    self.draw_action(p, action, id, at);
                }
                number += known.len();
                y += height;
            }
        });
    }

    fn draw_list(&self, p: &mut P<'_>, area: Rect, list: &List) {
        let page = self.page.get();
        let list = list.borrow();
        let packages = match &*list {
            None if page == SEARCH && self.asked.borrow().is_empty() => {
                return empty(
                    p,
                    area,
                    '\u{E721}',
                    "Search for a program",
                    "More than ten thousand are in the list of winget.",
                );
            }
            None => {
                return empty(
                    p,
                    area,
                    '\u{E895}',
                    "Asking winget…",
                    "The first time takes a little longer.",
                );
            }
            Some(Err(error)) => return empty(p, area, '\u{E783}', "winget does not answer", error),
            Some(Ok(list)) if list.is_empty() => {
                let (title, text) = match page {
                    UPDATES => ("Everything is up to date", ""),
                    SEARCH => ("Nothing found", "Try another word."),
                    _ => ("Nothing installed with a name that winget knows", ""),
                };
                return empty(p, area, '\u{E73E}', title, text);
            }
            Some(Ok(list)) => list,
        };
        let row = 60.0;
        self.list.draw(p, area, packages.len() as f32 * row, "list", |p, top| {
            for (index, package) in packages.iter().enumerate() {
                let card = rect(area.x, top + index as f32 * row, area.w - 12.0, row - 6.0);
                if card.bottom() < area.y || card.y > area.bottom() {
                    continue;
                }
                p.raised(card, 14.0, 0.4);
                self.draw_icon(
                    p,
                    rect(card.x + 10.0, card.center().1 - 17.0, 34.0, 34.0),
                    &package.name,
                    &package.id,
                );
                let words = rect(card.x + 56.0, card.y + 6.0, card.w - 160.0, 22.0);
                p.label(words, &package.name, theme::STRONG, theme::text(), Align::Left);
                let from_store = source(&package.id) == "msstore";
                let text = if from_store && package.available.is_empty() {
                    // It never says which version it has.
                    match package.version.as_str() {
                        "Unknown" => "Microsoft Store".to_owned(),
                        version => format!("Microsoft Store · {version}"),
                    }
                } else if package.available.is_empty() {
                    format!("{} · {}", package.id, package.version)
                } else {
                    format!("{} → {}", package.version, package.available)
                };
                p.label(
                    words.offset(0.0, 21.0),
                    &text,
                    theme::CAPTION,
                    theme::muted(),
                    Align::Left,
                );
                let action = rect(card.right() - 92.0, card.center().1 - 15.0, 82.0, 30.0);
                self.draw_action(p, action, &package.id, index);
            }
        });
    }

    fn id_at(&self, index: usize) -> Option<String> {
        let of = |list: &List| -> Option<String> {
            Some(list.borrow().as_ref()?.as_ref().ok()?.get(index)?.id.clone())
        };
        match self.page.get() {
            DISCOVER => SHELVES
                .iter()
                .flat_map(|(_, known)| *known)
                .nth(index)
                .map(|known| known.1.to_owned()),
            SEARCH => of(&self.found),
            UPDATES => of(&self.updates),
            _ => of(&self.installed),
        }
    }

    /// Whether a page of the Microsoft Store is shown.
    fn is_shop(&self) -> bool {
        let page = self.page.get();
        page < SHOP.len()
            || page == SEARCH
                && catalog::is_there()
                && (self.source.get() == 0 || self.shop.is_product_open())
    }

    /// "See all" on the first page leads to another one.
    fn follow_shop(&self) {
        if self.page.get() < SHOP.len()
            && let Some(index) = SHOP.iter().position(|page| *page == self.shop.page())
        {
            self.page.set(index);
        }
    }

    /// Icons of installed programs, from the Start menu.
    fn fetch_pictures(&self, ui: Ui, names: Vec<String>) {
        self.mail.work(ui, move |post| {
            let mut links = Vec::new();
            for variable in ["APPDATA", "ProgramData"] {
                if let Some(root) = std::env::var_os(variable) {
                    let menu = std::path::PathBuf::from(root)
                        .join(r"Microsoft\Windows\Start Menu\Programs");
                    links.extend(crate::files::walk(&menu, &["lnk"], 1000));
                }
            }
            for name in names {
                let wanted = name.to_lowercase();
                let link = links.iter().find(|link| {
                    let stem =
                        link.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
                    stem.len() > 2 && (wanted.starts_with(&stem) || stem.starts_with(&wanted))
                });
                let picture = link
                    .and_then(|link| image::from_shell_item(&link.display().to_string(), 64).ok());
                if picture.is_some() && !post.send(News::Picture(name, picture)) {
                    return;
                }
            }
        });
    }
}

impl App for Store {
    fn size(&self) -> (f32, f32) {
        (1120.0, 760.0)
    }

    fn timer(&self, ui: Ui, id: usize) {
        if self.busy.borrow().is_empty() {
            ui.stop_timer(id);
        } else {
            raise_question();
        }
    }

    fn opened(&self, ui: Ui) {
        self.shop.start(ui);
        self.look(ui);
    }

    fn arguments(&self, ui: Ui, words: Vec<String>) {
        if let Some((first, name)) = words.split_first()
            && first == shell::NEEDS_EXPLORER
        {
            let name = name.join(" ");
            let text = format!("{name} needs Windows Explorer to show its window.");
            self.notice.replace(Some((text, true)));
            self.offer.set((name == "Xbox").then_some(XBOX));
            return;
        }
        self.search.set(&words.join(" "));
        self.find(ui);
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let area = area.inset(12.0, 12.0);
        let page = self.page.get();
        let side = 168.0;
        for (index, (name, glyph)) in PAGES.into_iter().enumerate() {
            let row = rect(area.x, area.y + index as f32 * 42.0, side, 38.0);
            side_row(p, row, glyph, name, index == page, Id::Item("page", index));
            if index == UPDATES
                && let Some(Ok(list)) = &*self.updates.borrow()
                && !list.is_empty()
            {
                let line = row.skip_right(12.0);
                p.label(
                    line,
                    &list.len().to_string(),
                    theme::CAPTION_STRONG,
                    theme::accent(),
                    Align::Right,
                );
            }
        }
        let note = rect(area.x + 4.0, area.bottom() - 74.0, side - 8.0, 74.0);
        let text = "By installing you accept the license of the program and the terms of its source: its maker or the Microsoft Store.";
        p.paragraph(note, text, theme::SMALL, theme::faint(), Align::Left, 5);
        let place = area.skip_left(side + 14.0);
        let field = Rect { h: 36.0, w: place.w - 12.0, ..place };
        app::field(
            p,
            field,
            &self.search,
            "Search apps, games and programs",
            true,
            Id::Act("search"),
        );
        let mut list = rect(place.x, place.y + 48.0, place.w, place.h - 48.0);
        if let Some((text, bad)) = &*self.notice.borrow() {
            let line = Rect { h: 34.0, w: list.w - 12.0, ..list };
            p.fill(
                line,
                12.0,
                if *bad { theme::danger().alpha(0.4) } else { theme::good().alpha(0.25) },
            );
            let mut words = line.inset(14.0, 0.0);
            if self.offer.get().is_some() {
                let button = rect(line.right() - 196.0, line.y + 4.0, 190.0, line.h - 8.0);
                p.button(button, 9.0, Id::Act("offer"));
                let (kind, color) = (theme::CAPTION_STRONG, theme::text());
                p.label(button, "Switch to it for a while", kind, color, Align::Center);
                words = words.skip_right(200.0);
            }
            p.label(words, text, theme::CAPTION, theme::text(), Align::Left);
            list = rect(list.x, list.y + 42.0, list.w, list.h - 42.0);
        }
        self.shop.begin();
        let state = |id: &str| self.state(id);
        match page {
            page if page < SHOP.len() => self.shop.draw(p, list, &state),
            DISCOVER => self.draw_discover(p, list),
            SEARCH if self.shop.is_product_open() => self.shop.draw(p, list, &state),
            SEARCH if self.asked.borrow().is_empty() || !catalog::is_there() => {
                self.draw_list(p, list, &self.found);
            }
            SEARCH => {
                let line = Rect { h: 36.0, w: 320.0, ..list };
                tabs(p, line, &["Microsoft Store", "Other programs"], self.source.get(), "source");
                list = rect(list.x, list.y + 44.0, list.w, list.h - 44.0);
                if self.source.get() == 0 {
                    self.shop.draw(p, list, &state);
                } else {
                    self.draw_list(p, list, &self.found);
                }
            }
            UPDATES => {
                let any = self
                    .updates
                    .borrow()
                    .as_ref()
                    .is_some_and(|l| l.as_ref().is_ok_and(|l| !l.is_empty()));
                if any {
                    main_button(
                        p,
                        Rect { w: 120.0, h: 34.0, ..list },
                        Some('\u{E895}'),
                        "Update all",
                        Id::Act("all"),
                    );
                    list = rect(list.x, list.y + 44.0, list.w, list.h - 44.0);
                }
                self.draw_list(p, list, &self.updates);
            }
            _ => self.draw_list(p, list, &self.installed),
        }
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id: Id::Item("page", index), button: Button::Left, .. } => {
                self.page.set(index);
                self.notice.take();
                self.offer.take();
                self.list.to(0.0);
                if let Some(page) = SHOP.get(index) {
                    self.shop.show(*page);
                }
            }
            Input::Click { id: Id::Item("source", index), button: Button::Left, .. } => {
                self.source.set(index);
            }
            Input::Click { id: Id::Act("offer"), button: Button::Left, .. } => {
                if let Some(what) = self.offer.take() {
                    self.notice.take();
                    if let Err(error) = with_explorer(what) {
                        self.notice.replace(Some((format!("Could not switch: {error}"), true)));
                    }
                }
            }
            Input::Click {
                id: Id::Item(name @ ("install" | "update" | "remove"), index),
                button: Button::Left,
                ..
            } => {
                let task = match name {
                    "install" => Task::Install,
                    "update" => Task::Update,
                    _ => Task::Remove,
                };
                if let Some(id) = self.id_at(index) {
                    // One click too much must not cost a program.
                    if task == Task::Remove && !confirm(&id) {
                        return;
                    }
                    self.start(ui, &id, task);
                }
            }
            Input::Click { id: Id::Act("all"), .. } => {
                let ids: Vec<String> = match &*self.updates.borrow() {
                    Some(Ok(list)) => list.iter().map(|package| package.id.clone()).collect(),
                    _ => Vec::new(),
                };
                ids.iter().for_each(|id| self.start(ui, id, Task::Update));
            }
            Input::Click { id, button: Button::Left, .. } => {
                if let Some(wish) = self.shop.click(id) {
                    self.fulfil(ui, wish);
                }
                self.follow_shop();
            }
            Input::Move { held: Some(Id::Act("list")), at } => self.list.drag(at.1),
            Input::Move { held: Some(Id::Act("shop")), at } => self.shop.drag(at.1),
            Input::Wheel { notches, .. } if self.is_shop() => self.shop.wheel(notches),
            Input::Wheel { notches, .. } => self.list.wheel(notches),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, ui: Ui, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_RETURN => self.find(ui),
            VK_ESCAPE if self.is_shop() && self.shop.back() => {}
            VK_ESCAPE => self.search.set(""),
            VK_F5 => {
                self.shop.forget();
                self.look(ui);
            }
            _ => return self.search.key(key) != Reaction::Ignored,
        }
        true
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        self.search.character(unit)
    }

    fn news(&self, ui: Ui) {
        self.shop.news();
        while let Some(news) = self.mail.take() {
            let plain = |result: Result<Vec<Package>>| {
                result.map_err(|error| {
                    tracing::warn!("winget: {error:#}");
                    format!("{error:#}")
                })
            };
            match news {
                News::Found(words, found) => {
                    if *self.asked.borrow() == words {
                        self.found.replace(Some(plain(found)));
                    }
                }
                News::Updates(list) => _ = self.updates.replace(Some(plain(list))),
                News::Installed(list) => {
                    if let Ok(list) = &list {
                        let names = list.iter().map(|package| package.name.clone()).collect();
                        self.fetch_pictures(ui, names);
                    }
                    self.installed.replace(Some(plain(list)));
                }
                News::Progress(id, share) => {
                    if let Some((_, known)) = self.busy.borrow_mut().get_mut(&id) {
                        *known = share.or(*known);
                    }
                }
                News::Done(id, task, result) => {
                    self.busy.borrow_mut().remove(&id);
                    self.offer.take();
                    let name = self.shop.name_of(&id).unwrap_or_else(|| id.clone());
                    let notice = match (&result, task) {
                        (Ok(()), Task::Install) => (format!("{name} is installed"), false),
                        (Ok(()), Task::Update) => (format!("{name} is up to date"), false),
                        (Ok(()), Task::Remove) => (format!("{name} is removed"), false),
                        (Err(error), _) => {
                            tracing::warn!(id, "winget: {error:#}");
                            (format!("{name}: {error:#}"), true)
                        }
                    };
                    self.notice.replace(Some(notice));
                    if self.busy.borrow().is_empty() {
                        self.look(ui);
                    }
                }
                News::Picture(name, picture) => {
                    self.pictures.borrow_mut().insert(name, picture.map(Icon::from));
                }
            }
        }
    }

    fn closing(&self, ui: Ui) -> bool {
        app::remember_place("store", ui);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        catalog::{Details, Product, Query},
        *,
    };

    const LIST: &str = "\r   - \r   \\ \r                                \rName              Id                Version     Available Source\r\n\
        --------------------------------------------------------------------\r\n\
        VLC media player  VideoLAN.VLC      3.0.23      3.0.24    winget\r\n\
        متصفح تجربة       Some.Browser      1.0         2.0       winget\r\n\
        2 upgrades available.\r\n";

    #[test]
    fn tables_of_winget() {
        let list = packages(table(LIST), true);
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].name, "VLC media player");
        assert_eq!(
            (list[0].id.as_str(), list[0].version.as_str(), list[0].available.as_str()),
            ("VideoLAN.VLC", "3.0.23", "3.0.24")
        );
        assert_eq!(list[1].id, "Some.Browser");
        assert!(table("No package found matching input criteria.").is_empty());
        assert!(table("").is_empty());
    }

    #[test]
    fn both_sources() {
        assert_eq!(source("9NCBCSZSJRSB"), "msstore");
        assert_eq!(source("XP89DCGQ3K6VLD"), "msstore");
        assert_eq!(source("Valve.Steam"), "winget");
        assert_eq!(source("ABCDEFGHIJKLMN"), "winget");
        // Its table has no version, and a column for why it was found.
        let text = "Name      Id            Version Match         Source\n\
                    -----------------------------------------------------\n\
                    WhatsApp  9NKSQGP7F2NH  Unknown               msstore\n";
        let found = packages(table(text), false);
        assert_eq!((found[0].name.as_str(), found[0].id.as_str()), ("WhatsApp", "9NKSQGP7F2NH"));
        let names = ["Beeper", "My WhatsApp", "WhatsApp AI", "WhatsApp"];
        let order = names.map(|name| distance(name, "whatsapp"));
        assert_eq!(order, [3, 2, 1, 0]);
    }

    #[test]
    fn progress() {
        assert_eq!(percent("abc\r  ██████▒▒▒▒  45%"), Some(0.45));
        assert_eq!(percent("\r  ███▒▒▒  1024 KB / 4.00 MB"), Some(0.25));
        assert_eq!(percent("Starting package install..."), None);
        assert_eq!(percent(""), None);
        assert_eq!(last_line("a\r\nError here\r\n   \r\n"), "Error here");
    }

    #[test]
    fn can_be_drawn() {
        let store = Store::new();
        store
            .installed
            .replace(Some(Ok(vec![Package { id: "7zip.7zip".into(), ..Default::default() }])));
        store.updates.replace(Some(Ok(packages(table(LIST), true))));
        store.busy.borrow_mut().insert("Mozilla.Firefox".into(), (Task::Install, Some(0.4)));
        store.page.set(DISCOVER);
        app::picture(store, "store", (980.0, 700.0), 1.0);
    }

    fn product(index: usize) -> Product {
        let sale = index.is_multiple_of(2);
        Product {
            id: format!("9TEST{index}"),
            name: ["A game", "Something with a very long name indeed", "Music"][index % 3].into(),
            publisher: "Somebody".into(),
            category: "Action & adventure".into(),
            price: if index % 3 == 2 { "Free".into() } else { "$22.49".into() },
            amount: if index % 3 == 2 { 0.0 } else { 22.49 },
            before: (sale && index % 3 != 2).then(|| "$29.99".into()),
            discount: 25,
            game_pass: index.is_multiple_of(4),
            wide: Some("https://a.b/wide".into()),
            stars: 4.3,
            ratings: 63_154,
            ..Product::default()
        }
    }

    #[test]
    fn the_shop_can_be_drawn() {
        let list = || (0..12).map(product).collect::<Vec<_>>();
        let filled = || {
            let store = Store::new();
            store.shop.fill(Query::sale(true), list());
            store.shop.fill(Query::list(false, "top-free"), list());
            store
        };
        app::picture(filled(), "shop-home", (1120.0, 760.0), 1.0);
        for (index, page) in SHOP.into_iter().enumerate().skip(1) {
            let store = filled();
            store.page.set(index);
            store.shop.show(page);
            app::picture(store, "shop-list", (700.0, 500.0), 1.5);
        }
        let store = filled();
        store.shop.open(Details {
            product: product(0),
            description: "First line.\n\nMore about it. ".repeat(20),
            screenshots: vec!["https://a.b/1".into(), "https://a.b/2".into()],
            age: "TEEN".into(),
        });
        app::picture(store, "shop-product", (1120.0, 760.0), 1.0);
    }
}
