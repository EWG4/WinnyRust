//! The performance page: one chart or more for each part of the computer, and what is known
//! about it.

use std::collections::VecDeque;

use rs_ui::{
    clipboard,
    geometry::{Color, Rect, rect},
    menu::{self, Item},
    monitor::cursor,
    motion::{Feel, key as name_key},
    painter::{Align, Painter},
    theme,
};

use super::{Id, TOOLBAR, Tasks, commands::report, letters};
use crate::{
    devices::GpuLoad,
    fields::{bits_text, rate_text, share, size_text, thousands, uptime_text},
    system::{Memory, Totals},
};

/// Measurements in a chart: a minute at the normal speed.
const HISTORY: usize = 61;
/// The height of a device in the list at the left.
pub const CARD: f32 = 84.0;
const LIST: f32 = 250.0;
const FACTS: f32 = 212.0;
const CAPTION: f32 = 24.0;
/// The corners of a chart.
const ROUND: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    Cpu,
    Memory,
    /// The number Windows gives it.
    Disk(u32),
    /// The id of the adapter.
    Network(u64),
    Gpu(u64),
}

impl Device {
    pub fn color(self) -> Color {
        match self {
            Self::Cpu => theme::accent(),
            Self::Memory => Color::rgb(0xb58cff),
            Self::Disk(_) => Color::rgb(0x6ee7a8),
            Self::Network(_) => Color::rgb(0xffb86b),
            Self::Gpu(_) => Color::rgb(0xff7eb6),
        }
    }

    fn glyph(self) -> char {
        match self {
            Self::Cpu => '\u{E950}',
            Self::Memory => '\u{E964}',
            Self::Disk(_) => '\u{EDA2}',
            Self::Network(_) => '\u{E839}',
            Self::Gpu(_) => '\u{E7F4}',
        }
    }
}

/// Everything that is remembered for a chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Series {
    Cpu,
    Kernel,
    Core(usize),
    Memory,
    DiskActive(u32),
    DiskRead(u32),
    DiskWritten(u32),
    Received(u64),
    Sent(u64),
    Gpu(u64),
    /// The card, and the hash of the engine's name.
    Engine(u64, u64),
    Dedicated(u64),
    Shared(u64),
}

fn engine_series(card: u64, name: &str) -> Series {
    Series::Engine(card, name_key(name))
}

/// A line in a chart, or two.
struct Chart<'a> {
    first: Series,
    second: Option<Series>,
    color: Color,
    /// What the upper edge means. `None` follows the highest value.
    top: Option<f32>,
    /// Text for the upper edge.
    unit: &'a dyn Fn(f32) -> String,
    small: bool,
}

