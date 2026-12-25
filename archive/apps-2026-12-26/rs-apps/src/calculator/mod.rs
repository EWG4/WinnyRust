//! Sums, functions, whole numbers in every base, curves, units and dates.

mod engine;
mod units;

use std::cell::{Cell, RefCell};

use rs_ui::{
    clipboard,
    field::{Field, Reaction, ctrl_down, key_down},
    geometry::{Color, Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    motion::Feel,
    painter::Align,
    text::Type,
    theme,
    view::{Button, Input},
};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_BACK, VK_C, VK_DELETE, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB, VK_V,
};

use self::{
    engine::{
        Angle, Problem,
        bits::{self, Operator},
        evaluate, every, grouped, show,
    },
    units::{CURRENCY, KINDS, convert},
};
use crate::{
    app::{self, App, Id, Mailbox, P, Scroll, Ui, button, main_button, side_row, tabs},
    dates::{self, Date},
    http,
    json::Json,
};

const MODES: [(&str, char); 6] = [
    ("Standard", '\u{E8EF}'),
    ("Scientific", '\u{E94A}'),
    ("Programmer", '\u{E943}'),
    ("Graph", '\u{E9D2}'),
    ("Convert", '\u{E8AB}'),
    ("Date", '\u{E787}'),
];
const STANDARD: usize = 0;
const SCIENTIFIC: usize = 1;
const PROGRAMMER: usize = 2;
const GRAPH: usize = 3;
const CONVERT: usize = 4;
const DATE: usize = 5;

const CURVES: [u32; 4] = [0x4cc2ff, 0xff7a90, 0x7be08a, 0xffc857];

const KEYS: [&str; 24] = [
    "%", "CE", "C", "⌫", "1/x", "x²", "√", "÷", "7", "8", "9", "×", "4", "5", "6", "−", "1", "2",
    "3", "+", "±", "0", ".", "=",
];
const FUNCTIONS: [&str; 24] = [
    "2nd", "(", ")", "mod", "sin", "cos", "tan", "π", "ln", "log", "e", "n!", "xʸ", "x³", "∛",
    "|x|", "10ˣ", "eˣ", "sinh", "cosh", "EE", "tanh", "Ans", "floor",
];
const SECOND: [(&str, &str); 6] = [
    ("sin", "asin"),
    ("cos", "acos"),
    ("tan", "atan"),
    ("sinh", "asinh"),
    ("cosh", "acosh"),
    ("tanh", "atanh"),
];
const PROGRAM_KEYS: [&str; 40] = [
    "AND", "OR", "XOR", "NOT", "C", "NAND", "NOR", "<<", ">>", "⌫", "A", "RoL", "RoR", "mod", "÷",
    "B", "7", "8", "9", "×", "C ", "4", "5", "6", "−", "D", "1", "2", "3", "+", "E", "±", "0", "",
    "=", "F", "", "", "", "",
];
const BASES: [(&str, u32); 4] = [("HEX", 16), ("DEC", 10), ("OCT", 8), ("BIN", 2)];
const WIDTHS: [(&str, u32); 4] = [("64 bit", 64), ("32 bit", 32), ("16 bit", 16), ("8 bit", 8)];

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    mode: usize,
    memory: Option<f64>,
    history: Vec<(String, String)>,
    kind: usize,
    currencies: (String, String),
    curves: Vec<String>,
}

#[derive(Default)]
struct Program {
    text: String,
    base: usize,
    width: usize,
    before: Option<(i64, Operator, &'static str)>,
    /// The next digit starts a new number.
    fresh: bool,
    failed: bool,
}

impl Program {
    fn base(&self) -> u32 {
        BASES[self.base].1
    }

    fn width(&self) -> u32 {
        WIDTHS[self.width].1
    }

    fn value(&self) -> i64 {
        bits::parse(&self.text, self.base(), self.width()).unwrap_or(0)
    }

    fn set(&mut self, value: i64) {
        self.text = bits::show(bits::fit(value, self.width()), self.base(), self.width());
        self.fresh = true;
    }

    fn finish(&mut self) {
        if let Some((left, operator, _)) = self.before.take() {
            match bits::apply(operator, left, self.value(), self.width()) {
                Some(value) => self.set(value),
                None => {
                    self.failed = true;
                    self.text.clear();
                }
            }
        }
        self.fresh = true;
    }

    fn press(&mut self, key: &str) {
        self.failed = false;
        let operator = match key {
            "AND" => Some(Operator::And),
            "OR" => Some(Operator::Or),
            "XOR" => Some(Operator::Xor),
            "NAND" => Some(Operator::Nand),
            "NOR" => Some(Operator::Nor),
            "<<" => Some(Operator::Left),
            ">>" => Some(Operator::Right),
            "RoL" => Some(Operator::RotateLeft),
            "RoR" => Some(Operator::RotateRight),
            "mod" => Some(Operator::Modulo),
            "÷" => Some(Operator::Divide),
            "×" => Some(Operator::Multiply),
            "−" => Some(Operator::Subtract),
            "+" => Some(Operator::Add),
            _ => None,
        };
        if let Some(operator) = operator {
            if self.before.is_none() || !self.fresh {
                self.finish();
            }
            if !self.failed {
                let sign = PROGRAM_KEYS.into_iter().find(|known| *known == key).unwrap_or("");
                self.before = Some((self.value(), operator, sign));
            }
            return;
        }
        match key {
            "C" => (self.text, self.before) = (String::new(), None),
            "⌫" => _ = self.text.pop(),
            "=" => self.finish(),
            "NOT" => self.set(!self.value()),
            "±" => self.set(self.value().wrapping_neg()),
            digit => {
                let digit = digit.trim();
                let known = digit.chars().next().and_then(|c| c.to_digit(self.base()));
                if known.is_none() {
                    return;
                }
                if std::mem::take(&mut self.fresh) || self.text == "0" {
                    self.text.clear();
                }
                let longer = format!("{}{digit}", self.text);
                if bits::parse(&longer, self.base(), self.width()).is_some() {
                    self.text = longer;
                }
            }
        }
    }
}

enum News {
    /// What one dollar is worth.
    Rates(Vec<(String, f64)>),
    Failed,
}

#[derive(Clone, PartialEq)]
enum Rates {
    Unknown,
    Asked,
    Known(Vec<(String, f64)>),
    Failed,
}

pub struct Calculator {
    mode: Cell<usize>,
    text: RefCell<String>,
    /// What stood there when `=` was pressed.
    done: RefCell<Option<String>>,
    problem: Cell<Option<Problem>>,
    answer: Cell<f64>,
    angle: Cell<Angle>,
    second: Cell<bool>,
    memory: Cell<Option<f64>>,
    history: RefCell<Vec<(String, String)>>,
    past: Scroll,
    program: RefCell<Program>,
    curves: [Field; 4],
    /// The field with the caret.
    curve: Cell<usize>,
    /// The middle, and how many units a point is wide.
    view: Cell<(f64, f64, f64)>,
    grip: Cell<Option<(f32, f32)>>,
    plot: Cell<Rect>,
    kind: Cell<usize>,
    units: Cell<(usize, usize)>,
    currencies: RefCell<(String, String)>,
    amount: Field,
    rates: RefCell<Rates>,
    mail: Mailbox<News>,
    dates: Cell<(Date, Date)>,
    adding: Cell<bool>,
    /// Years, months, days.
    span: Cell<(i64, i64, i64)>,
}

impl Calculator {
    pub fn new() -> Self {
        let saved: Saved = app::load("calculator");
        let curves: [Field; 4] = Default::default();
        for (field, text) in curves.iter().zip(&saved.curves) {
            field.set(text);
        }
        let amount = Field::default();
        amount.set("1");
        let today = dates::now().0;
        let currencies = if saved.currencies.0.is_empty() {
            ("USD".to_owned(), "IQD".to_owned())
        } else {
            saved.currencies
        };
        Self {
            mode: Cell::new(saved.mode.min(DATE)),
            text: RefCell::default(),
            done: RefCell::default(),
            problem: Cell::default(),
            answer: Cell::default(),
            angle: Cell::default(),
            second: Cell::default(),
            memory: Cell::new(saved.memory),
            history: RefCell::new(saved.history),
            past: Scroll::default(),
            program: RefCell::new(Program { base: 1, ..Default::default() }),
            curves,
            curve: Cell::default(),
            view: Cell::new((0.0, 0.0, 1.0 / 40.0)),
            grip: Cell::default(),
            plot: Cell::default(),
            kind: Cell::new(saved.kind.min(KINDS.len() - 1)),
            units: Cell::new((0, 1)),
            currencies: RefCell::new(currencies),
            amount,
            rates: RefCell::new(Rates::Unknown),
            mail: Mailbox::default(),
            dates: Cell::new((today, Date(today.0 + 30))),
            adding: Cell::default(),
            span: Cell::new((0, 1, 0)),
        }
    }

