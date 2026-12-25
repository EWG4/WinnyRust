//! Tells screen readers such as Narrator what stands in our windows.
//!
//! Views know nothing about it. Once a reader has asked, the painter notes every text it draws,
//! and each zone is called what is written in it. Pressing an element there is the same as a
//! click.

#![expect(non_upper_case_globals, reason = "the names of UI Automation are used in patterns")]

use std::{
    cell::Cell,
    sync::{Arc, Mutex},
};

use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{
            Com::SAFEARRAY,
            Ole::{SafeArrayCreateVector, SafeArrayPutElement},
            Variant::{VARIANT, VT_I4},
        },
        UI::{
            Accessibility::{
                IInvokeProvider, IInvokeProvider_Impl, IRawElementProviderFragment,
                IRawElementProviderFragment_Impl, IRawElementProviderFragmentRoot,
                IRawElementProviderFragmentRoot_Impl, IRawElementProviderSimple,
                IRawElementProviderSimple_Impl, NavigateDirection, NavigateDirection_FirstChild,
                NavigateDirection_LastChild, NavigateDirection_NextSibling,
                NavigateDirection_Parent, NavigateDirection_PreviousSibling, ProviderOptions,
                ProviderOptions_ServerSideProvider, StructureChangeType_ChildrenInvalidated,
                UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
                UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId,
                UIA_IsEnabledPropertyId, UIA_NamePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID,
                UIA_TextControlTypeId, UiaAppendRuntimeId, UiaClientsAreListening,
                UiaHostProviderFromHwnd, UiaRaiseStructureChangedEvent, UiaRect,
                UiaReturnRawElementProvider, UiaRootObjectId,
            },
            WindowsAndMessaging::{PostMessageW, WM_APP},
        },
    },
    core::{BSTR, IUnknown, Interface, Result, implement},
};

use crate::{geometry::Rect, motion, view::to_screen};

/// Posted to a window when the reader presses one of its elements: the place in the content, in
/// pixels, packed like that of a mouse message.
pub(crate) const WM_PRESS: u32 = WM_APP + 0x3f01;

thread_local! {
    /// Somebody has asked, so texts are noted from now on.
    static LISTENING: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn is_listening() -> bool {
    LISTENING.get()
}

/// Something that can be read aloud.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Node {
    name: String,
    /// On the screen, in pixels.
    area: RECT,
    /// Where to press, relative to the content. Plain text has none.
    press: Option<(i32, i32)>,
}

pub(crate) type Nodes = Arc<Mutex<Vec<Node>>>;

impl Node {
    /// Whether it is still the same thing in another frame. Its place in the list may change with
    /// every text that comes or goes.
    fn is(&self, other: &Self) -> bool {
        self.name == other.name
            && match (self.press, other.press) {
                (None, None) => {
                    (self.area.left, self.area.top) == (other.area.left, other.area.top)
                }
                (mine, yours) => mine == yours,
            }
    }

    /// A number that stays the same as long as the thing does.
    fn number(&self) -> i32 {
        let place = self.press.unwrap_or((self.area.left, self.area.top));
        motion::key((&self.name, place, self.press.is_some())) as i32
    }
}

