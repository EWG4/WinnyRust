//! The pages with what the Microsoft Store offers: start, lists, deals, search and products.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{Arc, Condvar, Mutex, PoisonError},
};

use rs_ui::{
    geometry::{Color, Rect, rect},
    image::Image,
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    text::Type,
    theme,
};

use super::catalog::{self, Details, Fit, Product, Query};
use crate::app::{Id, Mailbox, P, Scroll, Ui, empty, tabs};

/// Cards are at least this wide.
const CARD: f32 = 144.0;
const GAP: f32 = 12.0;
/// The words below the picture of a card.
const WORDS: f32 = 78.0;
const HEAD: f32 = 44.0;
/// More pictures than this are only kept while they are on the screen.
const PICTURES: usize = 160;
const SCREENSHOT: (f32, f32) = (356.0, 200.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Home,
    Apps,
    Games,
    Deals,
    Found,
}

const LISTINGS: [&[(&str, &str)]; 2] = [
    &[
        ("Top free", "top-free"),
        ("Top paid", "top-paid"),
        ("New", "new-and-trending"),
        ("Most popular", "most-popular"),
        ("Best selling", "top-grossing"),
    ],
    &[("Top free", "top-free"), ("Top paid", "top-paid"), ("Best selling", "top-grossing")],
];