    fn save(&self) {
        app::save(
            "calculator",
            &Saved {
                mode: self.mode.get(),
                memory: self.memory.get(),
                history: self.history.borrow().clone(),
                kind: self.kind.get(),
                currencies: self.currencies.borrow().clone(),
                curves: self.curves.iter().map(Field::text).collect(),
            },
        );
    }

    fn value(&self) -> f64 {
        let text = self.text.borrow();
        if text.is_empty() {
            return self.answer.get();
        }
        evaluate(&text, self.angle.get(), 0.0).unwrap_or(0.0)
    }

    fn add(&self, piece: &str) {
        let operator = piece.starts_with([' ', '%', '!', '²', '³', '^', '⁻']);
        if self.done.take().is_some() {
            // After a result, an operator goes on with it and a digit starts anew.
            if operator && self.problem.get().is_none() {
                self.text.replace(show(self.answer.get()));
            } else {
                self.text.borrow_mut().clear();
            }
        }
        self.problem.set(None);
        let mut text = self.text.borrow_mut();
        if text.is_empty() && operator {
            text.push('0');
        }
        if piece.starts_with(' ') && text.ends_with(' ') {
            // Another operator takes the place of the last one.
            let end = text.trim_end().trim_end_matches(['+', '−', '×', '÷', 'm', 'o', 'd']);
            let end = end.trim_end().len();
            text.truncate(end);
        }
        if piece == "." {
            let last = text.rsplit(|c: char| !c.is_ascii_digit() && c != '.').next();
            if last.is_some_and(|number| number.contains('.')) {
                return;
            }
        }
        if text.len() < 400 {
            text.push_str(piece);
        }
    }

    fn equals(&self) {
        let text = self.text.borrow().trim_end().to_owned();
        if text.is_empty() || self.done.borrow().is_some() {
            return;
        }
        match evaluate(&text, self.angle.get(), 0.0) {
            Ok(value) => {
                self.answer.set(value);
                let mut history = self.history.borrow_mut();
                history.insert(0, (text.clone(), show(value)));
                history.truncate(100);
                self.past.to(0.0);
            }
            Err(problem) => self.problem.set(Some(problem)),
        }
        self.done.replace(Some(text));
    }

    /// Puts something around the last number, or around everything.
    fn wrap(&self, before: &str, after: &str) {
        if self.done.take().is_some() {
            self.text.replace(show(self.answer.get()));
        }
        self.problem.set(None);
        let mut text = self.text.borrow_mut();
        let start = if text.ends_with(')') {
            let mut depth = 0;
            text.char_indices()
                .rev()
                .find(|(_, c)| {
                    depth += i32::from(*c == ')') - i32::from(*c == '(');
                    depth == 0
                })
                .map_or(0, |(at, _)| at)
        } else {
            let part = |c: char| !(c.is_ascii_digit() || matches!(c, '.' | 'π' | 'e'));
            text.rfind(part)
                .map_or(0, |at| at + text[at..].chars().next().map_or(1, char::len_utf8))
        };
        if start == text.len() {
            text.push_str(before);
            return;
        }
        let value = text.split_off(start);
        let value = value.strip_prefix('(').and_then(|v| v.strip_suffix(')')).unwrap_or(&value);
        text.push_str(&format!("{before}{value}{after}"));
    }

    fn press(&self, key: &str) {
        match key {
            "C" => {
                self.text.borrow_mut().clear();
                self.done.take();
                self.problem.set(None);
                self.answer.set(0.0);
            }
            "CE" => {
                if self.done.take().is_some() {
                    self.text.borrow_mut().clear();
                }
                self.problem.set(None);
                let mut text = self.text.borrow_mut();
                let end = text.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.').len();
                text.truncate(end);
            }
            "⌫" => {
                if let Some(text) = self.done.take() {
                    self.text.replace(text);
                }
                self.problem.set(None);
                let mut text = self.text.borrow_mut();
                if text.ends_with(' ') {
                    let end = text.trim_end().rfind(' ').unwrap_or(0);
                    text.truncate(end);
                } else if text.ends_with('(') {
                    let name = text[..text.len() - 1]
                        .trim_end_matches(|c: char| c.is_ascii_lowercase())
                        .len();
                    text.truncate(name);
                } else {
                    text.pop();
                }
            }
            "=" => self.equals(),
            "+" | "−" | "×" | "÷" | "mod" => {
                // A minus at the beginning belongs to the number.
                if key == "−"
                    && (self.text.borrow().is_empty() || self.text.borrow().ends_with('('))
                {
                    self.add("−");
                } else {
                    self.add(&format!(" {key} "));
                }
            }
            "1/x" => self.wrap("(1 ÷ ", ")"),
            "x²" => self.add("²"),
            "x³" => self.add("³"),
            "xʸ" => self.add("^"),
            "√" => self.wrap("√(", ")"),
            "∛" => self.wrap("∛(", ")"),
            "|x|" => self.wrap("abs(", ")"),
            "±" => self.wrap("(−", ")"),
            "n!" => self.add("!"),
            "10ˣ" => self.add("10^"),
            "eˣ" => self.add("e^"),
            "EE" => self.add("e+"),
            "2nd" => self.second.set(!self.second.get()),
            "Ans" => self.add(&format!("({})", show(self.answer.get()).replace('-', "−"))),
            name if FUNCTIONS.contains(&name) && name.len() > 2 || matches!(name, "ln") => {
                let other = SECOND.iter().find(|(plain, _)| *plain == name);
                let name = other.filter(|_| self.second.get()).map_or(name, |(_, second)| second);
                self.add(&format!("{name}("));
            }
            digit => self.add(digit),
        }
    }