/// What a sign without words does.
fn sign_name(glyph: char) -> Option<&'static str> {
    Some(match glyph {
        '\u{E8BB}' | '\u{E711}' => "Close",
        '\u{E921}' => "Minimize",
        '\u{E922}' => "Maximize",
        '\u{E923}' => "Restore",
        '\u{E72B}' => "Back",
        '\u{E72A}' => "Forward",
        '\u{E74A}' => "Up",
        '\u{E72C}' => "Refresh",
        '\u{E76B}' | '\u{E892}' => "Previous",
        '\u{E76C}' | '\u{E893}' => "Next",
        '\u{E710}' => "Add",
        '\u{E738}' => "Less",
        '\u{E712}' => "More",
        '\u{E721}' => "Search",
        '\u{E74D}' => "Delete",
        '\u{E8C6}' => "Cut",
        '\u{E8C8}' => "Copy",
        '\u{E77F}' => "Paste",
        '\u{E8AC}' => "Rename",
        '\u{E713}' => "Settings",
        '\u{E7E8}' => "Power",
        '\u{E768}' => "Play",
        '\u{E769}' => "Pause",
        '\u{E71A}' => "Stop",
        '\u{E8B1}' => "Shuffle",
        '\u{E8EE}' | '\u{E8ED}' => "Repeat",
        '\u{E767}' | '\u{E993}' | '\u{E994}' | '\u{E995}' => "Volume",
        '\u{E74F}' => "Muted",
        '\u{E701}' | '\u{E839}' | '\u{E774}' | '\u{F384}' => "Network",
        '\u{EA8F}' => "Notifications",
        '\u{E708}' => "Do not disturb",
        '\u{E9F9}' => "Widgets",
        '\u{E70E}' => "Show more",
        '\u{E70D}' => "Open list",
        '\u{E94F}' => "Backspace",
        '\u{E734}' => "Mark as important",
        '\u{E735}' => "Important",
        '\u{E73E}' => "Done",
        '\u{E718}' => "Pin",
        '\u{E77A}' => "Unpin",
        '\u{E740}' => "Full screen",
        '\u{E70F}' => "Edit",
        '\u{E8A3}' => "Zoom in",
        '\u{E71F}' => "Zoom out",
        '\u{E7AD}' => "Rotate",
        '\u{E8E5}' => "Open",
        _ => return None,
    })
}

/// What was drawn, for one frame.
#[derive(Default)]
pub(crate) struct Notes {
    texts: Vec<(Rect, String)>,
}

impl Notes {
    pub fn text(&mut self, area: Rect, text: &str) {
        self.texts.push((area, text.to_owned()));
    }

    pub fn sign(&mut self, area: Rect, glyph: char) {
        if let Some(name) = sign_name(glyph) {
            self.texts.push((area, name.to_owned()));
        }
    }
}

/// Gives each zone the texts that lie in it. Those outside stand for themselves.
pub(crate) fn gather(hwnd: HWND, zones: &[Rect], notes: Notes, scale: f32) -> Vec<Node> {
    let mut names = vec![Vec::new(); zones.len()];
    let mut alone = Vec::new();
    for (area, text) in notes.texts {
        let middle = area.center();
        // A zone as large as the window is only its background.
        let owner = zones
            .iter()
            .rposition(|zone| zone.contains(middle) && zone.h < 260.0 && zone.w < 900.0);
        match owner {
            Some(index) => names[index].push(text),
            None => alone.push((area, text)),
        }
    }
    let place = |area: &Rect| {
        let start = to_screen(hwnd, (area.x, area.y));
        let end = to_screen(hwnd, (area.right(), area.bottom()));
        RECT { left: start.x, top: start.y, right: end.x, bottom: end.y }
    };
    let mut nodes: Vec<(f32, f32, Node)> = zones
        .iter()
        .zip(names)
        .filter(|(_, names)| !names.is_empty())
        .map(|(zone, names)| {
            let (x, y) = zone.center();
            let press = Some(((x * scale) as i32, (y * scale) as i32));
            (zone.y, zone.x, Node { name: names.join(", "), area: place(zone), press })
        })
        .collect();
    nodes.extend(
        alone
            .into_iter()
            .map(|(area, name)| (area.y, area.x, Node { name, area: place(&area), press: None })),
    );
    // In the order one reads: rows from above, each from the left.
    nodes.sort_by_key(|(y, x, _)| ((y / 12.0) as i32, *x as i32));
    nodes.into_iter().map(|(_, _, node)| node).collect()
}

/// Puts the new frame in place of the old one, and tells whoever listens.
pub(crate) fn publish(hwnd: HWND, shared: &Nodes, new: Vec<Node>) {
    let names = |nodes: &[Node]| nodes.iter().map(|node| node.name.clone()).collect::<Vec<_>>();
    let changed = match shared.lock() {
        Ok(mut nodes) => {
            let changed = names(&nodes) != names(&new);
            *nodes = new;
            changed
        }
        Err(_) => return,
    };
    // SAFETY: the provider is a live object of ours.
    unsafe {
        if changed && UiaClientsAreListening().as_bool() {
            let root = root(hwnd, shared);
            let kind = StructureChangeType_ChildrenInvalidated;
            let _ = UiaRaiseStructureChangedEvent(&root, kind, std::ptr::null_mut(), 0);
        }
    }
}