/// A name with its value, large at the left or small at the right.
type Fact = (&'static str, String);

/// The top of a chart of bytes: the next round number, so that it does not jump all the time.
fn round_up(value: f32) -> f32 {
    let mut top = 128.0 * 1024.0;
    while top < value {
        top *= 2.0;
    }
    top
}

impl Tasks {
    /// Adds the newest values to all charts, and forgets devices that are gone.
    pub fn remember(&self, totals: &Totals) {
        let memory = &totals.memory;
        let mut values = vec![
            (Series::Cpu, totals.cpu),
            (Series::Kernel, totals.kernel),
            (Series::Memory, share(memory.used(), memory.total)),
        ];
        values.extend(
            totals.cores.iter().enumerate().map(|(index, load)| (Series::Core(index), *load)),
        );
        for disk in &totals.disks {
            values.extend([
                (Series::DiskActive(disk.number), disk.active),
                (Series::DiskRead(disk.number), disk.read as f32),
                (Series::DiskWritten(disk.number), disk.written as f32),
            ]);
        }
        for network in &totals.networks {
            values.extend([
                (Series::Received(network.id), network.received as f32),
                (Series::Sent(network.id), network.sent as f32),
            ]);
        }
        for card in &totals.gpus {
            values.extend([
                (Series::Gpu(card.id), card.busiest().1),
                (Series::Dedicated(card.id), card.dedicated as f32),
                (Series::Shared(card.id), card.shared as f32),
            ]);
            values.extend(
                card.engines.iter().map(|(name, load)| (engine_series(card.id, name), *load)),
            );
        }
        let mut curves = self.curves.borrow_mut();
        curves.retain(|series, _| values.iter().any(|(known, _)| known == series));
        for (series, value) in values {
            let curve = curves.entry(series).or_default();
            curve.push_back(value);
            while curve.len() > HISTORY {
                curve.pop_front();
            }
        }
    }

    pub fn devices(&self) -> Vec<Device> {
        let totals = self.totals.borrow();
        let mut devices = vec![Device::Cpu, Device::Memory];
        devices.extend(totals.disks.iter().map(|disk| Device::Disk(disk.number)));
        devices.extend(totals.networks.iter().map(|network| Device::Network(network.id)));
        devices.extend(totals.gpus.iter().map(|card| Device::Gpu(card.id)));
        devices
    }

    /// The chosen one, as long as it is still connected.
    fn current_device(&self) -> Device {
        let device = self.device.get();
        if self.devices().contains(&device) { device } else { Device::Cpu }
    }

    pub fn step_device(&self, down: bool) {
        let devices = self.devices();
        let at = devices.iter().position(|device| *device == self.current_device()).unwrap_or(0);
        let next = if down { (at + 1).min(devices.len() - 1) } else { at.saturating_sub(1) };
        self.device.set(devices[next]);
        let top = next as f32 * CARD;
        let height = Self::devices_area(self.area()).h;
        self.scroll_to(self.scroll.get().min(top).max(top + CARD + 10.0 - height));
    }

    // Texts.

    /// Title, hardware, and the short state of a device.
    fn describe(&self, device: Device) -> (String, String, String) {
        let totals = self.totals.borrow();
        let hardware = self.hardware.borrow();
        match device {
            Device::Cpu => {
                let speed = self.gigahertz();
                let state = format!("{:.0}%  {speed:.2} GHz", totals.cpu);
                ("CPU".into(), hardware.processor.name.clone(), state)
            }
            Device::Memory => {
                let memory = &totals.memory;
                let gigabytes = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
                let state = format!(
                    "{:.1}/{:.1} GB ({:.0}%)",
                    gigabytes(memory.used()),
                    gigabytes(memory.total),
                    share(memory.used(), memory.total)
                );
                let modules = &hardware.memory;
                // Virtual machines have no modules.
                let size = modules.installed.max(memory.total);
                let name = format!("{} {}", size_text(size), modules.kind);
                ("Memory".into(), name, state)
            }
            Device::Disk(number) => {
                let facts = hardware.disks.iter().find(|disk| disk.number == number);
                let letters = facts.map_or("", |disk| &disk.letters);
                let title = if letters.is_empty() {
                    format!("Disk {number}")
                } else {
                    format!("Disk {number} ({letters})")
                };
                let load = totals.disks.iter().find(|disk| disk.number == number);
                let kind = facts.map_or("", |disk| disk.kind);
                let state = format!("{kind}  {:.0}%", load.map_or(0.0, |disk| disk.active));
                (title, facts.map_or_else(String::new, |disk| disk.name.clone()), state)
            }
            Device::Network(id) => {
                let facts = hardware.networks.iter().find(|network| network.id == id);
                let load = totals.networks.iter().find(|network| network.id == id);
                let state = load.map_or_else(String::new, |load| {
                    format!("S: {}  R: {}", bits_text(load.sent), bits_text(load.received))
                });
                let title = match facts {
                    Some(facts) if facts.wireless => "Wi-Fi".into(),
                    Some(facts) => facts.name.clone(),
                    None => "Network".into(),
                };
                (title, facts.map_or_else(String::new, |facts| facts.adapter.clone()), state)
            }
            Device::Gpu(id) => {
                let at = totals.gpus.iter().position(|card| card.id == id).unwrap_or(0);
                let card = totals.gpus.get(at);
                let mut state = format!("{:.0}%", card.map_or(0.0, |card| card.busiest().1));
                if let Some(degrees) = card.and_then(|card| card.temperature) {
                    state.push_str(&format!("  ({degrees:.0} °C)"));
                }
                let facts = hardware.gpus.iter().find(|card| card.id == id);
                let name = facts.map_or_else(String::new, |card| card.name.clone());
                (format!("GPU {at}"), name, state)
            }
        }
    }

    fn gigahertz(&self) -> f32 {
        let base = self.hardware.borrow().processor.megahertz as f32 / 1000.0;
        let percent = self.totals.borrow().speed;
        if percent > 0.0 { base * percent / 100.0 } else { base }
    }

    /// Numbers that change, and what stays the same.
    fn facts(&self, device: Device) -> (Vec<Fact>, Vec<Fact>) {
        let totals = self.totals.borrow();
        let hardware = self.hardware.borrow();
        let yes = |value: bool| if value { "Yes".to_owned() } else { "No".to_owned() };
        match device {
            Device::Cpu => {
                let cpu = &hardware.processor;
                let threads = thousands(totals.threads.into());
                let live = vec![
                    ("Utilization", format!("{:.0}%", totals.cpu)),
                    ("Speed", format!("{:.2} GHz", self.gigahertz())),
                    ("Processes", thousands(self.processes.borrow().len() as u64)),
                    ("Threads", threads),
                    ("Handles", thousands(totals.handles.into())),
                    ("Up time", uptime_text(totals.uptime)),
                ];
                let state = if cpu.virtualization { "Enabled" } else { "Disabled" };
                let mut fixed = vec![
                    ("Base speed", format!("{:.2} GHz", cpu.megahertz as f32 / 1000.0)),
                    ("Sockets", cpu.sockets.to_string()),
                    ("Cores", cpu.cores.to_string()),
                    ("Logical processors", cpu.logical.to_string()),
                    if cpu.is_guest {
                        ("Virtual machine", "Yes".into())
                    } else {
                        ("Virtualization", state.into())
                    },
                ];
                let names = ["L1 cache", "L2 cache", "L3 cache"];
                let caches = names.into_iter().zip(cpu.caches).filter(|(_, bytes)| *bytes > 0);
                fixed.extend(caches.map(|(name, bytes)| (name, size_text(bytes))));
                (live, fixed)
            }
            Device::Memory => {
                let memory = &totals.memory;
                let modules = &hardware.memory;
                let live = vec![
                    (
                        "In use (Compressed)",
                        format!("{} ({})", size_text(memory.used()), size_text(memory.compressed)),
                    ),
                    ("Available", size_text(memory.available)),
                    (
                        "Committed",
                        format!(
                            "{} / {}",
                            size_text(memory.commit_used),
                            size_text(memory.commit_limit)
                        ),
                    ),
                    ("Cached", size_text(memory.cached())),
                    ("Paged pool", size_text(memory.paged_pool)),
                    ("Non-paged pool", size_text(memory.nonpaged_pool)),
                ];
                let mut fixed = Vec::new();
                if modules.speed > 0 {
                    fixed.push(("Speed", format!("{} MT/s", modules.speed)));
                }
                if modules.slots > 0 {
                    let used = format!("{} of {}", modules.used_slots, modules.slots);
                    fixed.push(("Slots used", used));
                    fixed.push(("Form factor", modules.form.into()));
                    fixed.push(("Type", modules.kind.into()));
                }
                let reserved = modules.installed.saturating_sub(memory.total);
                if modules.installed > 0 {
                    fixed.push(("Hardware reserved", size_text(reserved)));
                }
                (live, fixed)
            }
            Device::Disk(number) => {
                let load = totals.disks.iter().find(|disk| disk.number == number);
                let load = load.cloned().unwrap_or_default();
                let live = vec![
                    ("Active time", format!("{:.0}%", load.active)),
                    ("Average response time", format!("{:.1} ms", load.response)),
                    ("Read speed", rate_text(load.read)),
                    ("Write speed", rate_text(load.written)),
                ];
                let facts = hardware.disks.iter().find(|disk| disk.number == number);
                let fixed = facts.map_or_else(Vec::new, |disk| {
                    vec![
                        ("Capacity", size_text(disk.capacity)),
                        ("Formatted", size_text(disk.formatted)),
                        ("System disk", yes(disk.is_system)),
                        ("Page file", yes(disk.page_file)),
                        ("Type", disk.kind.into()),
                    ]
                });
                (live, fixed)
            }
            Device::Network(id) => {
                let load = totals.networks.iter().find(|network| network.id == id);
                let load = load.cloned().unwrap_or_default();
                let live = vec![
                    ("Send", bits_text(load.sent)),
                    ("Receive", bits_text(load.received)),
                    ("Link speed", bits_text(load.speed / 8)),
                ];
                let facts = hardware.networks.iter().find(|network| network.id == id);
                let Some(facts) = facts else { return (live, Vec::new()) };
                let kind = if facts.wireless { facts.wifi } else { "Ethernet" };
                let signal = facts.signal.map_or_else(String::new, |signal| format!("{signal}%"));
                let fixed = vec![
                    ("Adapter name", facts.name.clone()),
                    ("SSID", facts.ssid.clone()),
                    ("Signal strength", signal),
                    ("DNS name", facts.dns.clone()),
                    ("Connection type", kind.into()),
                    ("IPv4 address", facts.ipv4.clone()),
                    ("IPv6 address", facts.ipv6.clone()),
                ];
                (live, fixed.into_iter().filter(|(_, value)| !value.is_empty()).collect())
            }
            Device::Gpu(id) => {
                let load = totals.gpus.iter().find(|card| card.id == id);
                let load = load.cloned().unwrap_or_default();
                let facts = hardware.gpus.iter().find(|card| card.id == id);
                let facts = facts.cloned().unwrap_or_default();
                let of = |used: u64, all: u64| format!("{} / {}", size_text(used), size_text(all));
                let both = of(load.dedicated + load.shared, facts.dedicated + facts.shared);
                let mut live = vec![
                    ("Utilization", format!("{:.0}%", load.busiest().1)),
                    ("Dedicated GPU memory", of(load.dedicated, facts.dedicated)),
                    ("GPU memory", both),
                    ("Shared GPU memory", of(load.shared, facts.shared)),
                ];
                if let Some(degrees) = load.temperature {
                    live.push(("GPU temperature", format!("{degrees:.0} °C")));
                }
                let fixed = vec![
                    ("Driver version", facts.driver),
                    ("Driver date", facts.date.replace('-', "/")),
                    ("Driver model", format!("WDDM {}", facts.model)),
                    ("Physical location", facts.location),
                ];
                (live, fixed.into_iter().filter(|(_, value)| !value.is_empty()).collect())
            }
        }
    }

    pub fn copy_device(&self) {
        let device = self.current_device();
        let (title, name, _) = self.describe(device);
        let (live, fixed) = self.facts(device);
        let mut text = format!("{title}\r\n\r\n\t{name}\r\n\r\n");
        for (name, value) in fixed.into_iter().chain(live) {
            text.push_str(&format!("\t{name}:\t{value}\r\n"));
        }
        report(clipboard::set_text(&text));
    }

    pub fn chart_menu(&self) {
        const OVERALL: u32 = 1;
        const CORES: u32 = 2;
        const KERNEL: u32 = 3;
        const COPY: u32 = 4;
        let (cores, kernel) = {
            let saved = self.saved.borrow();
            (saved.cores, saved.kernel)
        };
        let mut items = Vec::new();
        if self.current_device() == Device::Cpu {
            items.push(
                Item::submenu(
                    "Change graph to",
                    vec![
                        Item::new(OVERALL, "Overall utilization").checked(!cores),
                        Item::new(CORES, "Logical processors").checked(cores),
                    ],
                )
                .glyph('\u{E9D9}'),
            );
            items.push(Item::new(KERNEL, "Show kernel times").checked(kernel));
            items.push(Item::separator());
        }
        items.push(Item::new(COPY, "Copy").glyph('\u{E8C8}').hint("Ctrl+C"));
        match menu::show(items, cursor(), false) {
            Some(COPY) => self.copy_device(),
            Some(KERNEL) => self.saved.borrow_mut().kernel = !kernel,
            Some(choice) => self.saved.borrow_mut().cores = choice == CORES,
            None => {}
        }
        self.repaint();
    }

    /// Lets one of the small charts show another engine.
    pub fn engine_menu(&self, slot: usize) {
        let Device::Gpu(id) = self.current_device() else { return };
        let names: Vec<String> = {
            let totals = self.totals.borrow();
            let card = totals.gpus.iter().find(|card| card.id == id);
            card.map_or_else(Vec::new, |card| {
                card.engines.iter().map(|(name, _)| name.clone()).collect()
            })
        };
        let current = self.engine_in(slot, id);
        let items = names
            .iter()
            .zip(1..)
            .map(|(name, id)| Item::new(id, name.clone()).checked(current.as_ref() == Some(name)))
            .collect();
        if let Some(choice) = menu::show(items, cursor(), false) {
            self.engines.borrow_mut()[slot] = names.get(choice as usize - 1).cloned();
        }
        self.repaint();
    }

    /// The engine that a small chart shows: the chosen one, or the next in the usual order.
    fn engine_in(&self, slot: usize, card: u64) -> Option<String> {
        let totals = self.totals.borrow();
        let card: &GpuLoad = totals.gpus.iter().find(|known| known.id == card)?;
        let chosen = self.engines.borrow()[slot].clone();
        chosen
            .filter(|chosen| card.engines.iter().any(|(name, _)| name == chosen))
            .or_else(|| card.engines.get(slot).map(|(name, _)| name.clone()))
    }

    // Layout.

    pub fn devices_area(area: Rect) -> Rect {
        let sheet = Self::sheet(area);
        rect(sheet.x + 6.0, sheet.y + TOOLBAR, LIST, sheet.h - TOOLBAR - 8.0)
    }

    /// Everything right of the list.
    fn stage(area: Rect) -> Rect {
        let sheet = Self::sheet(area);
        let left = sheet.x + LIST + 22.0;
        let top = sheet.y + TOOLBAR;
        rect(left, top, sheet.right() - left - 18.0, sheet.bottom() - top - 12.0)
    }

    /// The places of all charts, and how round they are.
    pub fn panels(&self, area: Rect) -> Vec<(Rect, f32)> {
        let stage = Self::stage(area);
        let top = stage.y + 44.0 + CAPTION;
        let room = (stage.h - 44.0 - CAPTION - FACTS).max(80.0);
        let whole = rect(stage.x, top, stage.w, room);
        match self.current_device() {
            Device::Cpu if self.saved.borrow().cores => {
                let count = self.totals.borrow().cores.len().max(1);
                grid(whole, count, 5.0).into_iter().map(|place| (place, ROUND)).collect()
            }
            Device::Cpu => vec![(whole, ROUND)],
            Device::Memory => {
                let parts = 54.0;
                let chart = Rect { h: room - parts - CAPTION - 8.0, ..whole };
                let strip = rect(whole.x, whole.bottom() - parts, whole.w, parts);
                vec![(chart, ROUND), (strip, ROUND)]
            }
            Device::Disk(_) => {
                let first = ((room - CAPTION - 8.0) * 0.6).max(40.0);
                let second = rect(
                    whole.x,
                    top + first + CAPTION + 8.0,
                    whole.w,
                    room - first - CAPTION - 8.0,
                );
                vec![(Rect { h: first, ..whole }, ROUND), (second, ROUND)]
            }
            Device::Network(_) => vec![(whole, ROUND)],
            Device::Gpu(_) => {
                // Four engines above the two kinds of memory.
                let row = ((room - 3.0 * (CAPTION + 4.0)) / 4.0).max(24.0);
                let half = (whole.w - 12.0) / 2.0;
                let mut places = Vec::new();
                for slot in 0..4 {
                    let x = whole.x + (slot % 2) as f32 * (half + 12.0);
                    let y = top + (slot / 2) as f32 * (row + CAPTION + 4.0);
                    places.push((rect(x, y, half, row), ROUND));
                }
                for slot in 2..4 {
                    let y = top + slot as f32 * (row + CAPTION + 4.0);
                    places.push((rect(whole.x, y, whole.w, row), ROUND));
                }
                places
            }
        }
    }

    // Drawing.

    pub fn draw_performance(&self, p: &mut Painter<'_, Id>) {
        let area = p.area();
        self.draw_devices(p, Self::devices_area(area));
        let stage = Self::stage(area);
        p.zone(stage, Id::Stage);
        let device = self.current_device();
        let (title, name, _) = self.describe(device);
        let head = Rect { h: 40.0, ..stage };
        let used = p.label(head, &title, letters::TITLE, theme::text(), Align::Left);
        let right = head.skip_left(used + 20.0);
        p.label(right, &name, letters::SUBTITLE, theme::muted(), Align::Right);
        let panels: Vec<Rect> = self.panels(area).into_iter().map(|(place, _)| place).collect();
        let caption = |p: &mut Painter<'_, Id>, panel: Rect, left: &str, right: &str| {
            let place = rect(panel.x + 2.0, panel.y - CAPTION, panel.w - 4.0, CAPTION - 2.0);
            p.label(place, left, letters::CAPTION, theme::muted(), Align::Left);
            p.label(place, right, letters::CAPTION, theme::muted(), Align::Right);
        };
        let percent = |_: f32| "100%".to_owned();
        let color = device.color();
        let chart = |first: Series, second: Option<Series>, small: bool| Chart {
            first,
            second,
            color,
            top: Some(100.0),
            unit: &percent,
            small,
        };
        match device {
            Device::Cpu => {
                let kernel = self.saved.borrow().kernel.then_some(Series::Kernel);
                let first = panels.first().copied().unwrap_or(stage);
                if self.saved.borrow().cores {
                    let wide = Rect { w: stage.w, ..first };
                    caption(p, wide, "% Utilization of each logical processor", "100%");
                    for (index, panel) in panels.into_iter().enumerate() {
                        let core = chart(Series::Core(index), None, true);
                        self.draw_chart(p, panel.inset(2.0, 2.0), &core);
                    }
                } else {
                    caption(p, first, "% Utilization", "100%");
                    self.draw_chart(p, first.inset(6.0, 6.0), &chart(Series::Cpu, kernel, false));
                }
            }
            Device::Memory => {
                let memory = self.totals.borrow().memory.clone();
                caption(p, panels[0], "Memory usage", &size_text(memory.total));
                self.draw_chart(p, panels[0].inset(6.0, 6.0), &chart(Series::Memory, None, false));
                self.draw_composition(p, panels[1], &memory, color);
            }
            Device::Disk(number) => {
                caption(p, panels[0], "Active time", "100%");
                let active = chart(Series::DiskActive(number), None, false);
                self.draw_chart(p, panels[0].inset(6.0, 6.0), &active);
                let unit = |top: f32| rate_text(top as u64);
                let rates = Chart {
                    top: None,
                    unit: &unit,
                    ..chart(Series::DiskRead(number), Some(Series::DiskWritten(number)), false)
                };
                let top = self.draw_chart(p, panels[1].inset(6.0, 6.0), &rates);
                caption(p, panels[1], "Disk transfer rate: read, and written as a thin line", &top);
            }
            Device::Network(id) => {
                let unit = |top: f32| bits_text(top as u64);
                let rates = Chart {
                    top: None,
                    unit: &unit,
                    ..chart(Series::Received(id), Some(Series::Sent(id)), false)
                };
                let top = self.draw_chart(p, panels[0].inset(6.0, 6.0), &rates);
                caption(p, panels[0], "Throughput: received, and sent as a thin line", &top);
            }
            Device::Gpu(id) => self.draw_gpu(p, id, &panels, color),
        }
        self.draw_facts(p, stage, device);
    }

    fn draw_gpu(&self, p: &mut Painter<'_, Id>, id: u64, panels: &[Rect], color: Color) {
        let percent = |_: f32| "100%".to_owned();
        for (slot, panel) in panels.iter().take(4).enumerate() {
            let Some(name) = self.engine_in(slot, id) else { continue };
            let series = engine_series(id, &name);
            let load = self.curves.borrow().get(&series).and_then(|curve| curve.back().copied());
            let place = rect(panel.x + 2.0, panel.y - CAPTION, panel.w - 4.0, CAPTION - 2.0);
            let width = p.text_width(&name, letters::CAPTION) + 26.0;
            let ink = p.plain(Rect { w: width, ..place }, Id::Engine(slot), theme::muted());
            p.label(place, &name, letters::CAPTION, ink, Align::Left);
            let arrow = rect(place.x + width - 21.0, place.y, 12.0, place.h);
            p.glyph(arrow, '\u{E70D}', 9.0, ink);
            let text = format!("{:.0}%", load.unwrap_or(0.0));
            p.label(place, &text, letters::CAPTION, theme::muted(), Align::Right);
            let chart = Chart {
                first: series,
                second: None,
                color,
                top: Some(100.0),
                unit: &percent,
                small: false,
            };
            self.draw_chart(p, panel.inset(4.0, 4.0), &chart);
        }
        let facts = self.hardware.borrow().gpus.iter().find(|card| card.id == id).cloned();
        let facts = facts.unwrap_or_default();
        let memories = [
            ("Dedicated GPU memory usage", Series::Dedicated(id), facts.dedicated),
            ("Shared GPU memory usage", Series::Shared(id), facts.shared),
        ];
        for ((name, first, all), panel) in memories.into_iter().zip(&panels[4..]) {
            let place = rect(panel.x + 2.0, panel.y - CAPTION, panel.w - 4.0, CAPTION - 2.0);
            p.label(place, name, letters::CAPTION, theme::muted(), Align::Left);
            p.label(place, &size_text(all), letters::CAPTION, theme::muted(), Align::Right);
            let chart = Chart {
                first,
                second: None,
                color,
                top: Some((all as f32).max(1.0)),
                unit: &percent,
                small: false,
            };
            self.draw_chart(p, panel.inset(4.0, 4.0), &chart);
        }
    }

    fn draw_devices(&self, p: &mut Painter<'_, Id>, list: Rect) {
        let devices = self.devices();
        let current = self.current_device();
        let scroll = p.spring("devices", self.scroll.get(), Feel::SNAPPY);
        let percent = |_: f32| String::new();
        p.clipped(list, |p| {
            let card = |index: usize| {
                let y = list.y + 2.0 + index as f32 * CARD - scroll;
                rect(list.x + 4.0, y, list.w - 14.0, CARD - 6.0)
            };
            let at = devices.iter().position(|device| *device == current).unwrap_or(0);
            // Glides in the list, not on the screen, or it would lag behind while scrolling.
            let mark = p.glide("device", card(at).offset(0.0, scroll)).offset(0.0, -scroll);
            p.glass(mark, 18.0, 1.0);
            for (index, device) in devices.iter().copied().enumerate() {
                let place = card(index);
                if place.bottom() < list.y || place.y > list.bottom() {
                    continue;
                }
                p.button(place, 18.0, Id::Device(device));
                let (first, top) = match device {
                    Device::Cpu => (Series::Cpu, Some(100.0)),
                    Device::Memory => (Series::Memory, Some(100.0)),
                    Device::Disk(number) => (Series::DiskActive(number), Some(100.0)),
                    Device::Network(id) => (Series::Received(id), None),
                    Device::Gpu(id) => (Series::Gpu(id), Some(100.0)),
                };
                let color = device.color();
                let chart = rect(place.x + 10.0, place.y + 12.0, 54.0, place.h - 24.0);
                let small = Chart { first, second: None, color, top, unit: &percent, small: true };
                self.draw_chart(p, chart.inset(2.0, 2.0), &small);
                let (title, name, state) = self.describe(device);
                let text = rect(place.x + 74.0, place.y + 6.0, place.w - 80.0, 24.0);
                p.label(text, &title, letters::STRONG, theme::text(), Align::Left);
                let lower = rect(text.x, text.y + 24.0, text.w, 20.0);
                p.label(lower, &name, letters::SMALL, theme::muted(), Align::Left);
                p.label(
                    lower.offset(0.0, 19.0),
                    &state,
                    letters::SMALL,
                    theme::muted(),
                    Align::Left,
                );
                if self.curves.borrow().get(&first).is_none_or(|curve| curve.len() < 2) {
                    p.glyph(chart, device.glyph(), 18.0, theme::faint());
                }
            }
        });
        p.scroll_bar(list, scroll, self.content_height(), Id::ScrollBar);
    }

    /// What the memory is used for, as one strip.
    fn draw_composition(
        &self,
        p: &mut Painter<'_, Id>,
        strip: Rect,
        memory: &Memory,
        color: Color,
    ) {
        let in_use = memory.total.saturating_sub(memory.modified + memory.standby + memory.free);
        let parts = [
            ("In use", in_use, 0.85, "by programs, drivers and Windows"),
            ("Modified", memory.modified, 0.55, "must be written to the disk first"),
            ("Standby", memory.standby, 0.26, "holds copies of files, free when needed"),
            ("Free", memory.free, 0.0, "not used for anything"),
        ];
        let inner = strip.inset(1.0, 1.0);
        let mut x = inner.x;
        let mut note = "Memory composition".to_owned();
        for (index, (name, bytes, strength, about)) in parts.into_iter().enumerate() {
            let part = share(bytes, memory.total) / 100.0;
            let width = p.spring(("part", index), part * inner.w, Feel::SMOOTH).max(0.0);
            let place = rect(x, inner.y, width.min(inner.right() - x), inner.h);
            x += width;
            let touch = p.zone(place, Id::Memory(index));
            if strength > 0.0 && place.w > 1.0 {
                let light = strength + if touch.hovered { 0.12 } else { 0.0 };
                p.fill(place.inset(0.5, 0.0), 0.0, color.alpha(light));
            }
            if place.w > 104.0 {
                let upper = rect(place.x + 10.0, place.y + 5.0, place.w - 14.0, 20.0);
                p.label(upper, name, letters::SMALL, theme::muted(), Align::Left);
                let lower = upper.offset(0.0, 20.0);
                p.label(lower, &size_text(bytes), letters::CAPTION, theme::text(), Align::Left);
            }
            if touch.hovered {
                note = format!("{name}: {} {about}", size_text(bytes));
            }
        }
        let place = rect(strip.x + 2.0, strip.y - CAPTION, strip.w - 4.0, CAPTION - 2.0);
        p.label(place, &note, letters::CAPTION, theme::muted(), Align::Left);
    }

    fn draw_facts(&self, p: &mut Painter<'_, Id>, stage: Rect, device: Device) {
        let (live, fixed) = self.facts(device);
        let area = rect(stage.x, stage.bottom() - FACTS + 14.0, stage.w, FACTS - 14.0);
        // What stays the same needs less room, but its texts can be long.
        let right = (area.w * 0.42).max(270.0).min(area.w * 0.5);
        let left = area.w - right - 20.0;
        let columns = if left > 420.0 { 3 } else { 2 };
        let rows = live.len().div_ceil(columns).max(1);
        let (width, height) = (left / columns as f32, (area.h / rows as f32).min(64.0));
        for (index, (name, value)) in live.iter().enumerate() {
            let place = rect(
                area.x + (index % columns) as f32 * width,
                area.y + (index / columns) as f32 * height,
                width - 8.0,
                20.0,
            );
            p.label(place, name, letters::SMALL, theme::muted(), Align::Left);
            let value_place = Rect { h: 28.0, ..place }.offset(0.0, 21.0);
            // Long ones have to do with smaller letters.
            let fits = p.text_width(value, letters::SUBTITLE) <= place.w;
            let kind = if fits { letters::SUBTITLE } else { letters::STRONG };
            p.label(value_place, value, kind, theme::text(), Align::Left);
        }
        for (index, (name, value)) in fixed.iter().enumerate() {
            let place = rect(area.right() - right, area.y + index as f32 * 24.0, right, 22.0);
            let half = 160.0;
            let name = format!("{name}:");
            p.label(
                Rect { w: half, ..place },
                &name,
                letters::CAPTION,
                theme::muted(),
                Align::Left,
            );
            p.label(place.skip_left(half), value, letters::CAPTION, theme::text(), Align::Left);
        }
    }

    /// The values of the last minute. Tells what the upper edge means.
    fn draw_chart(&self, p: &mut Painter<'_, Id>, area: Rect, chart: &Chart<'_>) -> String {
        let empty = VecDeque::new();
        let curves = self.curves.borrow();
        let first = curves.get(&chart.first).unwrap_or(&empty);
        let second = chart.second.and_then(|series| curves.get(&series));
        let top = chart.top.unwrap_or_else(|| {
            let values = first.iter().chain(second.into_iter().flatten());
            round_up(values.copied().fold(0.0, f32::max))
        });
        let text = (chart.unit)(top);
        // Millions of bytes would never settle; a share of the final value does.
        let known = ("top", chart.first, chart.small);
        let level = p.spring(known, top.max(1.0).log2(), Feel::SMOOTH).exp2().max(1.0);
        if !chart.small && area.h > 60.0 {
            for line in 1..4 {
                p.divider(area.x + 8.0, area.y + area.h * line as f32 / 4.0, area.w - 16.0);
            }
        }
        if first.len() < 2 {
            return text;
        }
        let span = if chart.small && area.w < 70.0 { HISTORY / 3 } else { HISTORY };
        let step = area.w / (span - 2) as f32;
        let right = area.right();
        let pixel = 1.0 / p.scale();
        let count = (area.w / pixel) as usize;
        let height_at = |values: &VecDeque<f32>, x: f32| {
            let place = (values.len() - 1) as f32 - (right - x) / step;
            if place < 0.0 {
                return None;
            }
            let index = (place as usize).min(values.len() - 2);
            let t = (place - index as f32).clamp(0.0, 1.0);
            let height = |index: usize| {
                let share = (values[index] / level).clamp(0.0, 1.0);
                area.bottom() - 2.0 - share * (area.h - 6.0)
            };
            Some(height(index) + (height(index + 1) - height(index)) * t)
        };
        let color = chart.color;
        // Each column covers the way to the middle of its neighbours, so steep parts stay whole.
        let column = |values: &VecDeque<f32>, x: f32, width: f32| {
            let y = height_at(values, x)?;
            let left = height_at(values, x - pixel / 2.0).unwrap_or(y);
            let right = height_at(values, x + pixel / 2.0).unwrap_or(y);
            let half = width / 2.0;
            Some((y, left.min(right).min(y) - half, left.max(right).max(y) + half))
        };
        p.clipped(area, |p| {
            let width = if chart.small { 1.2 } else { 1.5 };
            let second = second.filter(|second| second.len() >= 2);
            for index in 0..=count {
                let x = area.x + index as f32 * pixel;
                if let Some((y, top, bottom)) = column(first, x, width) {
                    p.trace(x, y, area.bottom(), color.alpha(0.16));
                    p.trace(x, top, bottom, color);
                }
                if let Some((_, top, bottom)) = second.and_then(|second| column(second, x, 1.3)) {
                    p.trace(x, top, bottom, theme::muted());
                }
            }
        });
        text
    }
}