    fn memory(&self, key: &str) {
        let value = self.value();
        let known = self.memory.get().unwrap_or(0.0);
        self.memory.set(match key {
            "MC" => None,
            "M+" => Some(known + value),
            "M−" => Some(known - value),
            "MS" => Some(value),
            _ => {
                if let Some(value) = self.memory.get() {
                    self.add(&show(value).replace('-', "−"));
                }
                self.memory.get()
            }
        });
    }

    /// The line with the result, and the smaller one above it.
    fn lines(&self) -> (String, String) {
        let text = self.text.borrow();
        if let Some(done) = &*self.done.borrow() {
            let result = match self.problem.get() {
                Some(problem) => problem.text().to_owned(),
                None => grouped(&show(self.answer.get())),
            };
            return (format!("{done} ="), result);
        }
        if text.is_empty() {
            return (String::new(), grouped(&show(self.answer.get())));
        }
        // Shows what it comes to as soon as there is something to compute.
        let worth = text.contains(|c: char| !c.is_ascii_digit() && c != '.');
        let ahead = evaluate(&text, self.angle.get(), 0.0).ok().filter(|_| worth);
        (ahead.map(|value| grouped(&show(value))).unwrap_or_default(), text.clone())
    }

    fn draw_sums(&self, p: &mut P<'_>, area: Rect) {
        let scientific = self.mode.get() == SCIENTIFIC;
        let (small, large) = self.lines();
        let above = rect(area.x, area.y, area.w - 6.0, 24.0);
        p.label(above, &small, theme::BODY, theme::muted(), Align::Right);
        let line = rect(area.x, area.y + 24.0, area.w - 6.0, 58.0);
        let mut size = 44.0;
        while size > 18.0 && p.text_width(&large, Type::display(size, 600)) > line.w {
            size -= 3.0;
        }
        // The end is what one is writing.
        let mut shown = large.as_str();
        while p.text_width(shown, Type::display(size, 600)) > line.w {
            let mut chars = shown.chars();
            chars.next();
            shown = chars.as_str();
        }
        p.label(line, shown, Type::display(size, 600), theme::text(), Align::Right);
        let row = rect(area.x, area.y + 90.0, area.w, 30.0);
        let names = ["MC", "MR", "M+", "M−", "MS"];
        let width = row.w / names.len() as f32;
        for (index, name) in names.into_iter().enumerate() {
            let place = rect(row.x + index as f32 * width, row.y, width, row.h).inset(2.0, 1.0);
            let enabled = index > 1 || self.memory.get().is_some();
            if enabled {
                p.button(place, 10.0, Id::Act(name));
            }
            let color = if enabled { theme::text() } else { theme::disabled() };
            p.label(place, name, theme::CAPTION_STRONG, color, Align::Center);
        }
        let top = area.y + 126.0;
        let keys = rect(area.x, top, area.w, area.bottom() - top);
        if scientific {
            let angle = match self.angle.get() {
                Angle::Degrees => "DEG",
                Angle::Radians => "RAD",
                Angle::Gradians => "GRAD",
            };
            button(p, rect(area.x, area.y, 62.0, 26.0), None, angle, Id::Act("angle"));
            let wide = (keys.w * 0.46).floor();
            let left = rect(keys.x, keys.y, wide, keys.h);
            self.draw_keys(p, left, &FUNCTIONS[..], 4, "function");
            self.draw_keys(p, keys.skip_left(wide + 6.0), &KEYS[..], 4, "key");
        } else {
            self.draw_keys(p, keys, &KEYS[..], 4, "key");
        }
    }

    fn draw_keys(
        &self,
        p: &mut P<'_>,
        area: Rect,
        keys: &[&str],
        columns: usize,
        name: &'static str,
    ) {
        let rows = keys.len().div_ceil(columns);
        let (w, h) = (area.w / columns as f32, area.h / rows as f32);
        for (index, key) in keys.iter().enumerate().filter(|(_, key)| !key.is_empty()) {
            let place = rect(
                area.x + (index % columns) as f32 * w,
                area.y + (index / columns) as f32 * h,
                w,
                h,
            )
            .inset(3.0, 3.0);
            let round = 16.0f32.min(place.h / 2.0);
            let id = Id::Item(name, index);
            let mut text = *key;
            if name == "function" && self.second.get() {
                text = SECOND
                    .iter()
                    .find(|(plain, _)| plain == key)
                    .map_or(text, |(_, second)| second);
            }
            if *key == "=" {
                let touch = p.zone(place, id);
                let light = if touch.pressed {
                    0.7
                } else if touch.hovered {
                    1.0
                } else {
                    0.86
                };
                let light = p.spring(("equals", index), light, Feel::SNAPPY);
                p.tinted_glass(place, round, theme::accent().alpha(0.95), light);
                let kind = Type::display(22.0, 600);
                p.label(place, text, kind, theme::on_accent(), Align::Center);
                continue;
            }
            let digit = key.len() == 1 && key.as_bytes()[0].is_ascii_digit() || *key == ".";
            let usable = name != "program" || self.usable(key);
            p.raised(place, round, if digit { 0.62 } else { 0.28 });
            if usable {
                p.button(place, round, id);
            }
            if *key == "2nd" && self.second.get() {
                p.tinted_glass(place, round, theme::accent().alpha(0.5), 1.0);
            }
            let color = if usable { theme::text() } else { theme::disabled() };
            if *key == "⌫" {
                p.glyph(place, '\u{E94F}', 17.0, color);
                continue;
            }
            let size = if text.chars().count() > 2 { 14.0 } else { 19.0 };
            let kind = Type::display(size, if digit { 600 } else { 400 });
            p.label(place, text.trim(), kind, color, Align::Center);
        }
    }

    /// Whether a digit exists in the chosen base.
    fn usable(&self, key: &str) -> bool {
        let program = self.program.borrow();
        let key = if key == "C " {
            "C"
        } else if key == "C" {
            return true;
        } else {
            key
        };
        match key.chars().next().and_then(|c| c.to_digit(16)) {
            Some(digit) if key.len() == 1 => digit < program.base(),
            _ => true,
        }
    }