fn root(hwnd: HWND, nodes: &Nodes) -> IRawElementProviderSimple {
    Element { hwnd: hwnd.0 as isize, nodes: Arc::clone(nodes), me: None }.into()
}

/// `WM_GETOBJECT`. `None` if something else is wanted.
pub(crate) fn answer(hwnd: HWND, nodes: &Nodes, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if l.0 as i32 != UiaRootObjectId {
        return None;
    }
    if !LISTENING.replace(true) {
        tracing::info!("a screen reader or another assistant asks for the contents");
    }
    crate::view::request_repaint(hwnd);
    // SAFETY: the provider is a live object, and Windows takes its own reference.
    Some(unsafe { UiaReturnRawElementProvider(hwnd, w, l, &root(hwnd, nodes)) })
}

/// The window itself, or one of the things in it. Windows may ask from any thread, so it only
/// holds what can be shared.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IInvokeProvider
)]
struct Element {
    hwnd: isize,
    nodes: Nodes,
    /// `None` is the window.
    me: Option<Node>,
}

impl Element {
    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    /// As it is in the last frame, if it is still there.
    fn node(&self) -> Option<Node> {
        let me = self.me.as_ref()?;
        self.nodes.lock().ok()?.iter().find(|node| node.is(me)).cloned()
    }

    fn index(&self) -> Option<usize> {
        let me = self.me.as_ref()?;
        self.nodes.lock().ok()?.iter().position(|node| node.is(me))
    }

    fn count(&self) -> usize {
        self.nodes.lock().map_or(0, |nodes| nodes.len())
    }

    fn other<T: Interface>(&self, index: Option<usize>) -> Result<T> {
        let me = match index {
            Some(index) => {
                let node = self.nodes.lock().ok().and_then(|nodes| nodes.get(index).cloned());
                Some(node.ok_or_else(windows::core::Error::empty)?)
            }
            None => None,
        };
        let element = Self { hwnd: self.hwnd, nodes: Arc::clone(&self.nodes), me };
        IUnknown::from(element).cast()
    }
}