/// Equal places for `count` things, wider than high.
fn grid(area: Rect, count: usize, gap: f32) -> Vec<Rect> {
    let fits = |columns: usize| {
        let rows = count.div_ceil(columns);
        let (w, h) = (area.w / columns as f32, area.h / rows as f32);
        (w / h - 1.6).abs()
    };
    let columns = (1..=count).min_by(|&a, &b| fits(a).total_cmp(&fits(b))).unwrap_or(1);
    let rows = count.div_ceil(columns);
    let (w, h) = (area.w / columns as f32, area.h / rows as f32);
    (0..count)
        .map(|index| {
            let (column, row) = (index % columns, index / columns);
            let place = rect(area.x + column as f32 * w, area.y + row as f32 * h, w, h);
            Rect { w: place.w - gap, h: place.h - gap, ..place }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_stay_inside() {
        let area = rect(10.0, 20.0, 600.0, 300.0);
        for count in [1, 4, 24, 128] {
            let places = grid(area, count, 4.0);
            assert_eq!(places.len(), count);
            assert!(places.iter().all(|place| {
                place.x >= area.x
                    && place.right() <= area.right()
                    && place.bottom() <= area.bottom()
            }));
        }
        assert_eq!(round_up(200_000.0), 262_144.0);
    }
}