    fn draw_history(&self, p: &mut P<'_>, area: Rect) {
        p.label(
            rect(area.x, area.y, area.w, 30.0),
            "History",
            theme::STRONG,
            theme::text(),
            Align::Left,
        );
        let history = self.history.borrow();
        if history.is_empty() {
            let line = rect(area.x, area.y + 40.0, area.w, 40.0);
            p.paragraph(line, "Nothing yet", theme::CAPTION, theme::faint(), Align::Left, 2);
            return;
        }
        let clear = rect(area.right() - 30.0, area.y, 30.0, 30.0);
        p.button(clear, 12.0, Id::Act("clear history"));
        p.glyph(clear, '\u{E74D}', 14.0, theme::muted());
        let list = rect(area.x, area.y + 38.0, area.w, area.h - 38.0);
        let row = 56.0;
        self.past.draw(p, list, history.len() as f32 * row, "past", |p, top| {
            for (index, (text, value)) in history.iter().enumerate() {
                let place = rect(list.x, top + index as f32 * row, list.w - 10.0, row - 4.0);
                if place.bottom() < list.y || place.y > list.bottom() {
                    continue;
                }
                p.button(place, 12.0, Id::Item("past", index));
                let line = rect(place.x + 8.0, place.y + 6.0, place.w - 16.0, 18.0);
                p.label(line, text, theme::CAPTION, theme::muted(), Align::Right);
                let line = line.offset(0.0, 19.0);
                p.label(line, &grouped(value), theme::SUBTITLE, theme::text(), Align::Right);
            }
        });
    }

    fn draw_program(&self, p: &mut P<'_>, area: Rect) {
        let program = self.program.borrow();
        let (base, width) = (program.base(), program.width());
        let value = program.value();
        let above = match &program.before {
            Some((left, _, sign)) => format!("{} {sign}", bits::show(*left, base, width)),
            None => String::new(),
        };
        let line = rect(area.x, area.y, area.w - 6.0, 20.0);
        p.label(line, &above, theme::CAPTION, theme::muted(), Align::Right);
        let shown = match (program.failed, program.text.is_empty()) {
            (true, _) => "Cannot divide by zero".to_owned(),
            (_, true) => "0".to_owned(),
            _ => pretty(&program.text, base),
        };
        let mut size = 32.0;
        while size > 13.0 && p.text_width(&shown, Type::display(size, 600)) > area.w - 6.0 {
            size -= 2.0;
        }
        let line = rect(area.x, area.y + 20.0, area.w - 6.0, 42.0);
        p.label(line, &shown, Type::display(size, 600), theme::text(), Align::Right);
        for (index, (name, other)) in BASES.into_iter().enumerate() {
            let row = rect(area.x, area.y + 66.0 + index as f32 * 25.0, area.w, 24.0);
            let chosen = index == program.base;
            let light = p.spring(("base", index), f32::from(chosen), Feel::SMOOTH);
            p.glass(row, 10.0, light * 0.8);
            p.button(row, 10.0, Id::Item("base", index));
            let color = if chosen { theme::accent() } else { theme::muted() };
            p.label(row.skip_left(10.0), name, theme::CAPTION_STRONG, color, Align::Left);
            let text = pretty(&bits::show(value, other, width), other);
            let kind = if p.text_width(&text, theme::CAPTION) > row.w - 66.0 {
                Type::text(9.0, 400)
            } else {
                theme::CAPTION
            };
            p.label(row.skip_left(56.0).skip_right(8.0), &text, kind, theme::text(), Align::Left);
        }
        let row = rect(area.x, area.y + 172.0, area.w, 30.0);
        tabs(p, row, &WIDTHS.map(|(name, _)| name), program.width, "width");
        let keys = rect(area.x, area.y + 208.0, area.w, area.h - 208.0);
        drop(program);
        self.draw_keys(p, keys, &PROGRAM_KEYS[..], 5, "program");
    }

    fn draw_graph(&self, p: &mut P<'_>, area: Rect) {
        for (index, field) in self.curves.iter().enumerate() {
            let (w, h) = (area.w / 2.0, 38.0);
            let place =
                rect(area.x + (index % 2) as f32 * w, area.y + (index / 2) as f32 * h, w, h)
                    .inset(3.0, 3.0);
            let dot = rect(place.x + 4.0, place.center().1 - 5.0, 10.0, 10.0);
            p.fill(dot, 5.0, Color::rgb(CURVES[index]));
            let chosen = self.curve.get() == index;
            let hint = if index == 0 { "sin(x)" } else { "x² ÷ 4" };
            let place = place.skip_left(20.0);
            app::field(p, place, field, hint, chosen, Id::Item("curve", index));
        }
        let plot = rect(area.x + 3.0, area.y + 82.0, area.w - 6.0, area.h - 85.0);
        self.plot.set(plot);
        p.fill(plot, 14.0, Color::rgb(0x0b0d12).alpha(0.75));
        p.zone(plot, Id::Act("plot"));
        let (middle_x, middle_y, unit) = self.view.get();
        let (cx, cy) = plot.center();
        let place = |x: f64, y: f64| {
            (cx + ((x - middle_x) / unit) as f32, cy - ((y - middle_y) / unit) as f32)
        };
        p.clipped(plot, |p| {
            // Lines at 1, 2 or 5 times a power of ten, about 70 points apart.
            let rough = 70.0 * unit;
            let ten = 10f64.powf(rough.log10().floor());
            let step = [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * ten).find(|n| *n >= rough);
            let step = step.unwrap_or(ten);
            let half = (f64::from(plot.w) * unit / 2.0, f64::from(plot.h) * unit / 2.0);
            let range = |middle: f64, half: f64| {
                ((middle - half) / step).ceil() as i64..=((middle + half) / step).floor() as i64
            };
            for n in range(middle_x, half.0) {
                let (x, _) = place(n as f64 * step, 0.0);
                let color = if n == 0 { theme::faint() } else { theme::line() };
                p.line((x, plot.y), (x, plot.bottom()), 1.0, color);
                if n != 0 {
                    let y = place(0.0, 0.0).1.clamp(plot.y, plot.bottom() - 16.0);
                    let text = show(n as f64 * step);
                    let line = rect(x - 30.0, y + 1.0, 60.0, 14.0);
                    p.label(line, &text, theme::SMALL, theme::faint(), Align::Center);
                }
            }
            for n in range(middle_y, half.1) {
                let (_, y) = place(0.0, n as f64 * step);
                let color = if n == 0 { theme::faint() } else { theme::line() };
                p.line((plot.x, y), (plot.right(), y), 1.0, color);
                if n != 0 {
                    let x = place(0.0, 0.0).0.clamp(plot.x + 34.0, plot.right());
                    let line = rect(x - 64.0, y - 7.0, 60.0, 14.0);
                    let text = show(n as f64 * step);
                    p.label(line, &text, theme::SMALL, theme::faint(), Align::Right);
                }
            }
            for (index, field) in self.curves.iter().enumerate() {
                let text = field.text();
                if !text.trim().is_empty() {
                    let color = Color::rgb(CURVES[index]);
                    draw_curve(p, plot, &text, self.view.get(), color);
                }
            }
            self.draw_point(p, plot);
        });
        for (index, glyph) in ['\u{E8A3}', '\u{E71F}', '\u{E80F}'].into_iter().enumerate() {
            let at = rect(plot.right() - 38.0, plot.y + 8.0 + index as f32 * 34.0, 30.0, 30.0);
            button(p, at, Some(glyph), "", Id::Item("zoom", index));
        }
    }