/// How the interfaces say "there is none".
fn nothing<T>() -> Result<T> {
    Err(windows::core::Error::empty())
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let can_press = self.node().is_some_and(|node| node.press.is_some());
        if pattern == UIA_InvokePatternId && can_press {
            return self.other(self.index());
        }
        nothing()
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let Some(node) = self.node() else { return Ok(VARIANT::default()) };
        Ok(match property {
            UIA_NamePropertyId => VARIANT::from(BSTR::from(node.name)),
            UIA_ControlTypePropertyId => VARIANT::from(if node.press.is_some() {
                UIA_ButtonControlTypeId.0
            } else {
                UIA_TextControlTypeId.0
            }),
            UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId
            | UIA_IsEnabledPropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.me.is_some() {
            return nothing();
        }
        // SAFETY: a stale handle only makes the call fail.
        unsafe { UiaHostProviderFromHwnd(self.hwnd()) }
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let count = self.count();
        if self.me.is_some() && direction == NavigateDirection_Parent {
            return self.other(None);
        }
        let to = match (self.index(), direction) {
            (None, NavigateDirection_FirstChild) if self.me.is_none() => Some(0),
            (None, NavigateDirection_LastChild) if self.me.is_none() => count.checked_sub(1),
            (Some(index), NavigateDirection_NextSibling) => Some(index + 1),
            (Some(index), NavigateDirection_PreviousSibling) => index.checked_sub(1),
            _ => None,
        };
        match to.filter(|to| *to < count) {
            Some(to) => self.other(Some(to)),
            None => nothing(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let Some(me) = &self.me else { return nothing() };
        let parts = [UiaAppendRuntimeId as i32, me.number()];
        // SAFETY: the array has room for both numbers, and belongs to the caller afterwards.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
            if array.is_null() {
                return nothing();
            }
            for (at, part) in parts.iter().enumerate() {
                SafeArrayPutElement(array, &(at as i32), std::ptr::from_ref(part).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        // Windows knows where the window itself is.
        let Some(node) = self.node() else { return Ok(UiaRect::default()) };
        let RECT { left, top, right, bottom } = node.area;
        Ok(UiaRect {
            left: left.into(),
            top: top.into(),
            width: (right - left).into(),
            height: (bottom - top).into(),
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        nothing()
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        self.other(None)
    }
}

impl IRawElementProviderFragmentRoot_Impl for Element_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let at = POINT { x: x as i32, y: y as i32 };
        let found = self.nodes.lock().ok().and_then(|nodes| {
            nodes.iter().rposition(|node| {
                let RECT { left, top, right, bottom } = node.area;
                (left..right).contains(&at.x) && (top..bottom).contains(&at.y)
            })
        });
        self.other(found)
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        nothing()
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        let Some((x, y)) = self.node().and_then(|node| node.press) else {
            return Err(E_INVALIDARG.into());
        };
        let place = (y as u32 & 0xffff) << 16 | (x as u32 & 0xffff);
        // SAFETY: posting from another thread is allowed; no pointers involved.
        unsafe {
            PostMessageW(Some(self.hwnd()), WM_PRESS, WPARAM(0), LPARAM(place as i32 as isize))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::rect;

    #[test]
    fn zones_are_called_what_is_in_them() {
        let zones = [
            rect(0.0, 0.0, 1000.0, 600.0),
            rect(10.0, 50.0, 200.0, 40.0),
            rect(180.0, 55.0, 30.0, 30.0),
            rect(10.0, 100.0, 40.0, 40.0),
        ];
        let mut notes = Notes::default();
        notes.text(rect(20.0, 52.0, 100.0, 18.0), "Report");
        notes.text(rect(20.0, 70.0, 100.0, 16.0), "2 MB");
        notes.sign(rect(180.0, 55.0, 30.0, 30.0), '\u{E8BB}');
        notes.sign(rect(10.0, 100.0, 40.0, 40.0), '\u{E000}');
        notes.text(rect(10.0, 5.0, 300.0, 30.0), "Title");
        let nodes = gather(HWND::default(), &zones, notes, 2.0);
        let names: Vec<&str> = nodes.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["Title", "Report, 2 MB", "Close"]);
        assert_eq!((nodes[0].press, nodes[2].press), (None, Some((390, 140))));
    }

    #[test]
    fn the_tree_can_be_walked() {
        let node = |name: &str| Node {
            name: name.into(),
            area: RECT { left: 0, top: 0, right: 10, bottom: 10 },
            press: Some((1, 1)),
        };
        let nodes: Nodes = Arc::new(Mutex::new(vec![node("One"), node("Two")]));
        // SAFETY: calls on live objects of our own.
        unsafe {
            let root: IRawElementProviderFragment = root(HWND::default(), &nodes).cast().unwrap();
            let first = root.Navigate(NavigateDirection_FirstChild).unwrap();
            let second = first.Navigate(NavigateDirection_NextSibling).unwrap();
            assert!(second.Navigate(NavigateDirection_NextSibling).is_err());
            let simple: IRawElementProviderSimple = second.cast().unwrap();
            let name = simple.GetPropertyValue(UIA_NamePropertyId).unwrap();
            assert_eq!(BSTR::try_from(&name).unwrap(), "Two");
            assert!(simple.GetPatternProvider(UIA_InvokePatternId).is_ok());
            assert!(!second.GetRuntimeId().unwrap().is_null());
            // Something new above it changes nothing for the second one.
            nodes.lock().unwrap().insert(0, node("Zero"));
            let name = simple.GetPropertyValue(UIA_NamePropertyId).unwrap();
            assert_eq!(BSTR::try_from(&name).unwrap(), "Two");
            assert!(simple.GetPatternProvider(UIA_InvokePatternId).is_ok());
            nodes.lock().unwrap().clear();
            assert!(simple.GetPatternProvider(UIA_InvokePatternId).is_err());
            assert!(root.Navigate(NavigateDirection_FirstChild).is_err());
        }
    }
}