/// The rows of the first page.
fn rows() -> [(&'static str, Query); 7] {
    let game_pass = Query::Browse {
        games: true,
        listing: "top-paid",
        sale: false,
        game_pass: true,
        category: String::new(),
    };
    [
        ("Deals on games", Query::sale(true)),
        ("Top free apps", Query::list(false, "top-free")),
        ("Top free games", Query::list(true, "top-free")),
        ("Included with Game Pass", game_pass),
        ("New apps", Query::list(false, "new-and-trending")),
        ("Best selling games", Query::list(true, "top-paid")),
        ("Deals on apps", Query::sale(false)),
    ]
}

/// What a program is to this computer.
pub enum State {
    New,
    /// What is being done, and how far it is.
    Busy(String, Option<f32>),
    Installed,
    Old,
}

/// What a click asks of the rest of the store.
#[derive(Debug, PartialEq)]
pub enum Wish {
    Install(String),
    Update(String),
    Remove(String),
    Buy(String),
}

#[derive(Default)]
struct Shelf {
    products: Vec<Product>,
    /// The last page that was asked for.
    page: usize,
    waiting: bool,
    ended: bool,
    error: Option<String>,
}

enum Job {
    List(Query, usize),
    Details(String),
    Categories(bool),
    Logo(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Art {
    url: String,
    size: (u32, u32),
    /// In pixels.
    radius: u32,
    fit: Fit,
}

enum Answer {
    List(Query, usize, Result<Vec<Product>, String>),
    /// The same products with more about them.
    More(Vec<Product>),
    Details(String, Box<Result<Details, String>>),
    Categories(bool, Vec<String>),
    Logo(String, Option<String>),
    Picture(Art, Option<Image>),
}

/// Work for a few threads, which wait while there is none.
struct Queue<T> {
    list: Mutex<Vec<T>>,
    ready: Condvar,
}

impl<T> Queue<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self { list: Mutex::default(), ready: Condvar::new() })
    }

    fn add(&self, job: T) {
        self.list.lock().unwrap_or_else(PoisonError::into_inner).push(job);
        self.ready.notify_one();
    }

    /// The newest first: that is what one looks at.
    fn next(&self, newest: bool) -> T {
        let mut list = self.list.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if newest && let Some(job) = list.pop() {
                return job;
            }
            if !list.is_empty() {
                return list.remove(0);
            }
            list = self.ready.wait(list).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Picture {
    image: Option<Rc<Image>>,
    used: bool,
}

/// The description, broken into lines for one width.
#[derive(Default)]
struct Lines {
    of: (String, u32),
    lines: Vec<String>,
}

pub struct Shop {
    ui: Cell<Option<Ui>>,
    page: Cell<Page>,
    /// Products that are open, the last one on top.
    open: RefCell<Vec<String>>,
    words: RefCell<String>,
    listing: [Cell<usize>; 2],
    category: RefCell<[String; 2]>,
    sale: [Cell<bool>; 2],
    game_pass: Cell<bool>,
    deals: Cell<usize>,
    shelves: RefCell<HashMap<Query, Shelf>>,
    steps: RefCell<HashMap<Query, usize>>,
    known: RefCell<HashMap<String, Product>>,
    details: RefCell<HashMap<String, Option<Result<Details, String>>>>,
    categories: RefCell<[Vec<String>; 2]>,
    asked: RefCell<HashSet<String>>,
    logos: RefCell<HashMap<String, Option<String>>>,
    pictures: RefCell<HashMap<Art, Picture>>,
    lines: RefCell<Lines>,
    shot: Cell<usize>,
    /// What the numbers in this frame mean.
    targets: RefCell<Vec<String>>,
    queries: RefCell<Vec<Query>>,
    list: Scroll,
    product: Scroll,
    jobs: Arc<Queue<Job>>,
    wanted: Arc<Queue<Art>>,
    mail: Mailbox<Answer>,
}

impl Shop {
    pub fn new() -> Self {
        Self {
            ui: Cell::new(None),
            page: Cell::new(Page::Home),
            open: RefCell::default(),
            words: RefCell::default(),
            listing: Default::default(),
            category: RefCell::default(),
            sale: Default::default(),
            game_pass: Cell::default(),
            deals: Cell::default(),
            shelves: RefCell::default(),
            steps: RefCell::default(),
            known: RefCell::default(),
            details: RefCell::default(),
            categories: RefCell::default(),
            asked: RefCell::default(),
            logos: RefCell::default(),
            pictures: RefCell::default(),
            lines: RefCell::default(),
            shot: Cell::default(),
            targets: RefCell::default(),
            queries: RefCell::default(),
            list: Scroll::default(),
            product: Scroll::default(),
            jobs: Queue::new(),
            wanted: Queue::new(),
            mail: Mailbox::default(),
        }
    }

    /// Before this, nothing is asked of the internet.
    pub fn start(&self, ui: Ui) {
        self.ui.set(Some(ui));
        for _ in 0..3 {
            let jobs = Arc::clone(&self.jobs);
            self.mail.work(ui, move |post| {
                loop {
                    if !answer(jobs.next(false), &|answer| post.send(answer)) {
                        return;
                    }
                }
            });
        }
        for _ in 0..5 {
            let wanted = Arc::clone(&self.wanted);
            self.mail.work(ui, move |post| {
                loop {
                    let art = wanted.next(true);
                    let image = catalog::picture(&art.url, art.size, art.radius as f32, art.fit)
                        .inspect_err(|error| tracing::warn!("no picture: {error:#}"));
                    if !post.send(Answer::Picture(art, image.ok())) {
                        return;
                    }
                }
            });
        }
        self.mail.work(ui, |_| catalog::clean());
    }

    pub fn page(&self) -> Page {
        self.page.get()
    }

    pub fn show(&self, page: Page) {
        self.page.set(page);
        self.open.borrow_mut().clear();
        self.list.to(0.0);
    }

    pub fn search(&self, words: &str) {
        self.words.replace(words.to_owned());
        self.show(Page::Found);
    }

    pub fn is_product_open(&self) -> bool {
        !self.open.borrow().is_empty()
    }

    /// Returns whether there was something to go back from.
    pub fn back(&self) -> bool {
        self.product.to(0.0);
        self.shot.set(0);
        self.open.borrow_mut().pop().is_some()
    }

    /// Everything is asked for again.
    pub fn forget(&self) {
        self.shelves.borrow_mut().clear();
        self.details.borrow_mut().clear();
    }

    pub fn wheel(&self, notches: f32) {
        if self.is_product_open() { self.product.wheel(notches) } else { self.list.wheel(notches) }
    }

    pub fn drag(&self, y: f32) {
        if self.is_product_open() { self.product.drag(y) } else { self.list.drag(y) }
    }

    pub fn name_of(&self, id: &str) -> Option<String> {
        self.known.borrow().get(id).map(|product| product.name.clone())
    }

    fn ask(&self, job: Job) {
        if self.ui.get().is_some() {
            self.jobs.add(job);
        }
    }

    /// Makes sure that this list is there, or on its way.
    fn need(&self, query: &Query, more: bool) {
        let mut shelves = self.shelves.borrow_mut();
        let shelf = shelves.entry(query.clone()).or_default();
        let first = shelf.page == 0;
        if shelf.waiting || shelf.ended || shelf.error.is_some() || !(first || more) {
            return;
        }
        shelf.waiting = true;
        shelf.page += 1;
        self.ask(Job::List(query.clone(), shelf.page));
    }

    pub fn news(&self) {
        while let Some(answer) = self.mail.take() {
            match answer {
                Answer::List(query, page, found) => {
                    let mut shelves = self.shelves.borrow_mut();
                    let Some(shelf) = shelves.get_mut(&query).filter(|shelf| shelf.page == page)
                    else {
                        continue;
                    };
                    shelf.waiting = false;
                    match found {
                        Ok(found) => {
                            let new: Vec<Product> = found
                                .into_iter()
                                .filter(|new| shelf.products.iter().all(|old| old.id != new.id))
                                .collect();
                            shelf.ended = new.is_empty() || !query.has_pages();
                            let mut known = self.known.borrow_mut();
                            for product in &new {
                                known.entry(product.id.clone()).or_insert_with(|| product.clone());
                            }
                            shelf.products.extend(new);
                        }
                        // A later page that is not there is the end of the list.
                        Err(_) if page > 1 => shelf.ended = true,
                        Err(error) => shelf.error = Some(error),
                    }
                }
                Answer::More(products) => {
                    let mut shelves = self.shelves.borrow_mut();
                    for new in products {
                        let all = shelves.values_mut().flat_map(|shelf| &mut shelf.products);
                        all.filter(|old| old.id == new.id).for_each(|old| *old = new.clone());
                        self.known.borrow_mut().insert(new.id.clone(), new);
                    }
                }
                Answer::Details(id, details) => {
                    if let Ok(details) = &*details {
                        self.known.borrow_mut().insert(id.clone(), details.product.clone());
                    }
                    self.details.borrow_mut().insert(id, Some(*details));
                }
                Answer::Categories(games, names) => {
                    self.categories.borrow_mut()[usize::from(games)] = names;
                }
                Answer::Logo(name, url) => _ = self.logos.borrow_mut().insert(name, url),
                Answer::Picture(art, image) => {
                    if let Some(place) = self.pictures.borrow_mut().get_mut(&art) {
                        place.image = image.map(Rc::new);
                    }
                }
            }
        }
    }

    // Drawing.

    pub fn begin(&self) {
        self.targets.borrow_mut().clear();
        self.queries.borrow_mut().clear();
        let mut pictures = self.pictures.borrow_mut();
        if pictures.len() > PICTURES {
            pictures.retain(|_, picture| picture.used);
        }
        pictures.values_mut().for_each(|picture| picture.used = false);
    }

    /// A picture from the internet, or its empty place until it is there.
    fn art(&self, p: &mut P<'_>, area: Rect, url: &str, radius: f32, fit: Fit) -> bool {
        if url.is_empty() {
            return false;
        }
        let pixels = |length: f32| (length * p.scale()).round().max(1.0) as u32;
        let art = Art {
            url: url.to_owned(),
            size: (pixels(area.w), pixels(area.h)),
            radius: pixels(theme::round(radius)),
            fit,
        };
        let mut pictures = self.pictures.borrow_mut();
        if let Some(picture) = pictures.get_mut(&art) {
            picture.used = true;
            if let Some(image) = &picture.image {
                let light = p.spring_from(("art", url), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
                p.picture(area, image, light);
                return true;
            }
            return false;
        }
        if self.ui.get().is_some() {
            pictures.insert(art.clone(), Picture { image: None, used: true });
            self.wanted.add(art);
        }
        false
    }

    /// The picture of a program that is not from the Microsoft Store, if that has the same one.
    pub fn draw_logo(&self, p: &mut P<'_>, area: Rect, name: &str) -> bool {
        let known = self.logos.borrow().get(name).cloned();
        match known {
            Some(Some(url)) => self.art(p, area, &url, area.w * 0.2, Fit::Whole),
            Some(None) => false,
            None => {
                if self.ui.get().is_some() && self.asked.borrow_mut().insert(name.to_owned()) {
                    self.ask(Job::Logo(name.to_owned()));
                }
                false
            }
        }
    }

    fn target(&self, id: &str) -> usize {
        let mut targets = self.targets.borrow_mut();
        targets.push(id.to_owned());
        targets.len() - 1
    }

    fn query(&self, query: &Query) -> usize {
        let mut queries = self.queries.borrow_mut();
        queries.push(query.clone());
        queries.len() - 1
    }

    pub fn draw(&self, p: &mut P<'_>, area: Rect, state: &dyn Fn(&str) -> State) {
        let open = self.open.borrow().last().cloned();
        if let Some(id) = open {
            return self.draw_product(p, area, &id, state);
        }
        match self.page.get() {
            Page::Home => self.draw_home(p, area, state),
            Page::Apps => self.draw_browse(p, area, false, state),
            Page::Games => self.draw_browse(p, area, true, state),
            Page::Deals => {
                let line = Rect { h: 36.0, w: 240.0, ..area };
                let games = self.deals.get() == 0;
                tabs(p, line, &["Games", "Apps"], self.deals.get(), "deals");
                let list = rect(area.x, area.y + 44.0, area.w, area.h - 44.0);
                self.draw_grid(p, list, &Query::sale(games), state);
            }
            Page::Found => {
                let query = Query::Search(self.words.borrow().clone());
                self.draw_grid(p, area, &query, state);
            }
        }
    }

    fn draw_home(&self, p: &mut P<'_>, area: Rect, state: &dyn Fn(&str) -> State) {
        let rows = rows();
        self.need(&rows[0].1, false);
        if self.draw_problem(p, area, &rows[0].1) {
            return;
        }
        let hero = (area.w * 0.15).floor().clamp(95.0, 150.0) * 2.0;
        let tall = |query: &Query| matches!(query, Query::Browse { games: true, .. });
        let card = columns(area.w - 14.0).1;
        let height = |query: &Query| HEAD + card_height(tall(query), card) + 14.0;
        let content = hero + 14.0 + rows.iter().map(|(_, query)| height(query)).sum::<f32>();
        self.list.draw(p, area, content, "shop", |p, top| {
            let width = area.w - 14.0;
            self.draw_heroes(p, rect(area.x, top, width, hero), &rows[0].1);
            let mut y = top + hero + 14.0;
            for (index, (title, query)) in rows.iter().enumerate() {
                let line = rect(area.x, y, width, height(query));
                y += line.h;
                // Not asked for before one gets there.
                if line.y < area.bottom() + 200.0 && line.bottom() > area.y {
                    self.need(query, false);
                }
                self.draw_shelf(p, line, title, query, tall(query), index, state, area);
            }
        });
    }

    /// The best deals, with large pictures.
    fn draw_heroes(&self, p: &mut P<'_>, area: Rect, query: &Query) {
        let shelves = self.shelves.borrow();
        let products = shelves.get(query).map_or(&[][..], |shelf| &shelf.products);
        let shown: Vec<&Product> =
            products.iter().filter(|product| product.wide.is_some()).take(3).collect();
        // In steps, so that a window that changes its size does not need new pictures each time.
        let large = ((area.w * 0.64) / 40.0).floor() * 40.0;
        let small = area.w - large - GAP;
        let half = ((area.h - GAP) / 2.0).floor();
        let places = [
            rect(area.x, area.y, large, area.h),
            rect(area.x + large + GAP, area.y, small, half),
            rect(area.x + large + GAP, area.y + half + GAP, small, half),
        ];
        for (index, place) in places.into_iter().enumerate() {
            // Whole points, so that all layers end at the same pixel.
            let place = rect(place.x.floor(), place.y.floor(), place.w.floor(), place.h);
            p.fill(place, 16.0, theme::piece());
            let Some(product) = shown.get(index) else { continue };
            let id = Id::Item("product", self.target(&product.id));
            let touch = p.zone(place, id);
            let url = product.wide.as_deref().unwrap_or_default();
            self.art(p, place, url, 16.0, Fit::Cover);
            let dark = Color::rgb(0);
            p.shade(place, 16.0, dark.alpha(0.0), dark.alpha(0.82));
            let light = p.spring(("hero", index), f32::from(touch.hovered), Feel::SNAPPY);
            if light > 0.01 {
                p.stroke(place, 16.0, Color::WHITE.alpha(0.6 * light.clamp(0.0, 1.0)));
            }
            let (kind, h) = if index == 0 { (theme::TITLE, 36.0) } else { (theme::STRONG, 20.0) };
            let side = if index == 0 { 22.0 } else { 14.0 };
            let line =
                rect(place.x + side, place.bottom() - side - 20.0, place.w - 2.0 * side, 20.0);
            draw_price(p, line, product, Color::WHITE);
            let name = rect(line.x, line.y - h - 4.0, line.w, h);
            p.label(name, &product.name, kind, Color::WHITE, Align::Left);
        }
    }

    #[expect(clippy::too_many_arguments, reason = "one row of the first page")]
    fn draw_shelf(
        &self,
        p: &mut P<'_>,
        area: Rect,
        title: &str,
        query: &Query,
        tall: bool,
        number: usize,
        state: &dyn Fn(&str) -> State,
        seen: Rect,
    ) {
        let query_number = self.query(query);
        let (columns, card, gap) = columns(area.w);
        let shelves = self.shelves.borrow();
        let products = shelves.get(query).map_or(&[][..], |shelf| &shelf.products);
        let last = products.len().div_ceil(columns).max(1) - 1;
        let step = self.steps.borrow().get(query).copied().unwrap_or(0).min(last);

        let head = Rect { h: HEAD, ..area };
        let words = p.text_width(title, theme::SUBTITLE);
        p.label(head, title, theme::SUBTITLE, theme::text(), Align::Left);
        if query.has_pages() {
            let all = rect(head.x + words + 12.0, head.y + 9.0, 72.0, 28.0);
            let color = p.plain(all, Id::Item("all", query_number), theme::accent());
            p.label(all, "See all", theme::CAPTION_STRONG, color, Align::Center);
        }
        for (index, (glyph, name, active)) in
            [('\u{E76B}', "before", step > 0), ('\u{E76C}', "after", step < last)]
                .into_iter()
                .enumerate()
        {
            let x = head.right() - 68.0 + index as f32 * 36.0;
            let button = rect(x, head.y + 7.0, 32.0, 30.0);
            if active {
                p.button(button, 10.0, Id::Item(name, query_number));
            }
            let color = if active { theme::text() } else { theme::disabled() };
            p.glyph(button, glyph, 11.0, color);
        }

        let row = rect(area.x, head.bottom(), area.w, card_height(tall, card));
        let slide = p.spring(("shelf", number, title), step as f32, Feel::SMOOTH);
        let width = area.w + gap;
        // The cards may reach a little above their row when they are lit.
        p.clipped(row.inset(-3.0, -3.0), |p| {
            for index in 0..products.len().max(columns) {
                let place =
                    rect(row.x + index as f32 * (card + gap) - slide * width, row.y, card, row.h);
                let on_screen = place.right() > row.x && place.x < row.right();
                let on_screen = on_screen && place.bottom() > seen.y && place.y < seen.bottom();
                match products.get(index) {
                    Some(product) => {
                        let target = self.target(&product.id);
                        if on_screen {
                            self.draw_card(p, place, product, tall, target, state);
                        }
                    }
                    None if on_screen => draw_blank(p, place, tall),
                    None => {}
                }
            }
        });
    }

    fn draw_card(
        &self,
        p: &mut P<'_>,
        area: Rect,
        product: &Product,
        tall: bool,
        target: usize,
        state: &dyn Fn(&str) -> State,
    ) {
        let touch = p.button(area, 14.0, Id::Item("product", target));
        let height = card_height(tall, area.w) - WORDS;
        let top = Rect { h: height, ..area }.inset(5.0, 5.0);
        let cover = product.tall.as_deref().filter(|_| tall);
        if let Some(url) = cover {
            if !self.art(p, top, url, 10.0, Fit::Cover) {
                p.fill(top, 10.0, theme::piece());
            }
        } else {
            p.fill(top, 10.0, theme::piece());
            let grown = p.spring(("card", target), f32::from(touch.hovered), Feel::SNAPPY);
            // Moves instead of growing: another size would be another picture.
            let logo = top.middle(72.0, 72.0).offset(0.0, -2.0 * grown);
            if !self.art(p, logo, &product.logo, 14.0, Fit::Whole) {
                let letter: String =
                    product.name.chars().take(1).flat_map(char::to_uppercase).collect();
                p.label(logo, &letter, Type::display(30.0, 600), theme::faint(), Align::Center);
            }
        }
        let words = rect(area.x + 10.0, area.y + height + 4.0, area.w - 20.0, 18.0);
        p.label(words, &product.name, theme::CAPTION_STRONG, theme::text(), Align::Left);
        let line = Rect { h: 16.0, ..words.offset(0.0, 19.0) };
        let (text, color) = if product.game_pass {
            ("Game Pass", theme::good())
        } else {
            (product.category.as_str(), theme::faint())
        };
        p.label(line, text, theme::SMALL, color, Align::Left);
        let line = Rect { h: 20.0, ..words.offset(0.0, 39.0) };
        match state(&product.id) {
            State::New => draw_price(p, line, product, theme::text()),
            State::Busy(text, _) => {
                p.label(line, &text, theme::CAPTION, theme::accent(), Align::Left);
            }
            State::Installed => {
                p.label(line, "Installed", theme::CAPTION, theme::muted(), Align::Left);
            }
            State::Old => {
                p.label(line, "Update", theme::CAPTION_STRONG, theme::accent(), Align::Left);
            }
        }
    }

    /// Says why there is nothing, if so.
    fn draw_problem(&self, p: &mut P<'_>, area: Rect, query: &Query) -> bool {
        let shelves = self.shelves.borrow();
        let Some(shelf) = shelves.get(query).filter(|shelf| shelf.products.is_empty()) else {
            return false;
        };
        if let Some(error) = &shelf.error {
            empty(p, area, '\u{E783}', "The Microsoft Store does not answer", error);
            let (x, y) = area.center();
            let button = rect(x - 60.0, y + 66.0, 120.0, 34.0);
            p.button(button, 10.0, Id::Act("again"));
            p.label(button, "Try again", theme::CAPTION_STRONG, theme::text(), Align::Center);
            return true;
        }
        if shelf.ended {
            empty(p, area, '\u{E721}', "Nothing found", "Try something else.");
            return true;
        }
        false
    }

    fn browse(&self, games: bool) -> Query {
        let of = usize::from(games);
        let listing = LISTINGS[of].get(self.listing[of].get()).map_or("top-free", |one| one.1);
        Query::Browse {
            games,
            listing,
            sale: self.sale[of].get(),
            game_pass: games && self.game_pass.get(),
            category: self.category.borrow()[of].clone(),
        }
    }

    fn draw_browse(&self, p: &mut P<'_>, area: Rect, games: bool, state: &dyn Fn(&str) -> State) {
        let of = usize::from(games);
        if self.asked.borrow_mut().insert(format!("categories {games}")) {
            self.ask(Job::Categories(games));
        }
        let names: Vec<&str> = LISTINGS[of].iter().map(|(name, _)| *name).collect();
        let width = (names.len() as f32 * 104.0).min(area.w - 14.0);
        tabs(p, rect(area.x, area.y, width, 36.0), &names, self.listing[of].get(), "listing");

        let mut x = area.x;
        let y = area.y + 42.0;
        let mut chip = |p: &mut P<'_>, text: &str, glyph: Option<char>, on: bool, id: Id| {
            let extra = if glyph.is_some() { 46.0 } else { 28.0 };
            let place = rect(x, y, p.text_width(text, theme::CAPTION_STRONG) + extra, 32.0);
            x += place.w + 8.0;
            p.button(place, 10.0, id);
            let color = if on { theme::accent() } else { theme::text() };
            if on {
                p.stroke(place, 10.0, theme::accent());
            }
            p.label(place.skip_left(14.0), text, theme::CAPTION_STRONG, color, Align::Left);
            if let Some(glyph) = glyph {
                let sign = rect(place.right() - 28.0, place.y, 16.0, place.h);
                p.glyph(sign, glyph, 9.0, color);
            }
        };
        let category = self.category.borrow()[of].clone();
        let text = if category.is_empty() { "All categories" } else { &category };
        chip(p, text, Some('\u{E70D}'), !category.is_empty(), Id::Act("category"));
        chip(p, "On sale", None, self.sale[of].get(), Id::Act("sale"));
        if games {
            chip(p, "Game Pass", None, self.game_pass.get(), Id::Act("pass"));
        }
        let list = rect(area.x, area.y + 84.0, area.w, area.h - 84.0);
        self.draw_grid(p, list, &self.browse(games), state);
    }

    fn draw_grid(&self, p: &mut P<'_>, area: Rect, query: &Query, state: &dyn Fn(&str) -> State) {
        self.need(query, false);
        if self.draw_problem(p, area, query) {
            return;
        }
        let tall = matches!(query, Query::Browse { games: true, .. });
        let width = area.w - 14.0;
        let (columns, card, gap) = columns(width);
        let height = card_height(tall, card) + GAP;
        let (count, waiting) = {
            let shelves = self.shelves.borrow();
            shelves.get(query).map_or((0, true), |shelf| (shelf.products.len(), !shelf.ended))
        };
        // While there is more, a row of empty places says so.
        let blank = if count == 0 { columns * 2 } else { (columns - count % columns) % columns };
        let places = count + if waiting { blank.max(1) } else { 0 };
        let content = places.div_ceil(columns) as f32 * height;
        let mut at_end = false;
        self.list.draw(p, area, content, "shop", |p, top| {
            let shelves = self.shelves.borrow();
            let products = shelves.get(query).map_or(&[][..], |shelf| &shelf.products);
            for index in 0..places {
                let (column, row) = (index % columns, index / columns);
                let place = rect(
                    area.x + column as f32 * (card + gap),
                    top + row as f32 * height,
                    card,
                    height - GAP,
                );
                let on_screen = place.bottom() > area.y && place.y < area.bottom();
                let target = products.get(index).map(|product| self.target(&product.id));
                match products.get(index).zip(target) {
                    Some((product, target)) if on_screen => {
                        self.draw_card(p, place, product, tall, target, state);
                    }
                    None if on_screen => draw_blank(p, place, tall),
                    _ => {}
                }
            }
            at_end = top + content < area.bottom() + 1.5 * height;
        });
        if at_end && count > 0 {
            self.need(query, true);
        }
    }

    fn draw_product(&self, p: &mut P<'_>, area: Rect, id: &str, state: &dyn Fn(&str) -> State) {
        let asked = self.details.borrow().contains_key(id);
        if !asked {
            self.details.borrow_mut().insert(id.to_owned(), None);
            self.ask(Job::Details(id.to_owned()));
        }
        let back = Rect { w: 84.0, h: 34.0, ..area };
        p.button(back, 10.0, Id::Act("back"));
        p.glyph(rect(back.x + 12.0, back.y, 14.0, back.h), '\u{E72B}', 12.0, theme::text());
        let words = back.skip_left(32.0);
        p.label(words, "Back", theme::CAPTION_STRONG, theme::text(), Align::Left);

        let area = rect(area.x, area.y + 44.0, area.w, area.h - 44.0);
        let details = self.details.borrow();
        let details = details.get(id).and_then(Option::as_ref);
        let known = self.known.borrow();
        let Some(product) = known.get(id) else {
            let (title, text) = match details {
                Some(Err(error)) => ("The Microsoft Store does not answer", error.as_str()),
                _ => ("Asking the Microsoft Store…", ""),
            };
            return empty(p, area, '\u{E719}', title, text);
        };
        let width = area.w - 14.0;
        let details = details.and_then(|details| details.as_ref().ok());
        let text = details.map_or("", |details| details.description.as_str());
        self.break_lines(p, id, text, width.min(760.0));
        let lines = self.lines.borrow();

        let banner = if product.wide.is_some() { (width * 0.32).clamp(180.0, 320.0) } else { 0.0 };
        let shots = details.map_or(0, |details| details.screenshots.len());
        let shot_row = if shots > 0 { SCREENSHOT.1 + HEAD + 14.0 } else { 0.0 };
        let text_height = if lines.lines.is_empty() {
            0.0
        } else {
            HEAD + lines.lines.len() as f32 * LINE + 14.0
        };
        let similar = Query::Similar(id.to_owned());
        let similar_height = HEAD + card_height(false, CARD) + 14.0;
        let content = banner + 14.0 + 124.0 + shot_row + text_height + similar_height;
        self.product.draw(p, area, content, "shop", |p, top| {
            let mut y = top;
            if let Some(url) = &product.wide {
                // In steps, see `draw_heroes`.
                let place = rect(area.x, y, (width / 40.0).floor() * 40.0, banner);
                if !self.art(p, place, url, 16.0, Fit::Cover) {
                    p.fill(place, 16.0, theme::piece());
                }
                y += banner + 14.0;
            }
            self.draw_head(p, rect(area.x, y, width, 110.0), product, details, state);
            y += 124.0;
            if let Some(details) = details.filter(|_| shots > 0) {
                self.draw_shots(p, rect(area.x, y, width, shot_row - 14.0), details);
                y += shot_row;
            }
            if !lines.lines.is_empty() {
                let head = rect(area.x, y, width, HEAD);
                p.label(head, "Description", theme::SUBTITLE, theme::text(), Align::Left);
                for (index, line) in lines.lines.iter().enumerate() {
                    let place = rect(area.x, y + HEAD + index as f32 * LINE, width, LINE);
                    if !line.is_empty() && place.bottom() > area.y && place.y < area.bottom() {
                        p.label(place, line, theme::BODY, theme::muted(), Align::Left);
                    }
                }
                y += text_height;
            }
            let row = rect(area.x, y, width, similar_height);
            if details.is_some() && row.y < area.bottom() {
                self.need(&similar, false);
            }
            let none = self.shelves.borrow().get(&similar).is_some_and(|shelf| {
                shelf.error.is_some() || (shelf.ended && shelf.products.is_empty())
            });
            if !none {
                self.draw_shelf(p, row, "You may also like", &similar, false, 99, state, area);
            }
        });
    }

    fn draw_head(
        &self,
        p: &mut P<'_>,
        area: Rect,
        product: &Product,
        details: Option<&Details>,
        state: &dyn Fn(&str) -> State,
    ) {
        let logo = rect(area.x, area.y + 4.0, 96.0, 96.0);
        if !self.art(p, logo, &product.logo, 18.0, Fit::Whole) {
            p.fill(logo, 18.0, theme::piece());
        }
        let action = rect(area.right() - 190.0, area.y + 40.0, 190.0, 40.0);
        let words = rect(area.x + 114.0, area.y, action.x - area.x - 128.0, 36.0);
        p.label(words, &product.name, theme::TITLE, theme::text(), Align::Left);
        let line = Rect { h: 22.0, ..words.offset(0.0, 38.0) };
        let mut about = vec![product.publisher.as_str(), product.category.as_str()];
        about.extend(product.game_pass.then_some("Game Pass"));
        about.retain(|text| !text.is_empty());
        p.label(line, &about.join(" · "), theme::BODY, theme::accent(), Align::Left);
        let line = Rect { h: 22.0, ..words.offset(0.0, 64.0) };
        let mut x = line.x;
        if product.ratings > 0 {
            for star in 0..5 {
                let full = product.stars >= star as f32 + 0.75;
                let half = !full && product.stars >= star as f32 + 0.25;
                let place = rect(x, line.y, 16.0, line.h);
                let color = theme::attention();
                let empty = theme::faint().alpha(0.5);
                p.glyph(place, '\u{E735}', 13.0, if full { color } else { empty });
                if half {
                    p.clipped(Rect { w: 8.0, ..place }, |p| {
                        p.glyph(place, '\u{E735}', 13.0, color)
                    });
                }
                x += 18.0;
            }
            x += 6.0;
        }
        let mut about = Vec::new();
        if product.ratings > 0 {
            about.push(format!("{:.1} ({} ratings)", product.stars, short(product.ratings)));
        }
        about.extend(details.map(|d| d.age.clone()).filter(|age| !age.is_empty()));
        let place = rect(x, line.y, (words.right() - x).max(0.0), line.h);
        p.label(place, &about.join(" · "), theme::CAPTION, theme::muted(), Align::Left);

        let price = rect(action.x, area.y + 8.0, action.w, 24.0);
        let (text, name) = match state(&product.id) {
            State::Busy(text, share) => {
                p.fill(action, 12.0, theme::piece());
                let share = p.spring("get", share.unwrap_or(0.04), Feel::SMOOTH).clamp(0.0, 1.0);
                p.clipped(Rect { w: action.w * share, ..action }, |p| {
                    p.fill(action, 12.0, theme::accent().alpha(0.55));
                });
                p.label(action, &text, theme::STRONG, theme::text(), Align::Center);
                return;
            }
            State::Installed => ("Remove".to_owned(), "remove"),
            State::Old => ("Update".to_owned(), "update"),
            State::New if product.is_free() => ("Get".to_owned(), "get"),
            State::New => (format!("Buy {}", product.price), "buy"),
        };
        if name == "remove" {
            p.label(price, "Installed", theme::BODY, theme::muted(), Align::Center);
            p.button(action, 12.0, Id::Act(name));
            p.label(action, &text, theme::STRONG, theme::text(), Align::Center);
            return;
        }
        // In the middle above the button.
        let width = price_width(p, product);
        draw_price(p, price.middle(width.min(price.w), 24.0), product, theme::text());
        let touch = p.zone(action, Id::Act(name));
        let light = p.spring("buy", f32::from(touch.hovered), Feel::SNAPPY).clamp(0.0, 1.0);
        let color = theme::accent().lighten(0.14 * light);
        p.shade(action, 12.0, color.lighten(0.1), color.darken(0.08));
        p.label(action, &text, theme::STRONG, theme::on_accent(), Align::Center);
    }

    fn draw_shots(&self, p: &mut P<'_>, area: Rect, details: &Details) {
        let (w, h) = SCREENSHOT;
        let shown = ((area.w + GAP) / (w + GAP)).floor().max(1.0) as usize;
        let last = details.screenshots.len().saturating_sub(shown);
        self.shot.set(self.shot.get().min(last));
        let shot = self.shot.get();
        let head = Rect { h: HEAD, ..area };
        p.label(head, "Screenshots", theme::SUBTITLE, theme::text(), Align::Left);
        for (index, (glyph, name, active)) in
            [('\u{E76B}', "shot before", shot > 0), ('\u{E76C}', "shot after", shot < last)]
                .into_iter()
                .enumerate()
        {
            let x = head.right() - 68.0 + index as f32 * 36.0;
            let button = rect(x, head.y + 7.0, 32.0, 30.0);
            if active {
                p.button(button, 10.0, Id::Act(name));
            }
            let color = if active { theme::text() } else { theme::disabled() };
            p.glyph(button, glyph, 11.0, color);
        }
        let row = rect(area.x, head.bottom(), area.w, h);
        let slide = p.spring("shots", shot as f32, Feel::SMOOTH) * (w + GAP);
        p.clipped(row, |p| {
            for (index, url) in details.screenshots.iter().enumerate() {
                let place = rect(row.x + index as f32 * (w + GAP) - slide, row.y, w, h);
                if place.right() > row.x && place.x < row.right() {
                    p.fill(place, 12.0, theme::piece());
                    self.art(p, place, url, 12.0, Fit::Cover);
                }
            }
        });
    }

    fn break_lines(&self, p: &P<'_>, id: &str, text: &str, width: f32) {
        let of = (format!("{id} {}", text.len()), width as u32);
        let mut lines = self.lines.borrow_mut();
        if lines.of != of {
            let measure = |word: &str| p.text_width(word, theme::BODY);
            *lines = Lines { of, lines: wrap(text, width, measure) };
        }
    }

    // Input.

    pub fn click(&self, id: Id) -> Option<Wish> {
        let current = || {
            let id = self.open.borrow().last().cloned()?;
            self.known.borrow().get(&id).cloned()
        };
        let of = usize::from(self.page.get() == Page::Games);
        match id {
            Id::Item("product", index) => {
                let id = self.targets.borrow().get(index).cloned()?;
                self.product.to(0.0);
                self.shot.set(0);
                self.open.borrow_mut().push(id);
            }
            Id::Item("all", index) => {
                let query = self.queries.borrow().get(index).cloned()?;
                self.see_all(&query);
            }
            Id::Item(name @ ("before" | "after"), index) => {
                let query = self.queries.borrow().get(index).cloned()?;
                let mut steps = self.steps.borrow_mut();
                let step = steps.entry(query).or_default();
                *step = if name == "after" { *step + 1 } else { step.saturating_sub(1) };
            }
            Id::Item("listing", index) => {
                self.listing[of].set(index);
                self.list.to(0.0);
            }
            Id::Item("deals", index) => {
                self.deals.set(index);
                self.list.to(0.0);
            }
            Id::Act("sale") => {
                self.sale[of].set(!self.sale[of].get());
                self.list.to(0.0);
            }
            Id::Act("pass") => {
                self.game_pass.set(!self.game_pass.get());
                self.list.to(0.0);
            }
            Id::Act("category") => self.choose_category(of),
            Id::Act("again") => self.forget(),
            Id::Act("back") => _ = self.back(),
            Id::Act("shot before") => self.shot.set(self.shot.get().saturating_sub(1)),
            Id::Act("shot after") => self.shot.set(self.shot.get() + 1),
            Id::Act("get") => return current().map(|product| Wish::Install(product.id)),
            Id::Act("update") => return current().map(|product| Wish::Update(product.id)),
            Id::Act("remove") => return current().map(|product| Wish::Remove(product.id)),
            Id::Act("buy") => return current().map(|product| Wish::Buy(product.id)),
            _ => {}
        }
        None
    }

    /// Opens the page that has all of what a row shows.
    fn see_all(&self, query: &Query) {
        let Query::Browse { games, listing, sale, game_pass, .. } = query else { return };
        if *sale {
            self.deals.set(usize::from(!games));
            return self.show(Page::Deals);
        }
        let of = usize::from(*games);
        let index = LISTINGS[of].iter().position(|(_, name)| name == listing);
        self.listing[of].set(index.unwrap_or(0));
        self.category.borrow_mut()[of].clear();
        self.sale[of].set(false);
        self.game_pass.set(*game_pass);
        self.show(if *games { Page::Games } else { Page::Apps });
    }

    fn choose_category(&self, of: usize) {
        let names = self.categories.borrow()[of].clone();
        let chosen = self.category.borrow()[of].clone();
        let mut items = vec![Item::new(1, "All categories").checked(chosen.is_empty())];
        items.extend(
            names
                .iter()
                .zip(2..)
                .map(|(name, id)| Item::new(id, name.clone()).checked(*name == chosen)),
        );
        // Handles messages while it is open, so nothing may be borrowed.
        let Some(id) = menu::show(items, cursor(), false) else { return };
        let name = (id as usize).checked_sub(2).and_then(|index| names.get(index));
        self.category.borrow_mut()[of] = name.cloned().unwrap_or_default();
        self.list.to(0.0);
    }

    /// Products for a test, as if the Store had answered.
    #[cfg(test)]
    pub fn fill(&self, query: Query, products: Vec<Product>) {
        for product in &products {
            self.known.borrow_mut().insert(product.id.clone(), product.clone());
        }
        let shelf = Shelf { products, page: 1, ended: true, ..Shelf::default() };
        self.shelves.borrow_mut().insert(query, shelf);
    }

    #[cfg(test)]
    pub fn open(&self, details: Details) {
        let id = details.product.id.clone();
        self.known.borrow_mut().insert(id.clone(), details.product.clone());
        self.details.borrow_mut().insert(id.clone(), Some(Ok(details)));
        self.open.borrow_mut().push(id);
    }
}

const LINE: f32 = 21.0;

/// Does one thing on a thread. `false` when nobody listens any more.
fn answer(job: Job, send: &dyn Fn(Answer) -> bool) -> bool {
    match job {
        Job::List(query, page) => {
            let found = catalog::fetch(&query, page).map_err(|error| format!("{error:#}"));
            if let Err(error) = &found {
                tracing::warn!(?query, page, error, "no list from the Microsoft Store");
            }
            // The list first, then what takes longer.
            let more = found.as_ref().ok().cloned();
            if !send(Answer::List(query, page, found)) {
                return false;
            }
            let Some(mut more) = more else { return true };
            match catalog::complete(&mut more) {
                Ok(()) => send(Answer::More(more)),
                Err(error) => {
                    tracing::warn!("no more about these products: {error:#}");
                    true
                }
            }
        }
        Job::Details(id) => {
            let details = catalog::details(&id).map_err(|error| format!("{error:#}"));
            send(Answer::Details(id, Box::new(details)))
        }
        Job::Categories(games) => {
            send(Answer::Categories(games, catalog::categories(games).unwrap_or_default()))
        }
        Job::Logo(name) => {
            let url = catalog::logo_of(&name);
            send(Answer::Logo(name, url))
        }
    }
}

/// How many cards are beside each other, how wide they are, and the space between them.
fn columns(width: f32) -> (usize, f32, f32) {
    let count = ((width + GAP) / (CARD + GAP)).floor().max(1.0);
    // In steps, so that a window that changes its size does not need new pictures each time.
    let card = ((width - (count - 1.0) * GAP) / count / 8.0).floor() * 8.0;
    let card = card.clamp(CARD, 2.0 * CARD);
    let gap = if count > 1.0 { (width - count * card) / (count - 1.0) } else { 0.0 };
    (count as usize, card, gap)
}

fn card_height(tall: bool, card: f32) -> f32 {
    WORDS + if tall { ((card - 10.0) * 1.5).round() + 10.0 } else { 118.0 }
}

/// Where a card will be.
fn draw_blank(p: &mut P<'_>, area: Rect, tall: bool) {
    p.fill(area, 14.0, theme::piece().alpha(0.35));
    let top = Rect { h: card_height(tall, area.w) - WORDS, ..area }.inset(5.0, 5.0);
    p.fill(top, 10.0, theme::piece().alpha(0.6));
}

fn badge(product: &Product) -> Option<String> {
    (product.before.is_some() && product.discount > 0).then(|| format!("-{}%", product.discount))
}

fn price_width(p: &P<'_>, product: &Product) -> f32 {
    let mut width = p.text_width(&product.price, theme::CAPTION_STRONG) + 2.0;
    if let Some(text) = badge(product) {
        width += p.text_width(&text, theme::SMALL) + 18.0;
    }
    if let Some(before) = &product.before {
        width += p.text_width(before, theme::SMALL) + 6.0;
    }
    width
}

/// The discount, the price before, and the price.
fn draw_price(p: &mut P<'_>, area: Rect, product: &Product, color: Color) {
    let mut x = area.x;
    if let Some(text) = badge(product) {
        let width = p.text_width(&text, theme::SMALL) + 12.0;
        let place = rect(x, area.y, width, area.h).middle(width, 18.0);
        p.fill(place, 6.0, theme::accent());
        p.label(place, &text, theme::SMALL, theme::on_accent(), Align::Center);
        x += width + 6.0;
    }
    if let Some(before) = &product.before {
        let width = p.text_width(before, theme::SMALL);
        let pale = color.alpha(0.62);
        let place = rect(x, area.y, width + 2.0, area.h);
        p.label(place, before, theme::SMALL, pale, Align::Left);
        p.fill(rect(x, area.center().1 - 0.5, width, 1.2), 0.0, pale);
        x += width + 6.0;
    }
    let place = rect(x, area.y, (area.right() - x).max(0.0), area.h);
    p.label(place, &product.price, theme::CAPTION_STRONG, color, Align::Left);
}

/// `63K`, `1.2M`.
fn short(number: u64) -> String {
    let value = number as f64;
    match number {
        0..1000 => number.to_string(),
        1000..10_000 => format!("{:.1}K", value / 1e3),
        10_000..1_000_000 => format!("{:.0}K", value / 1e3),
        _ => format!("{:.1}M", value / 1e6),
    }
}

/// Breaks text between words. Empty lines stay, but only one at a time.
fn wrap(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let space = measure("a a") - measure("aa");
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            if lines.last().is_some_and(|line| !line.is_empty()) {
                lines.push(String::new());
            }
            continue;
        }
        let (mut line, mut used) = (String::new(), 0.0);
        for word in paragraph.split_whitespace() {
            let length = measure(word);
            if !line.is_empty() && used + space + length > width {
                lines.push(std::mem::take(&mut line));
                used = 0.0;
            }
            if !line.is_empty() {
                line.push(' ');
                used += space;
            }
            line.push_str(word);
            used += length;
        }
        lines.push(line);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_broken_into_lines() {
        let lines = wrap("one two three\n\n\n four\n", 7.0, |text| text.chars().count() as f32);
        assert_eq!(lines, ["one two", "three", "", "four"]);
        assert_eq!(wrap("much-too-long a", 5.0, |text| text.len() as f32), ["much-too-long", "a"]);
        assert!(wrap(" \n", 5.0, |_| 1.0).is_empty());
        assert_eq!(
            [short(999), short(1500), short(63154), short(2_340_000)],
            ["999", "1.5K", "63K", "2.3M"]
        );
    }

    #[test]
    fn cards_fill_the_width() {
        for width in [100.0f32, 300.0, 736.0, 886.0, 2400.0] {
            let (count, card, gap) = columns(width);
            let all = count as f32 * (card + gap) - gap;
            assert!(count == 1 || (all - width).abs() < 0.1, "{width}: {count} {card} {gap}");
            assert!(count == 1 || (GAP..GAP + 17.0).contains(&gap), "{width}: {gap}");
        }
    }

    #[test]
    fn clicks() {
        let shop = Shop::new();
        let game = Product { id: "9A".into(), name: "A".into(), amount: 5.0, ..Product::default() };
        shop.fill(Query::sale(true), vec![game]);
        shop.queries.replace(vec![Query::sale(true), Query::list(true, "top-paid")]);
        shop.targets.replace(vec!["9A".into()]);
        assert_eq!(shop.click(Id::Item("product", 7)), None);
        assert!(!shop.is_product_open());
        assert_eq!(shop.click(Id::Item("product", 0)), None);
        assert_eq!(shop.click(Id::Act("buy")), Some(Wish::Buy("9A".into())));
        assert!(shop.back() && !shop.back());
        shop.click(Id::Item("all", 1));
        assert_eq!((shop.page.get(), shop.listing[1].get()), (Page::Games, 1));
        shop.click(Id::Item("all", 0));
        assert_eq!((shop.page.get(), shop.deals.get()), (Page::Deals, 0));
    }

    #[test]
    fn work_waits_for_threads() {
        let queue = Queue::new();
        let other = Arc::clone(&queue);
        let thread = std::thread::spawn(move || (other.next(true), other.next(true)));
        queue.add(1);
        queue.add(2);
        let (first, second) = thread.join().unwrap();
        assert_eq!(first + second, 3);
    }
}