    /// The values of the curves under the pointer.
    fn draw_point(&self, p: &mut P<'_>, plot: Rect) {
        let Some(at) = p.pointer().filter(|at| plot.contains(*at)) else { return };
        let (middle_x, middle_y, unit) = self.view.get();
        let x = middle_x + f64::from(at.0 - plot.center().0) * unit;
        let mut texts = vec![(format!("x = {}", short(x, unit)), theme::text())];
        for (index, field) in self.curves.iter().enumerate() {
            if let Ok(y) = evaluate(&field.text(), Angle::Radians, x) {
                let color = Color::rgb(CURVES[index]);
                texts.push((format!("y = {}", short(y, unit)), color));
                let top = plot.center().1 - ((y - middle_y) / unit) as f32;
                p.fill(rect(at.0 - 4.0, top - 4.0, 8.0, 8.0), 4.0, color);
            }
        }
        p.line((at.0, plot.y), (at.0, plot.bottom()), 1.0, theme::faint().alpha(0.3));
        let card = rect(plot.x + 10.0, plot.y + 10.0, 130.0, 10.0 + texts.len() as f32 * 17.0);
        p.fill(card, 10.0, theme::sheet().alpha(0.85));
        for (index, (text, color)) in texts.iter().enumerate() {
            let line = rect(card.x + 10.0, card.y + 5.0 + index as f32 * 17.0, 112.0, 17.0);
            p.label(line, text, theme::CAPTION, *color, Align::Left);
        }
    }

    fn unit_names(&self) -> Vec<(String, String)> {
        let kind = &KINDS[self.kind.get()];
        if kind.name != CURRENCY {
            return kind
                .units
                .iter()
                .map(|(name, short, _)| ((*name).into(), (*short).into()))
                .collect();
        }
        match &*self.rates.borrow() {
            Rates::Known(rates) => {
                rates.iter().map(|(code, _)| (code.clone(), code.clone())).collect()
            }
            _ => Vec::new(),
        }
    }

    fn converted(&self) -> Option<(f64, f64)> {
        let kind = &KINDS[self.kind.get()];
        let value = evaluate(&self.amount.text(), Angle::Degrees, 0.0).ok()?;
        let (from, to) = self.units.get();
        let result = if kind.name == CURRENCY {
            let rates = self.rates.borrow();
            let Rates::Known(rates) = &*rates else { return None };
            value / rates.get(from)?.1 * rates.get(to)?.1
        } else {
            convert(kind, value, from, to)
        };
        Some((value, result))
    }

    fn draw_convert(&self, p: &mut P<'_>, area: Rect) {
        let kind = &KINDS[self.kind.get()];
        let place = rect(area.x, area.y, area.w.min(230.0), 36.0);
        button(p, place, Some(kind.glyph), kind.name, Id::Act("kind"));
        let names = self.unit_names();
        let (from, to) = self.units.get();
        let result = self.converted();
        for (index, unit) in [from, to].into_iter().enumerate() {
            let card = rect(area.x, area.y + 52.0 + index as f32 * 124.0, area.w, 112.0);
            p.card(card, 18.0);
            let known = names.get(unit);
            let name = known.map_or("…", |unit| unit.0.as_str());
            let chooser = rect(card.x + 12.0, card.y + 12.0, card.w - 24.0, 32.0);
            p.button(chooser, 12.0, Id::Item("unit", index));
            p.label(chooser.skip_left(10.0), name, theme::BODY, theme::text(), Align::Left);
            p.glyph(
                rect(chooser.right() - 28.0, chooser.y, 20.0, 32.0),
                '\u{E70D}',
                10.0,
                theme::muted(),
            );
            let line = rect(card.x + 22.0, card.y + 50.0, card.w - 44.0, 50.0);
            if index == 0 {
                p.zone(line, Id::Act("amount"));
                self.amount.draw(p, line, Type::display(32.0, 600), "0", true);
            } else {
                let text = result.map_or("–".into(), |(_, value)| {
                    let text = if kind.name == CURRENCY {
                        let digits = if value.abs() < 1.0 { 5 } else { 2 };
                        format!("{value:.digits$}")
                    } else {
                        show((value * 1e12).round() / 1e12)
                    };
                    grouped(&text)
                });
                let short = known.map_or("", |unit| unit.1.as_str());
                let kind = Type::display(32.0, 600);
                let used = p.label(line, &text, kind, theme::text(), Align::Left);
                let rest = line.skip_left(used + 10.0).offset(0.0, 5.0);
                p.label(rest, short, theme::SUBTITLE, theme::muted(), Align::Left);
            }
        }
        let swap = rect(area.right() - 56.0, area.y + 152.0, 40.0, 36.0);
        main_button(p, swap, Some('\u{E8CB}'), "", Id::Act("swap"));
        let line = rect(area.x + 4.0, area.y + 306.0, area.w - 8.0, 40.0);
        if kind.name == CURRENCY {
            let text = match &*self.rates.borrow() {
                Rates::Known(_) => "Rates of the day from open.er-api.com",
                Rates::Failed => "No rates. Is there a connection to the internet?",
                _ => "Asking for the rates of the day…",
            };
            p.paragraph(line, text, theme::CAPTION, theme::faint(), Align::Left, 2);
        }
    }

    fn draw_date(&self, p: &mut P<'_>, area: Rect) {
        let adding = self.adding.get();
        let row = rect(area.x, area.y, area.w.min(420.0), 34.0);
        tabs(p, row, &["Between two days", "Add or subtract"], usize::from(adding), "date mode");
        let (from, to) = self.dates.get();
        self.draw_day(p, rect(area.x, area.y + 50.0, area.w, 86.0), "From", from, 0);
        if adding {
            let (years, months, days) = self.span.get();
            for (index, (name, value)) in
                [("Years", years), ("Months", months), ("Days", days)].into_iter().enumerate()
            {
                let w = area.w / 3.0;
                let card = rect(area.x + index as f32 * w, area.y + 148.0, w, 86.0).inset(3.0, 0.0);
                p.card(card, 16.0);
                let line = rect(card.x + 14.0, card.y + 8.0, card.w - 28.0, 20.0);
                p.label(line, name, theme::CAPTION, theme::muted(), Align::Center);
                stepper(
                    p,
                    rect(card.x + 8.0, card.y + 34.0, card.w - 16.0, 40.0),
                    &value.to_string(),
                    index,
                );
            }
            let result = Date(from.plus_months(years * 12 + months).0 + days);
            result_card(p, rect(area.x, area.y + 248.0, area.w, 86.0), &result.long(), "");
        } else {
            self.draw_day(p, rect(area.x, area.y + 148.0, area.w, 86.0), "To", to, 1);
            let (large, small) = difference(from, to);
            result_card(p, rect(area.x, area.y + 248.0, area.w, 86.0), &large, &small);
        }
    }

    fn draw_day(&self, p: &mut P<'_>, card: Rect, title: &str, day: Date, index: usize) {
        p.card(card, 16.0);
        let (year, _, of_month) = day.parts();
        let line = rect(card.x + 14.0, card.y + 8.0, card.w - 28.0, 20.0);
        p.label(line, title, theme::CAPTION, theme::muted(), Align::Left);
        p.label(line, &day.text("dddd"), theme::CAPTION, theme::muted(), Align::Right);
        let parts = [of_month.to_string(), day.text("MMMM"), year.to_string()];
        let w = (card.w - 16.0) / 3.0;
        for (part, text) in parts.iter().enumerate() {
            let place =
                rect(card.x + 8.0 + part as f32 * w, card.y + 34.0, w, 40.0).inset(3.0, 0.0);
            stepper(p, place, text, 10 + index * 10 + part);
        }
    }

    /// The plus and minus of days, months and years.
    fn step(&self, index: usize, by: i64) {
        if index < 3 {
            let (mut years, mut months, mut days) = self.span.get();
            *[&mut years, &mut months, &mut days][index] += by;
            return self.span.set((years, months, days));
        }
        let (mut from, mut to) = self.dates.get();
        let day = if index < 20 { &mut from } else { &mut to };
        *day = match index % 10 {
            0 => Date(day.0 + by),
            1 => day.plus_months(by),
            _ => day.plus_months(by * 12),
        };
        self.dates.set((from, to));
    }

    fn go(&self, ui: Ui, mode: usize) {
        self.mode.set(mode);
        if mode == CONVERT {
            self.choose_kind(ui, self.kind.get());
        }
    }

    fn choose_kind(&self, ui: Ui, kind: usize) {
        self.kind.set(kind);
        self.units.set((0, 1));
        if KINDS[kind].name == CURRENCY {
            self.find_currencies();
            if matches!(*self.rates.borrow(), Rates::Unknown | Rates::Failed) {
                self.rates.replace(Rates::Asked);
                self.mail.work(ui, |post| {
                    post.send(
                        ask_rates()
                            .inspect_err(|error| tracing::warn!("no rates: {error:#}"))
                            .map_or(News::Failed, News::Rates),
                    );
                });
            }
        }
    }

    fn find_currencies(&self) {
        if let Rates::Known(rates) = &*self.rates.borrow() {
            let (from, to) = &*self.currencies.borrow();
            let at = |code: &str| rates.iter().position(|(known, _)| known == code).unwrap_or(0);
            self.units.set((at(from), at(to)));
        }
    }

    fn zoom(&self, factor: f64, at: Option<(f32, f32)>) {
        let (x, y, unit) = self.view.get();
        let new = (unit * factor).clamp(1e-9, 1e9);
        let (cx, cy) = self.plot.get().center();
        // What lies under the pointer stays there.
        let (dx, dy) = at.map_or((0.0, 0.0), |at| (f64::from(at.0 - cx), f64::from(cy - at.1)));
        self.view.set((x + dx * (unit - new), y + dy * (unit - new), new));
    }

    fn click(&self, ui: Ui, id: Id) {
        match id {
            Id::Item("mode", index) => self.go(ui, index),
            Id::Item("key", index) => self.press(KEYS[index]),
            Id::Item("function", index) => self.press(FUNCTIONS[index]),
            Id::Item("program", index) => self.program.borrow_mut().press(PROGRAM_KEYS[index]),
            Id::Item("base", index) => {
                let mut program = self.program.borrow_mut();
                let value = program.value();
                program.base = index;
                program.set(value);
            }
            Id::Item("width", index) => {
                let mut program = self.program.borrow_mut();
                let value = program.value();
                program.width = index;
                program.set(value);
            }
            Id::Item("past", index) => {
                let past = self.history.borrow().get(index).cloned();
                if let Some((text, _)) = past {
                    self.done.take();
                    self.problem.set(None);
                    self.text.replace(text);
                }
            }
            Id::Act("clear history") => self.history.borrow_mut().clear(),
            Id::Act("angle") => self.angle.set(match self.angle.get() {
                Angle::Degrees => Angle::Radians,
                Angle::Radians => Angle::Gradians,
                Angle::Gradians => Angle::Degrees,
            }),
            Id::Act(key @ ("MC" | "MR" | "M+" | "M−" | "MS")) => self.memory(key),
            Id::Item("curve", index) => self.curve.set(index),
            Id::Item("zoom", 0) => self.zoom(0.7, None),
            Id::Item("zoom", 1) => self.zoom(1.0 / 0.7, None),
            Id::Item("zoom", _) => self.view.set((0.0, 0.0, 1.0 / 40.0)),
            Id::Act("kind") => {
                let items = KINDS
                    .iter()
                    .enumerate()
                    .map(|(index, kind)| Item::new(index as u32 + 1, kind.name).glyph(kind.glyph))
                    .collect();
                if let Some(kind) = menu::show(items, cursor(), false) {
                    self.choose_kind(ui, kind as usize - 1);
                }
            }
            Id::Item("unit", index) => {
                let names = self.unit_names();
                let (from, to) = self.units.get();
                let items = names
                    .iter()
                    .enumerate()
                    .map(|(at, (name, _))| {
                        Item::new(at as u32 + 1, name.as_str()).checked(at == [from, to][index])
                    })
                    .collect();
                if let Some(unit) = menu::show(items, cursor(), false) {
                    let unit = unit as usize - 1;
                    self.units.set(if index == 0 { (unit, to) } else { (from, unit) });
                    self.keep_currencies();
                }
            }
            Id::Act("swap") => {
                let (from, to) = self.units.get();
                self.units.set((to, from));
                self.keep_currencies();
            }
            Id::Item("date mode", index) => self.adding.set(index == 1),
            Id::Item("less", index) => self.step(index, -1),
            Id::Item("more", index) => self.step(index, 1),
            _ => {}
        }
    }

    fn keep_currencies(&self) {
        if KINDS[self.kind.get()].name == CURRENCY
            && let Rates::Known(rates) = &*self.rates.borrow()
        {
            let (from, to) = self.units.get();
            let code = |at: usize| rates.get(at).map_or_else(String::new, |rate| rate.0.clone());
            self.currencies.replace((code(from), code(to)));
        }
    }
}

fn pretty(text: &str, base: u32) -> String {
    match base {
        10 => grouped(text),
        8 => every(text, 3, ' '),
        _ => every(text, 4, ' '),
    }
}

/// Only as exact as the picture is.
fn short(value: f64, unit: f64) -> String {
    let digits = (1.0 - unit.log10()).clamp(0.0, 9.0) as usize;
    let text = format!("{value:.digits$}");
    if value.abs() < 1e9 { text } else { show(value) }
}

fn draw_curve(
    p: &mut P<'_>,
    plot: Rect,
    text: &str,
    (mx, my, unit): (f64, f64, f64),
    color: Color,
) {
    let (cx, cy) = plot.center();
    let value = |x: f32| evaluate(text, Angle::Radians, mx + f64::from(x - cx) * unit).ok();
    let top = |y: f64| cy - (((y - my) / unit).clamp(-1e5, 1e5)) as f32;
    let step = 1.5;
    let mut last: Option<(f32, f32)> = None;
    for index in 0..=(plot.w / step) as usize {
        let x = plot.x + index as f32 * step;
        let now = value(x).map(|y| (x, top(y)));
        if let (Some(from), Some(to)) = (last, now) {
            // A jump from one end of the picture to the other is a gap, not a line.
            let jumps = (from.1 - to.1).abs() > plot.h && (from.1 < cy) != (to.1 < cy);
            let seen = from.1.min(to.1) < plot.bottom() && from.1.max(to.1) > plot.y;
            if !jumps && seen {
                let fit = |(x, y): (f32, f32)| (x, y.clamp(plot.y - 40.0, plot.bottom() + 40.0));
                p.line(fit(from), fit(to), 2.2, color);
            }
        }
        last = now;
    }
}

fn stepper(p: &mut P<'_>, area: Rect, text: &str, index: usize) {
    let less = rect(area.x, area.y + 4.0, 32.0, 32.0);
    let more = rect(area.right() - 32.0, area.y + 4.0, 32.0, 32.0);
    button(p, less, Some('\u{E738}'), "", Id::Item("less", index));
    button(p, more, Some('\u{E710}'), "", Id::Item("more", index));
    p.label(area.inset(34.0, 0.0), text, theme::STRONG, theme::text(), Align::Center);
}

fn result_card(p: &mut P<'_>, card: Rect, large: &str, small: &str) {
    p.tinted_glass(card, 16.0, theme::accent().alpha(0.30), 1.0);
    let line = rect(
        card.x + 16.0,
        card.y + if small.is_empty() { 26.0 } else { 14.0 },
        card.w - 32.0,
        34.0,
    );
    p.label(line, large, Type::display(21.0, 600), theme::text(), Align::Left);
    p.label(line.offset(0.0, 32.0), small, theme::CAPTION, theme::muted(), Align::Left);
}

/// `1 year, 2 months, 3 days`, and the number of days.
fn difference(a: Date, b: Date) -> (String, String) {
    let (from, to) = (a.min(b), a.max(b));
    let days = to.0 - from.0;
    let mut months = 0;
    while from.plus_months(months + 1) <= to {
        months += 1;
    }
    let rest = to.0 - from.plus_months(months).0;
    let part = |count: i64, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{count} {many}")),
    };
    let parts: Vec<String> = [
        part(months / 12, "year", "years"),
        part(months % 12, "month", "months"),
        part(rest, "day", "days"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        return ("The same day".into(), String::new());
    }
    (parts.join(", "), format!("{} days", grouped(&days.to_string())))
}

fn ask_rates() -> anyhow::Result<Vec<(String, f64)>> {
    let text = http::text("https://open.er-api.com/v6/latest/USD")?;
    let json = Json::parse(&text).ok_or_else(|| anyhow::anyhow!("not an answer"))?;
    let Json::Object(fields) = json.get("rates") else { anyhow::bail!("no rates in the answer") };
    let mut rates: Vec<(String, f64)> = fields
        .iter()
        .filter_map(|(code, rate)| Some((code.clone(), rate.number()?)))
        .filter(|(_, rate)| *rate > 0.0)
        .collect();
    rates.sort_by(|a, b| a.0.cmp(&b.0));
    anyhow::ensure!(!rates.is_empty(), "no rates in the answer");
    Ok(rates)
}

impl App for Calculator {
    fn size(&self) -> (f32, f32) {
        (760.0, 600.0)
    }

    fn opened(&self, ui: Ui) {
        self.go(ui, self.mode.get());
    }

    fn draw(&self, p: &mut P<'_>, area: Rect) {
        let mode = self.mode.get();
        let area = area.inset(10.0, 10.0);
        let wide = area.w > 520.0;
        let side = if wide { 150.0 } else { 46.0 };
        for (index, (name, glyph)) in MODES.into_iter().enumerate() {
            let row = rect(area.x, area.y + index as f32 * 42.0, side, 38.0);
            let name = if wide { name } else { "" };
            side_row(p, row, glyph, name, index == mode, Id::Item("mode", index));
        }
        let mut page = area.skip_left(side + 12.0);
        if mode <= SCIENTIFIC && page.w > 520.0 + 100.0 * mode as f32 {
            let past = rect(page.right() - 190.0, page.y, 190.0, page.h);
            self.draw_history(p, past);
            page = page.skip_right(204.0);
        }
        let new = p.spring_from(("enter", mode), 0.0, 1.0, Feel::SMOOTH).clamp(0.0, 1.0);
        p.faded(0.2 + 0.8 * new, |p| match mode {
            STANDARD | SCIENTIFIC => self.draw_sums(p, page),
            PROGRAMMER => self.draw_program(p, page),
            GRAPH => self.draw_graph(p, page),
            CONVERT => self.draw_convert(p, page),
            _ => self.draw_date(p, page),
        });
    }

    fn input(&self, ui: Ui, input: Input<Id>) {
        match input {
            Input::Click { id, button: Button::Left, .. } => self.click(ui, id),
            Input::Press { id: Some(Id::Act("plot")), at, .. } => self.grip.set(Some(at)),
            Input::Move { at, held: Some(Id::Act("plot")) } => {
                if let Some(from) = self.grip.replace(Some(at)) {
                    let (x, y, unit) = self.view.get();
                    let (dx, dy) = (f64::from(at.0 - from.0), f64::from(at.1 - from.1));
                    self.view.set((x - dx * unit, y + dy * unit, unit));
                }
            }
            Input::Move { held: Some(Id::Act("past")), at } => self.past.drag(at.1),
            Input::Move { .. } if self.mode.get() == GRAPH => {}
            Input::Wheel { over: Some(Id::Act("plot")), notches, .. } => {
                let at = rs_ui::view::from_screen(ui.hwnd, cursor());
                self.zoom(0.85f64.powf(notches.into()), Some(at));
            }
            Input::Wheel { notches, .. } => self.past.wheel(notches),
            _ => return,
        }
        ui.repaint();
    }

    fn key(&self, _: Ui, key: VIRTUAL_KEY) -> bool {
        let mode = self.mode.get();
        if key == VK_TAB {
            let step = if key_down(VK_SHIFT) { MODES.len() - 1 } else { 1 };
            if mode == GRAPH && !ctrl_down() {
                self.curve.set((self.curve.get() + if step == 1 { 1 } else { 3 }) % 4);
            } else {
                self.mode.set((mode + step) % MODES.len());
            }
            return true;
        }
        match mode {
            GRAPH => return self.curves[self.curve.get()].key(key) != Reaction::Ignored,
            CONVERT => return self.amount.key(key) != Reaction::Ignored,
            DATE => return false,
            _ => {}
        }
        if ctrl_down() && key == VK_C {
            let text = match mode {
                PROGRAMMER => self.program.borrow().text.clone(),
                _ => show(self.value()),
            };
            if let Err(error) = clipboard::set_text(&text) {
                tracing::warn!(%error, "could not copy");
            }
            return true;
        }
        if ctrl_down() && key == VK_V {
            let text = clipboard::text().unwrap_or_default();
            for c in text.trim().chars().take(200) {
                self.character_of(c);
            }
            return true;
        }
        let press = |name: &str| {
            if mode == PROGRAMMER {
                self.program.borrow_mut().press(name);
            } else {
                self.press(name);
            }
        };
        match key {
            VK_ESCAPE => press("C"),
            VK_BACK => press("⌫"),
            VK_DELETE => press(if mode == PROGRAMMER { "C" } else { "CE" }),
            VK_RETURN => press("="),
            _ => return false,
        }
        true
    }

    fn character(&self, _: Ui, unit: u16) -> bool {
        match self.mode.get() {
            GRAPH => self.curves[self.curve.get()].character(unit),
            CONVERT => self.amount.character(unit),
            DATE => false,
            _ => char::from_u32(unit.into()).is_some_and(|c| self.character_of(c)),
        }
    }

    fn news(&self, _: Ui) {
        while let Some(news) = self.mail.take() {
            self.rates.replace(match news {
                News::Rates(rates) => Rates::Known(rates),
                News::Failed => Rates::Failed,
            });
            if KINDS[self.kind.get()].name == CURRENCY {
                self.find_currencies();
            }
        }
    }

    fn closing(&self, ui: Ui) -> bool {
        self.save();
        app::remember_place("calculator", ui);
        true
    }
}

impl Calculator {
    fn character_of(&self, c: char) -> bool {
        // Arabic digits count like the others.
        let c = match c as u32 {
            code @ 0x0660..=0x0669 => char::from(b'0' + (code - 0x0660) as u8),
            _ => c,
        };
        let key = match c {
            '*' | '×' => "×",
            '/' | '÷' => "÷",
            '-' | '−' => "−",
            '+' => "+",
            '=' => "=",
            _ => "",
        };
        if self.mode.get() == PROGRAMMER {
            let upper = c.to_ascii_uppercase().to_string();
            // The digit C is not the key that clears.
            let name = match key {
                "" if upper == "C" => "C ",
                "" => &upper,
                known => known,
            };
            let known = PROGRAM_KEYS.contains(&name) && !name.is_empty();
            if known {
                self.program.borrow_mut().press(name);
            }
            return known;
        }
        match c {
            _ if !key.is_empty() => self.press(key),
            '0'..='9' | '.' => self.press(c.encode_utf8(&mut [0; 4])),
            '%' | '!' | '^' | '(' | ')' | 'π' | 'e' => self.add(c.encode_utf8(&mut [0; 4])),
            '@' => self.press("√"),
            'a'..='z' if self.mode.get() == SCIENTIFIC => self.add(c.encode_utf8(&mut [0; 4])),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(keys: &str) -> (String, String) {
        let calculator = Calculator::new();
        keys.split(' ').for_each(|key| calculator.press(key));
        calculator.lines()
    }

    #[test]
    fn keys_like_on_a_real_one() {
        let second = |keys| typed(keys).1;
        assert_eq!(second("1 2 + 3 ="), "15");
        assert_eq!(second("1 2 + 3 = × 2 ="), "30");
        assert_eq!(second("1 2 + 3 = 4"), "4", "a digit starts anew");
        assert_eq!(second("5 + × 3 ="), "15", "the last operator counts");
        assert_eq!(second("1 . 5 . 5"), "1.55");
        assert_eq!(second("9 √ ="), "3");
        assert_eq!(second("2 + 9 √ ="), "5");
        assert_eq!(second("4 1/x ="), "0.25");
        assert_eq!(second("5 ± + 2 ="), "-3");
        assert_eq!(second("6 ÷ 0 ="), "Cannot divide by zero");
        assert_eq!(second("6 ÷ 0 = 7"), "7");
        assert_eq!(second("1 2 + 3 4 CE"), "12 + ");
        assert_eq!(second("1 2 + ⌫"), "12");
        assert_eq!(second("sin 3 0 ="), "0.5");
        assert_eq!(second("sin ⌫"), "0");
        assert_eq!(second("5 n! ="), "120");
        assert_eq!(second("− 5 + 8 ="), "3");
        assert_eq!(typed("1 + 2").0, "3", "shown before it is asked for");
    }

    #[test]
    fn whole_numbers_with_keys() {
        let mut program = Program { base: 0, ..Default::default() };
        "F F AND 0 F =".split(' ').for_each(|key| program.press(key));
        assert_eq!(program.text, "F");
        program.press("C");
        "1 << 4 + 1 =".split(' ').for_each(|key| program.press(key));
        assert_eq!(program.text, "11");
        program.press("÷");
        program.press("0");
        program.press("=");
        assert!(program.failed);
    }

    #[test]
    fn between_days() {
        let day = |text| Date::parse(text).unwrap();
        let (large, small) = difference(day("2025-01-31"), day("2026-03-02"));
        assert_eq!((large.as_str(), small.as_str()), ("1 year, 1 month, 2 days", "395 days"));
        assert_eq!(difference(day("2026-01-01"), day("2026-01-01")).0, "The same day");
    }

    #[test]
    fn every_page_can_be_drawn() {
        for (mode, (name, _)) in MODES.iter().enumerate() {
            let calculator = Calculator::new();
            calculator.mode.set(mode);
            "1 2 + 3 =".split(' ').for_each(|key| calculator.press(key));
            "1 2 + 3".split(' ').for_each(|key| calculator.program.borrow_mut().press(key));
            calculator.curves[0].set("sin(x)");
            calculator.curves[1].set("x² ÷ 4 - 1");
            calculator.curves[2].set("tan(x)");
            app::picture(calculator, &format!("calculator-{name}"), (760.0, 600.0), 1.0);
        }
    }
}
