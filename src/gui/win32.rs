//! The window on Windows: plain Win32 controls, told what to show by [`Front`].
//!
//! One top-level window with the side bar on the left and, on the right, one of four
//! panels: three that scroll a list of [`Item`]s and the activity page with its log. A
//! question of the running task is a second window over the first, which is disabled
//! meanwhile. Everything here runs on the thread that made the window.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, DrawTextW, FillRect, GetDC, GetSysColor, GetSysColorBrush, RedrawWindow, ReleaseDC, SelectObject,
    SetBkColor, SetTextColor, UpdateWindow, HDC, HFONT, LOGFONTW, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE,
};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows_sys::Win32::UI::Controls::{InitCommonControlsEx, SetScrollInfo, INITCOMMONCONTROLSEX};
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext, SystemParametersInfoForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetActiveWindow, GetFocus, IsWindowEnabled, SetActiveWindow, SetFocus,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetDlgCtrlID, GetDlgItem, GetMessageW, GetParent,
    GetScrollInfo, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsChild, IsDialogMessageW, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, ScrollWindowEx, SendMessageW,
    SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, CW_USEDEFAULT, GWL_STYLE,
    IDC_ARROW, MINMAXINFO, MSG, NONCLIENTMETRICSW, SCROLLINFO, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNORMAL,
    WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_MOUSEWHEEL, WM_SETFONT, WM_SETREDRAW, WM_SIZE, WM_TIMER, WM_USER, WM_VSCROLL, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_CLIENTEDGE, WS_EX_CONTROLPARENT, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE, WS_GROUP, WS_OVERLAPPEDWINDOW, WS_POPUP,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use super::{Bar, Dialog, Front, Item, LineKind, LogLine, Nav, Page, TaskHead, Tone, UiEvent, View};

// Styles, messages and codes of the standard controls, kept here because the bindings
// spread them over several modules with differing integer types.
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_CHECKBOX: u32 = 0x0002;
const BS_AUTOCHECKBOX: u32 = 0x0003;
const BS_AUTORADIOBUTTON: u32 = 0x0009;
const BS_COMMANDLINK: u32 = 0x000e;
const BS_LEFT: u32 = 0x0100;
const BS_TOP: u32 = 0x0400;
const BS_PUSHLIKE: u32 = 0x1000;
const BS_MULTILINE: u32 = 0x2000;
const BS_NOTIFY: u32 = 0x4000;
const BM_GETCHECK: u32 = 0x00f0;
const BM_SETCHECK: u32 = 0x00f1;
const BCM_GETIDEALSIZE: u32 = 0x1601;
const BCM_SETNOTE: u32 = 0x1609;
const BN_CLICKED: u32 = 0;
const BN_SETFOCUS: u32 = 6;
const SS_NOPREFIX: u32 = 0x0080;
const SS_RIGHT: u32 = 0x0002;
const SS_EDITCONTROL: u32 = 0x2000;
const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_READONLY: u32 = 0x0800;
const ES_NUMBER: u32 = 0x2000;
const EM_SETSEL: u32 = 0x00b1;
const EM_REPLACESEL: u32 = 0x00c2;
const EM_EXLIMITTEXT: u32 = WM_USER + 53;
const EM_SETCHARFORMAT: u32 = WM_USER + 68;
const EN_SETFOCUS: u32 = 0x0100;
const EN_CHANGE: u32 = 0x0300;
const PBS_MARQUEE: u32 = 0x08;
const PBM_SETPOS: u32 = WM_USER + 2;
const PBM_SETRANGE32: u32 = WM_USER + 6;
const PBM_SETMARQUEE: u32 = WM_USER + 10;
const DM_GETDEFID: u32 = WM_USER;
const DC_HASDEFID: isize = 0x534b;
const DT_WORDBREAK: u32 = 0x0010;
const DT_SINGLELINE: u32 = 0x0020;
const DT_CALCRECT: u32 = 0x0400;
const DT_NOPREFIX: u32 = 0x0800;
const DT_EDITCONTROL: u32 = 0x2000;
const SB_VERT: i32 = 1;
const SIF_RANGE: u32 = 1;
const SIF_PAGE: u32 = 2;
const SIF_POS: u32 = 4;
const SIF_TRACKPOS: u32 = 0x10;
const SW_SCROLLCHILDREN: u32 = 1;
const SW_INVALIDATE: u32 = 2;
const SW_ERASE: u32 = 4;
const COLOR_WINDOW: i32 = 5;
const COLOR_WINDOWTEXT: i32 = 8;
const COLOR_BTNFACE: i32 = 15;
const COLOR_GRAYTEXT: i32 = 17;
const SPI_GETNONCLIENTMETRICS: u32 = 0x0029;
const IDCANCEL: i32 = 2;

/// Green, red and amber as COLORREF (0x00bbggrr).
const GREEN: u32 = 0x0010_7c10;
const RED: u32 = 0x001c_2bc4;
const AMBER: u32 = 0x0000_5d9d;

const WM_WAKE: u32 = WM_APP + 1;
const WM_LATER: u32 = WM_APP + 2;

const ID_PHONE: i32 = 100;
const ID_STOP: i32 = 102;
const ID_DETAILS: i32 = 103;
const ID_BACK: i32 = 104;
const ID_TAB: i32 = 110;
/// The controls of a page or a dialog have this plus the id of their item.
const ID_BASE: i32 = 1000;

const PAGES: [Page; 4] = [Page::Install, Page::Tools, Page::Task, Page::Settings];

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn instance() -> *mut c_void {
    // SAFETY: a null name asks for the module of this program.
    unsafe { GetModuleHandleW(null()) }
}

fn send(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    // SAFETY: SendMessageW accepts any window handle; the callers keep what lparam points to alive.
    unsafe { SendMessageW(hwnd, message, wparam, lparam) }
}

fn set_text(hwnd: HWND, text: &str) {
    if get_text(hwnd) != text {
        let text = wide(text);
        // SAFETY: the text is NUL-terminated and outlives the call.
        unsafe { SetWindowTextW(hwnd, text.as_ptr()) };
    }
}

fn get_text(hwnd: HWND) -> String {
    // SAFETY: the buffer is one longer than the length reported.
    unsafe {
        let length = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buffer = vec![0u16; length + 1];
        let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buffer[..copied.min(length)])
    }
}

fn show(hwnd: HWND, visible: bool) {
    // SAFETY: ShowWindow accepts any window handle.
    unsafe { ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE }) };
}

fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    // SAFETY: SetWindowPos accepts any window handle.
    unsafe { SetWindowPos(hwnd, null_mut(), x, y, w.max(0), h.max(0), SWP_NOZORDER | SWP_NOACTIVATE) };
}

fn client(hwnd: HWND) -> RECT {
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: rc is a valid RECT to fill in.
    unsafe { GetClientRect(hwnd, &mut rc) };
    rc
}

/// A child control with this class, text, style and identifier.
fn control(parent: HWND, class: &str, text: &str, style: u32, ex_style: u32, id: i32, font: HFONT) -> HWND {
    let (class, text) = (wide(class), wide(text));
    // SAFETY: both strings are NUL-terminated and outlive the call; a child's menu parameter is its identifier.
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class.as_ptr(),
            text.as_ptr(),
            style | WS_CHILD | WS_VISIBLE,
            0,
            0,
            0,
            0,
            parent,
            id as usize as _,
            instance(),
            null(),
        )
    };
    send(hwnd, WM_SETFONT, font as usize, 1);
    hwnd
}

fn label(parent: HWND, text: &str, font: HFONT, id: i32) -> HWND {
    control(parent, "STATIC", text, SS_NOPREFIX | SS_EDITCONTROL, 0, id, font)
}

/// The text of a button: an ampersand would otherwise underline the next letter.
fn plain(text: &str) -> String {
    text.replace('&', "&&")
}

fn measure(hwnd: HWND, font: HFONT, text: &str, width: i32, flags: u32) -> (i32, i32) {
    let text = wide(if text.is_empty() { " " } else { text });
    let mut rc = RECT { left: 0, top: 0, right: width.max(1), bottom: 0 };
    // SAFETY: the device context is released again, the font put back, and the text is NUL-terminated.
    unsafe {
        let hdc = GetDC(hwnd);
        let old = SelectObject(hdc, font);
        DrawTextW(hdc, text.as_ptr(), -1, &mut rc, DT_CALCRECT | DT_NOPREFIX | flags);
        SelectObject(hdc, old);
        ReleaseDC(hwnd, hdc);
    }
    (rc.right, rc.bottom)
}

/// How tall this text is when wrapped to this width.
fn text_height(hwnd: HWND, font: HFONT, text: &str, width: i32) -> i32 {
    measure(hwnd, font, text, width, DT_WORDBREAK | DT_EDITCONTROL).1
}

fn text_width(hwnd: HWND, font: HFONT, text: &str) -> i32 {
    measure(hwnd, font, text, 10_000, DT_SINGLELINE).0
}

#[derive(Clone, Copy)]
struct Fonts {
    normal: HFONT,
    bold: HFONT,
    title: HFONT,
}

impl Fonts {
    /// The font of message boxes at this resolution, and heavier and larger ones made from it.
    fn new(dpi: u32) -> Fonts {
        // SAFETY: the structure is plain data of the size passed; a font handle is plain too.
        unsafe {
            let mut metrics: NONCLIENTMETRICSW = zeroed();
            metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            let mut base: LOGFONTW = zeroed();
            if SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, metrics.cbSize, &mut metrics as *mut _ as *mut c_void, 0, dpi) != 0 {
                base = metrics.lfMessageFont;
            } else {
                base.lfHeight = -(12 * dpi as i32 / 96);
                for (slot, unit) in base.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
                    *slot = unit;
                }
            }
            let make = |times: i32, over: i32, weight: i32| {
                let mut font = base;
                font.lfHeight = base.lfHeight * times / over;
                font.lfWeight = weight;
                CreateFontIndirectW(&font)
            };
            Fonts { normal: make(1, 1, 400), bold: make(1, 1, 700), title: make(5, 3, 600) }
        }
    }

    fn free(self) {
        for font in [self.normal, self.bold, self.title] {
            // SAFETY: the fonts were made by CreateFontIndirectW and are no longer used.
            unsafe { DeleteObject(font) };
        }
    }
}

/// The controls of one item: the second is the value of a row.
#[derive(Clone, Copy)]
struct Kid {
    first: HWND,
    second: HWND,
}

/// A panel that shows a list of items and scrolls it.
struct Panel {
    hwnd: HWND,
    items: RefCell<Vec<Item>>,
    kids: RefCell<Vec<Kid>>,
    /// How tall the content is, and how far it is scrolled.
    total: Cell<i32>,
    scroll: Cell<i32>,
    laying: Cell<bool>,
    again: Cell<bool>,
}

impl Panel {
    fn new(parent: HWND, visible: bool) -> Rc<Panel> {
        let class = wide(PANEL_CLASS);
        let style = WS_CHILD | WS_CLIPCHILDREN | WS_VSCROLL | if visible { WS_VISIBLE } else { 0 };
        // SAFETY: the class is registered and its name NUL-terminated.
        let hwnd = unsafe {
            CreateWindowExW(WS_EX_CONTROLPARENT, class.as_ptr(), null(), style, 0, 0, 0, 0, parent, null_mut(), instance(), null())
        };
        Rc::new(Panel {
            hwnd,
            items: RefCell::default(),
            kids: RefCell::default(),
            total: Cell::new(0),
            scroll: Cell::new(0),
            laying: Cell::new(false),
            again: Cell::new(false),
        })
    }

    /// Replaces the controls with those of these items.
    fn fill(&self, win: &Win, items: &[Item]) {
        let fonts = win.fonts.get();
        // SAFETY: plain calls on windows of this thread.
        let focused = unsafe {
            let focus = GetFocus();
            if !focus.is_null() && IsChild(self.hwnd, focus) != 0 {
                GetDlgCtrlID(focus)
            } else {
                0
            }
        };
        send(self.hwnd, WM_SETREDRAW, 0, 0);
        let old = std::mem::take(&mut *self.kids.borrow_mut());
        for kid in old {
            for hwnd in [kid.first, kid.second] {
                if !hwnd.is_null() {
                    // SAFETY: the control was made by this panel and is not used again.
                    unsafe { DestroyWindow(hwnd) };
                }
            }
        }
        let mut kids = Vec::with_capacity(items.len());
        // the radio group the last control was part of
        let mut group = None;
        for item in items {
            let mut kid = Kid { first: null_mut(), second: null_mut() };
            let mut able = true;
            match item {
                Item::Title(text) => kid.first = label(self.hwnd, text, fonts.title, 0),
                Item::Heading(text) => kid.first = label(self.hwnd, text, fonts.bold, 0),
                Item::Text(text) | Item::Status(text, _) => kid.first = label(self.hwnd, text, fonts.normal, 0),
                Item::Note(id, text) => kid.first = label(self.hwnd, text, fonts.normal, if *id == 0 { 0 } else { ID_BASE + *id as i32 }),
                Item::Row(name, value, _) => {
                    kid.first = label(self.hwnd, name, fonts.normal, 0);
                    kid.second = label(self.hwnd, value, fonts.normal, 0);
                }
                Item::Radio { id, group: of, label, checked, enabled } => {
                    let first = if group == Some(*of) { 0 } else { WS_GROUP };
                    let stop = if *checked { WS_TABSTOP } else { 0 };
                    kid.first = control(
                        self.hwnd,
                        "BUTTON",
                        &plain(label),
                        BS_AUTORADIOBUTTON | BS_MULTILINE | BS_TOP | BS_NOTIFY | first | stop,
                        0,
                        ID_BASE + *id as i32,
                        fonts.normal,
                    );
                    send(kid.first, BM_SETCHECK, *checked as usize, 0);
                    able = *enabled;
                }
                Item::Check { id, label, checked, enabled } => {
                    kid.first = control(
                        self.hwnd,
                        "BUTTON",
                        &plain(label),
                        BS_AUTOCHECKBOX | BS_MULTILINE | BS_TOP | BS_NOTIFY | WS_GROUP | WS_TABSTOP,
                        0,
                        ID_BASE + *id as i32,
                        fonts.normal,
                    );
                    send(kid.first, BM_SETCHECK, *checked as usize, 0);
                    able = *enabled;
                }
                Item::Entry { id, text, number, enabled } => {
                    let style = ES_AUTOHSCROLL | WS_GROUP | WS_TABSTOP | if *number { ES_NUMBER } else { 0 };
                    kid.first = control(self.hwnd, "EDIT", text, style, WS_EX_CLIENTEDGE, ID_BASE + *id as i32, fonts.normal);
                    able = *enabled;
                }
                Item::Button { id, label, enabled } => {
                    kid.first = control(
                        self.hwnd,
                        "BUTTON",
                        &plain(label),
                        BS_NOTIFY | WS_GROUP | WS_TABSTOP,
                        0,
                        ID_BASE + *id as i32,
                        fonts.normal,
                    );
                    able = *enabled;
                }
                Item::Link { id, title, note, enabled } => {
                    kid.first = control(
                        self.hwnd,
                        "BUTTON",
                        &plain(title),
                        BS_COMMANDLINK | BS_NOTIFY | WS_GROUP | WS_TABSTOP,
                        0,
                        ID_BASE + *id as i32,
                        fonts.normal,
                    );
                    let note = wide(note);
                    send(kid.first, BCM_SETNOTE, 0, note.as_ptr() as isize);
                    able = *enabled;
                }
                Item::Space => {}
            }
            match item {
                Item::Radio { group: of, .. } => group = Some(*of),
                Item::Note(..) | Item::Text(_) => {}
                _ => group = None,
            }
            if !able {
                // SAFETY: EnableWindow accepts any window handle.
                unsafe { EnableWindow(kid.first, 0) };
            }
            kids.push(kid);
        }
        *self.kids.borrow_mut() = kids;
        *self.items.borrow_mut() = items.to_vec();
        self.layout(win);
        send(self.hwnd, WM_SETREDRAW, 1, 0);
        // SAFETY: plain calls on windows of this thread.
        unsafe {
            RedrawWindow(self.hwnd, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN);
            if focused != 0 {
                let again = GetDlgItem(self.hwnd, focused);
                if !again.is_null() && IsWindowEnabled(again) != 0 {
                    SetFocus(again);
                }
            }
        }
    }

    /// Puts the controls where they belong for the width of the panel.
    fn layout(&self, win: &Win) {
        if self.laying.replace(true) {
            // the scroll bar came or went while placing: once more when done
            self.again.set(true);
            return;
        }
        for _ in 0..3 {
            self.again.set(false);
            self.arrange(win);
            if !self.again.get() {
                break;
            }
        }
        self.laying.set(false);
    }

    fn arrange(&self, win: &Win) {
        let s = |dip: i32| win.px(dip);
        let fonts = win.fonts.get();
        let rc = client(self.hwnd);
        let left = s(24);
        let width = (rc.right - 2 * left).clamp(s(160), s(760));
        let top = -self.scroll.get();
        let (items, kids) = (self.items.borrow(), self.kids.borrow());
        let tall = |font: HFONT, text: &str, width: i32| text_height(self.hwnd, font, text, width);
        let mut y = s(18);
        for (i, (item, kid)) in items.iter().zip(kids.iter()).enumerate() {
            match item {
                Item::Title(text) => {
                    let h = tall(fonts.title, text, width);
                    place(kid.first, left, top + y, width, h);
                    y += h + s(8);
                }
                Item::Heading(text) => {
                    if i > 0 {
                        y += s(12);
                    }
                    let h = tall(fonts.bold, text, width);
                    place(kid.first, left, top + y, width, h);
                    y += h + s(6);
                }
                Item::Text(text) | Item::Status(text, _) => {
                    let h = tall(fonts.normal, text, width);
                    place(kid.first, left, top + y, width, h);
                    y += h + s(6);
                }
                Item::Note(id, text) => {
                    // a note that is filled in later keeps room for one line
                    let h = if text.is_empty() && *id == 0 { 0 } else { tall(fonts.normal, text, width) };
                    place(kid.first, left, top + y, width, h);
                    y += if h > 0 { h + s(6) } else { 0 };
                }
                Item::Row(name, value, _) => {
                    let name_width = s(200).min(width / 3);
                    let value_width = width - name_width - s(12);
                    let h = tall(fonts.normal, name, name_width).max(tall(fonts.normal, value, value_width));
                    place(kid.first, left, top + y, name_width, h);
                    place(kid.second, left + name_width + s(12), top + y, value_width, h);
                    y += h + s(6);
                }
                Item::Radio { label, .. } | Item::Check { label, .. } => {
                    let h = measure(self.hwnd, fonts.normal, label, width - s(24), DT_WORDBREAK).1.max(s(18)) + s(2);
                    place(kid.first, left, top + y, width, h);
                    y += h + s(4);
                }
                Item::Entry { number, .. } => {
                    let w = if *number { s(120) } else { s(360).min(width) };
                    place(kid.first, left, top + y, w, s(24));
                    y += s(24) + s(8);
                }
                Item::Button { label, .. } => {
                    let w = (text_width(self.hwnd, fonts.normal, label) + s(36)).clamp(s(110), width);
                    place(kid.first, left, top + y, w, s(30));
                    y += s(30) + s(8);
                }
                Item::Link { .. } => {
                    let w = width.min(s(640));
                    let mut size = SIZE { cx: w, cy: 0 };
                    send(kid.first, BCM_GETIDEALSIZE, 0, &mut size as *mut SIZE as isize);
                    let h = if size.cy > 0 { size.cy } else { s(56) };
                    place(kid.first, left, top + y, w, h);
                    y += h + s(2);
                }
                Item::Space => y += s(12),
            }
        }
        drop((items, kids));
        let total = y + s(18);
        self.total.set(total);
        let most = (total - rc.bottom).max(0);
        if self.scroll.get() > most {
            self.scroll.set(most);
            self.again.set(true);
        }
        let info = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: total - 1,
            nPage: rc.bottom.max(0) as u32,
            nPos: self.scroll.get(),
            nTrackPos: 0,
        };
        // SAFETY: the structure is complete and of the size it says.
        unsafe { SetScrollInfo(self.hwnd, SB_VERT, &info, 1) };
    }

    fn scroll_to(&self, wanted: i32) {
        let most = (self.total.get() - client(self.hwnd).bottom).max(0);
        let (old, new) = (self.scroll.get(), wanted.clamp(0, most));
        if new == old {
            return;
        }
        self.scroll.set(new);
        let info =
            SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_POS, nMin: 0, nMax: 0, nPage: 0, nPos: new, nTrackPos: 0 };
        // SAFETY: plain calls on a window of this thread; null rectangles mean the whole client area.
        unsafe {
            ScrollWindowEx(self.hwnd, 0, old - new, null(), null(), null_mut(), null_mut(), SW_SCROLLCHILDREN | SW_INVALIDATE | SW_ERASE);
            SetScrollInfo(self.hwnd, SB_VERT, &info, 1);
            UpdateWindow(self.hwnd);
        }
    }

    fn on_scroll_bar(&self, win: &Win, code: u32) {
        let page = client(self.hwnd).bottom;
        let now = self.scroll.get();
        let wanted = match code {
            0 => now - win.px(40),
            1 => now + win.px(40),
            2 => now - page * 9 / 10,
            3 => now + page * 9 / 10,
            4 | 5 => {
                let mut info = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_TRACKPOS,
                    nMin: 0,
                    nMax: 0,
                    nPage: 0,
                    nPos: 0,
                    nTrackPos: 0,
                };
                // SAFETY: the structure is complete and of the size it says.
                unsafe { GetScrollInfo(self.hwnd, SB_VERT, &mut info) };
                info.nTrackPos
            }
            6 => 0,
            7 => i32::MAX,
            _ => now,
        };
        self.scroll_to(wanted);
    }

    /// Scrolls so that this control, which got the keyboard, is in view.
    fn reveal(&self, win: &Win, child: HWND) {
        let (mut mine, mut its) = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, RECT { left: 0, top: 0, right: 0, bottom: 0 });
        // SAFETY: both are valid RECTs to fill in.
        unsafe {
            GetWindowRect(self.hwnd, &mut mine);
            GetWindowRect(child, &mut its);
        }
        let (top, bottom, page) = (its.top - mine.top, its.bottom - mine.top, mine.bottom - mine.top);
        if top < 0 {
            self.scroll_to(self.scroll.get() + top - win.px(12));
        } else if bottom > page {
            self.scroll_to(self.scroll.get() + (bottom - page).min(top) + win.px(12));
        }
    }

    /// The colour of the text of this control, when it is not the usual one.
    fn color(&self, child: HWND) -> Option<u32> {
        let (items, kids) = (self.items.try_borrow().ok()?, self.kids.try_borrow().ok()?);
        let at = kids.iter().position(|k| k.first == child || k.second == child)?;
        let tone = |tone: &Tone| match tone {
            Tone::Good => Some(GREEN),
            Tone::Bad => Some(RED),
            Tone::Plain => None,
        };
        match items.get(at)? {
            // SAFETY: takes an index and returns a colour.
            Item::Note(..) => Some(unsafe { GetSysColor(COLOR_GRAYTEXT) }),
            Item::Status(_, of) => tone(of),
            Item::Row(_, _, of) if kids[at].second == child => tone(of),
            _ => None,
        }
    }

    fn has_link(&self, id: u32) -> bool {
        self.items.borrow().iter().any(|item| matches!(item, Item::Link { id: of, .. } if *of == id))
    }
}

/// The window of a question.
struct Asking {
    hwnd: HWND,
    panel: Rc<Panel>,
    /// (id, control)
    buttons: Vec<(u32, HWND)>,
    default: Option<u32>,
}

struct Win {
    main: HWND,
    brand: HWND,
    sub: HWND,
    phone: HWND,
    tabs: [HWND; 4],
    footer: HWND,
    /// Install, tools and settings.
    pages: [Rc<Panel>; 3],
    task: HWND,
    task_title: HWND,
    details: HWND,
    stop: HWND,
    back: HWND,
    bar_label: HWND,
    bar_percent: HWND,
    bar: HWND,
    status: HWND,
    log: HWND,
    log_empty: Cell<bool>,
    marquee: Cell<bool>,
    asking: RefCell<Option<Rc<Asking>>>,
    fonts: Cell<Fonts>,
    dpi: Cell<u32>,
    page: Cell<Page>,
    /// The control that had the keyboard when another program came to the front.
    focus: Cell<HWND>,
    front: RefCell<Front>,
    later: RefCell<VecDeque<UiEvent>>,
}

thread_local! {
    static WIN: RefCell<Option<Rc<Win>>> = const { RefCell::new(None) };
}

fn win() -> Option<Rc<Win>> {
    WIN.with(|w| w.borrow().clone())
}

/// Hands an event to the model; one that arrives while the model is at work waits its turn.
fn dispatch(win: &Rc<Win>, event: UiEvent) {
    match win.front.try_borrow_mut() {
        Ok(mut front) => front.handle(&**win, event),
        Err(_) => {
            win.later.borrow_mut().push_back(event);
            // SAFETY: PostMessageW accepts any window handle.
            unsafe { PostMessageW(win.main, WM_LATER, 0, 0) };
        }
    }
}

const MAIN_CLASS: &str = "BanditInstallerWindow";
const PANEL_CLASS: &str = "BanditInstallerPanel";
const ASK_CLASS: &str = "BanditInstallerQuestion";

type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

fn register(name: &str, procedure: Proc, background: i32) {
    let name = wide(name);
    // SAFETY: the structure is complete, the name outlives the call, and the procedure has the right signature.
    unsafe {
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.lpfnWndProc = Some(procedure);
        class.hInstance = instance();
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        class.hbrBackground = GetSysColorBrush(background);
        class.lpszClassName = name.as_ptr();
        RegisterClassExW(&class);
    }
}

impl Win {
    fn px(&self, dip: i32) -> i32 {
        dip * self.dpi.get() as i32 / 96
    }

    fn panel(&self, hwnd: HWND) -> Option<Rc<Panel>> {
        if let Some(page) = self.pages.iter().find(|p| p.hwnd == hwnd) {
            return Some(page.clone());
        }
        self.asking.try_borrow().ok()?.as_ref().filter(|a| a.panel.hwnd == hwnd).map(|a| a.panel.clone())
    }

    fn build(main: HWND, front: Front) -> Rc<Win> {
        // SAFETY: takes a window handle and returns a number.
        let dpi = unsafe { GetDpiForWindow(main) }.max(96);
        let fonts = Fonts::new(dpi);
        let brand = label(main, "", fonts.title, 0);
        let sub = label(main, "", fonts.normal, 0);
        let phone = control(main, "BUTTON", "", BS_MULTILINE | BS_LEFT | WS_TABSTOP | WS_GROUP, 0, ID_PHONE, fonts.normal);
        // check boxes that look like buttons, set by hand: a radio button presses itself
        // whenever the keyboard comes to it, which would change the page behind the person's back
        let tab = |i: usize| {
            control(main, "BUTTON", "", BS_CHECKBOX | BS_PUSHLIKE | BS_LEFT | WS_TABSTOP | WS_GROUP, 0, ID_TAB + i as i32, fonts.normal)
        };
        let tabs = [tab(0), tab(1), tab(2), tab(3)];
        let footer = label(main, "", fonts.normal, 0);
        let pages = [Panel::new(main, true), Panel::new(main, false), Panel::new(main, false)];

        let class = wide(PANEL_CLASS);
        // SAFETY: the class is registered and its name NUL-terminated.
        let task = unsafe {
            CreateWindowExW(
                WS_EX_CONTROLPARENT,
                class.as_ptr(),
                null(),
                WS_CHILD | WS_CLIPCHILDREN,
                0,
                0,
                0,
                0,
                main,
                null_mut(),
                instance(),
                null(),
            )
        };
        let task_title = label(task, "", fonts.title, 0);
        let details = control(task, "BUTTON", "", BS_AUTOCHECKBOX | BS_PUSHLIKE | WS_TABSTOP | WS_GROUP, 0, ID_DETAILS, fonts.normal);
        let stop = control(task, "BUTTON", "", WS_TABSTOP | WS_GROUP, 0, ID_STOP, fonts.normal);
        let back = control(task, "BUTTON", "", WS_TABSTOP | WS_GROUP, 0, ID_BACK, fonts.normal);
        let bar_label = label(task, "", fonts.normal, 0);
        let bar_percent = control(task, "STATIC", "", SS_NOPREFIX | SS_RIGHT, 0, 0, fonts.normal);
        let bar = control(task, "msctls_progress32", "", 0, 0, 0, fonts.normal);
        send(bar, PBM_SETRANGE32, 0, 1000);
        let status = label(task, "", fonts.normal, 0);
        // the log is a rich edit control, for the colours; a plain one where that is missing
        // SAFETY: the name is NUL-terminated.
        let rich = !unsafe { LoadLibraryW(wide("Msftedit.dll").as_ptr()) }.is_null();
        let log_style = ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | WS_VSCROLL | WS_TABSTOP | WS_GROUP;
        let log = control(task, if rich { "RICHEDIT50W" } else { "EDIT" }, "", log_style, WS_EX_STATICEDGE, 0, fonts.normal);
        send(log, EM_EXLIMITTEXT, 0, 32 << 20);
        show(back, false);

        Rc::new(Win {
            main,
            brand,
            sub,
            phone,
            tabs,
            footer,
            pages,
            task,
            task_title,
            details,
            stop,
            back,
            bar_label,
            bar_percent,
            bar,
            status,
            log,
            log_empty: Cell::new(true),
            marquee: Cell::new(false),
            asking: RefCell::new(None),
            fonts: Cell::new(fonts),
            dpi: Cell::new(dpi),
            page: Cell::new(Page::Install),
            focus: Cell::new(null_mut()),
            front: RefCell::new(front),
            later: RefCell::default(),
        })
    }

    /// Places the side bar and the panels for the size of the window.
    fn layout(&self) {
        let s = |dip: i32| self.px(dip);
        let fonts = self.fonts.get();
        let rc = client(self.main);
        let (side, left) = (s(250), s(16));
        let width = side - 2 * left;
        let mut y = s(18);
        let h = text_height(self.main, fonts.title, &get_text(self.brand), width);
        place(self.brand, left, y, width, h);
        y += h + s(2);
        let h = text_height(self.main, fonts.normal, &get_text(self.sub), width);
        place(self.sub, left, y, width, h);
        y += h + s(16);
        let h = measure(self.main, fonts.normal, &get_text(self.phone), width - s(24), DT_WORDBREAK).1 + s(20);
        place(self.phone, left, y, width, h);
        y += h + s(18);
        for tab in self.tabs {
            // SAFETY: takes a window handle and returns a number.
            if unsafe { GetWindowLongW(tab, GWL_STYLE) } as u32 & WS_VISIBLE != 0 {
                place(tab, left, y, width, s(34));
                y += s(34) + s(4);
            }
        }
        let h = text_height(self.main, fonts.normal, &get_text(self.footer), width);
        place(self.footer, left, rc.bottom - h - s(12), width, h);

        for panel in &self.pages {
            place(panel.hwnd, side, 0, rc.right - side, rc.bottom);
        }
        place(self.task, side, 0, rc.right - side, rc.bottom);
        self.layout_task();
    }

    fn layout_task(&self) {
        let s = |dip: i32| self.px(dip);
        let rc = client(self.task);
        let left = s(24);
        let width = rc.right - 2 * left;
        let (button, gap) = (s(110), s(8));
        let mut y = s(18);
        place(self.task_title, left, y, width - 2 * (button + gap), s(36));
        place(self.details, left + width - 2 * button - gap, y + s(2), button, s(30));
        place(self.stop, left + width - button, y + s(2), button, s(30));
        place(self.back, left + width - button, y + s(2), button, s(30));
        y += s(48);
        place(self.bar_label, left, y, width - s(70), s(18));
        place(self.bar_percent, left + width - s(60), y, s(60), s(18));
        y += s(22);
        place(self.bar, left, y, width, s(8));
        y += s(16);
        place(self.status, left, y, width, s(18));
        y += s(26);
        place(self.log, left, y, width, rc.bottom - y - s(20));
    }

    /// New fonts for another resolution, on every control.
    fn rescale(&self, dpi: u32) {
        let old = self.fonts.replace(Fonts::new(dpi));
        self.dpi.set(dpi);
        let fonts = self.fonts.get();
        for hwnd in [self.brand, self.task_title] {
            send(hwnd, WM_SETFONT, fonts.title as usize, 1);
        }
        let normal = [
            self.sub,
            self.phone,
            self.footer,
            self.details,
            self.stop,
            self.back,
            self.bar_label,
            self.bar_percent,
            self.status,
            self.log,
        ];
        for hwnd in normal.into_iter().chain(self.tabs) {
            send(hwnd, WM_SETFONT, fonts.normal as usize, 1);
        }
        for panel in &self.pages {
            let items = panel.items.borrow().clone();
            panel.fill(self, &items);
        }
        if let Some(asking) = self.asking.borrow().clone() {
            let items = asking.panel.items.borrow().clone();
            asking.panel.fill(self, &items);
            for (_, button) in &asking.buttons {
                send(*button, WM_SETFONT, fonts.normal as usize, 1);
            }
        }
        old.free();
    }

    fn append(&self, line: &LogLine) {
        /// CHARFORMATW of richedit.h: only colour and weight are used.
        #[repr(C)]
        struct CharFormat {
            size: u32,
            mask: u32,
            effects: u32,
            height: i32,
            offset: i32,
            color: u32,
            charset: u8,
            pitch: u8,
            face: [u16; 32],
        }
        const CFM_BOLD: u32 = 1;
        const CFM_COLOR: u32 = 0x4000_0000;
        const SCF_SELECTION: usize = 1;
        // SAFETY: takes an index and returns a colour.
        let (text, grey) = unsafe { (GetSysColor(COLOR_WINDOWTEXT), GetSysColor(COLOR_GRAYTEXT)) };
        let (color, bold) = match line.kind {
            LineKind::Step | LineKind::BlockTitle => (text, true),
            LineKind::Ok => (GREEN, false),
            LineKind::Warn => (AMBER, false),
            LineKind::Error => (RED, false),
            LineKind::Detail => (grey, false),
            LineKind::Info | LineKind::Block => (text, false),
        };
        // a step starts a new part of the log
        let gap = if line.kind == LineKind::Step && !self.log_empty.get() { "\r\n" } else { "" };
        let shown = wide(&format!("{gap}{}\r\n", line.shown().replace('\n', "\r\n")));
        let format = CharFormat {
            size: size_of::<CharFormat>() as u32,
            mask: CFM_BOLD | CFM_COLOR,
            effects: bold as u32,
            height: 0,
            offset: 0,
            color,
            charset: 0,
            pitch: 0,
            face: [0; 32],
        };
        // past the end means at the end
        send(self.log, EM_SETSEL, i32::MAX as usize, i32::MAX as isize);
        send(self.log, EM_SETCHARFORMAT, SCF_SELECTION, &format as *const CharFormat as isize);
        send(self.log, EM_REPLACESEL, 0, shown.as_ptr() as isize);
        self.log_empty.set(false);
    }

    /// Opens the window of a question over the main one.
    fn ask(&self, dialog: &Dialog) {
        let s = |dip: i32| self.px(dip);
        let fonts = self.fonts.get();
        let (class, title) = (wide(ASK_CLASS), wide(&dialog.title));
        let (style, ex_style) = (WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT);
        // SAFETY: the class is registered; both strings are NUL-terminated and outlive the call.
        let hwnd = unsafe {
            CreateWindowExW(ex_style, class.as_ptr(), title.as_ptr(), style, 0, 0, 0, 0, self.main, null_mut(), instance(), null())
        };
        let panel = Panel::new(hwnd, true);
        let mut buttons = Vec::new();
        for b in &dialog.buttons {
            let style = WS_TABSTOP | WS_GROUP | if b.default { BS_DEFPUSHBUTTON } else { 0 };
            let button = control(hwnd, "BUTTON", &plain(&b.label), style, 0, ID_BASE + b.id as i32, fonts.normal);
            // SAFETY: EnableWindow accepts any window handle.
            unsafe { EnableWindow(button, b.enabled as i32) };
            buttons.push((b.id, button));
        }
        let default = dialog.buttons.iter().find(|b| b.default).map(|b| b.id);
        let asking = Rc::new(Asking { hwnd, panel: panel.clone(), buttons, default });
        *self.asking.borrow_mut() = Some(asking.clone());

        // as tall as what it holds, up to most of the main window; then it scrolls
        let width = s(560);
        place(panel.hwnd, 0, 0, width, 30_000);
        panel.fill(self, &dialog.items);
        let mut over = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a valid RECT to fill in.
        unsafe { GetWindowRect(self.main, &mut over) };
        let most = (over.bottom - over.top - s(140)).max(s(260));
        let tall = panel.total.get().min(most);
        let strip = s(56);
        place(panel.hwnd, 0, 0, width, tall);
        let mut x = width - s(16);
        for (b, (_, button)) in dialog.buttons.iter().zip(&asking.buttons).rev() {
            let w = (text_width(hwnd, fonts.normal, &b.label) + s(32)).max(s(92));
            x -= w;
            place(*button, x, tall + (strip - s(28)) / 2, w, s(28));
            x -= s(8);
        }
        let mut frame = RECT { left: 0, top: 0, right: width, bottom: tall + strip };
        // SAFETY: plain calls on windows of this thread; the RECT is valid.
        unsafe {
            AdjustWindowRectExForDpi(&mut frame, style, 0, ex_style, self.dpi.get());
            let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
            let x = over.left + (over.right - over.left - w) / 2;
            let y = over.top + (over.bottom - over.top - h) / 2;
            SetWindowPos(hwnd, null_mut(), x, y.max(over.top), w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            EnableWindow(self.main, 0);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            let entry = dialog.focus.map(|id| GetDlgItem(panel.hwnd, ID_BASE + id as i32)).filter(|h| !h.is_null());
            let button = asking.buttons.iter().map(|(_, b)| *b).find(|b| IsWindowEnabled(*b) != 0);
            let first = panel
                .kids
                .borrow()
                .iter()
                .map(|k| k.first)
                .find(|k| !k.is_null() && GetWindowLongW(*k, GWL_STYLE) as u32 & WS_TABSTOP != 0);
            if let Some(target) = entry.or(button).or(first) {
                SetFocus(target);
            }
        }
    }
}

impl View for Win {
    fn set_title(&self, title: &str) {
        set_text(self.main, title);
    }

    fn set_nav(&self, nav: &Nav) {
        set_text(self.brand, &nav.brand);
        set_text(self.sub, &nav.sub);
        set_text(self.phone, &plain(&nav.phone));
        set_text(self.footer, &nav.footer);
        for ((_, label, shown), tab) in nav.tabs.iter().zip(self.tabs) {
            set_text(tab, &format!("  {}", plain(label)));
            show(tab, *shown);
        }
        self.layout();
    }

    fn show_page(&self, page: Page) {
        self.page.set(page);
        for (of, tab) in PAGES.iter().zip(self.tabs) {
            send(tab, BM_SETCHECK, (*of == page) as usize, 0);
        }
        for (of, panel) in [Page::Install, Page::Tools, Page::Settings].iter().zip(&self.pages) {
            show(panel.hwnd, *of == page);
        }
        show(self.task, page == Page::Task);
        // the keyboard does not stay with a control of the page that went away
        // SAFETY: plain calls on windows of this thread.
        unsafe {
            let focus = GetFocus();
            if self.asking.borrow().is_none() && (focus.is_null() || IsWindowVisible(focus) == 0) {
                SetFocus(self.tabs[PAGES.iter().position(|p| *p == page).unwrap_or(0)]);
            }
        }
    }

    fn set_items(&self, page: Page, items: &[Item]) {
        let index = match page {
            Page::Install => 0,
            Page::Tools => 1,
            Page::Settings => 2,
            Page::Task => return,
        };
        self.pages[index].fill(self, items);
    }

    fn set_task(&self, head: &TaskHead) {
        set_text(self.task_title, &head.title);
        set_text(self.details, &plain(&head.details_label));
        send(self.details, BM_SETCHECK, head.details as usize, 0);
        set_text(self.stop, &plain(&head.stop_label));
        set_text(self.back, &plain(&head.back_label));
        // SAFETY: plain calls on windows of this thread.
        let focused = unsafe { GetFocus() };
        show(self.stop, head.running);
        show(self.back, !head.running);
        if focused == self.stop && !head.running {
            // SAFETY: as above.
            unsafe { SetFocus(self.back) };
        }
    }

    fn log_reset(&self, lines: &[LogLine]) {
        send(self.log, WM_SETREDRAW, 0, 0);
        // SAFETY: the empty text is NUL-terminated.
        unsafe { SetWindowTextW(self.log, wide("").as_ptr()) };
        self.log_empty.set(true);
        for line in lines {
            self.append(line);
        }
        send(self.log, WM_SETREDRAW, 1, 0);
        // SAFETY: plain call on a window of this thread.
        unsafe { RedrawWindow(self.log, null(), null_mut(), RDW_ERASE | RDW_INVALIDATE) };
        send(self.log, WM_VSCROLL, 7, 0);
    }

    fn log_append(&self, lines: &[LogLine]) {
        for line in lines {
            self.append(line);
        }
        send(self.log, WM_VSCROLL, 7, 0);
    }

    fn set_progress(&self, bar: &Bar) {
        let (label, percent, moving) = match bar {
            Bar::Hidden => ("", "", false),
            Bar::Busy(label) => (label.as_str(), "", true),
            Bar::Part(label, _, percent) => (label.as_str(), percent.as_str(), false),
        };
        set_text(self.bar_label, label);
        set_text(self.bar_percent, percent);
        if moving != self.marquee.replace(moving) {
            // SAFETY: plain calls on a window of this thread.
            unsafe {
                let style = GetWindowLongW(self.bar, GWL_STYLE) as u32;
                SetWindowLongW(self.bar, GWL_STYLE, (if moving { style | PBS_MARQUEE } else { style & !PBS_MARQUEE }) as i32);
            }
            send(self.bar, PBM_SETMARQUEE, moving as usize, 0);
        }
        if let Bar::Part(_, part, _) = bar {
            send(self.bar, PBM_SETPOS, (part * 1000.0) as usize, 0);
        }
        show(self.bar, *bar != Bar::Hidden);
    }

    fn set_status(&self, text: &str) {
        set_text(self.status, text);
    }

    fn open_dialog(&self, dialog: &Dialog) {
        self.close_dialog();
        self.ask(dialog);
    }

    fn close_dialog(&self) {
        let Some(asking) = self.asking.borrow_mut().take() else { return };
        // SAFETY: plain calls on windows of this thread. The main window takes input again
        // before the question goes, so that no other program comes to the front.
        unsafe {
            EnableWindow(self.main, 1);
            if GetActiveWindow() == asking.hwnd {
                SetActiveWindow(self.main);
            }
            DestroyWindow(asking.hwnd);
        }
    }

    fn dialog_text(&self, id: u32) -> String {
        let Some(asking) = self.asking.borrow().clone() else { return String::new() };
        // SAFETY: takes a window handle and an identifier.
        get_text(unsafe { GetDlgItem(asking.panel.hwnd, ID_BASE + id as i32) })
    }

    fn dialog_checked(&self, id: u32) -> bool {
        let Some(asking) = self.asking.borrow().clone() else { return false };
        // SAFETY: takes a window handle and an identifier.
        send(unsafe { GetDlgItem(asking.panel.hwnd, ID_BASE + id as i32) }, BM_GETCHECK, 0, 0) == 1
    }

    fn dialog_enable_button(&self, id: u32, enabled: bool) {
        let Some(asking) = self.asking.borrow().clone() else { return };
        if let Some((_, button)) = asking.buttons.iter().find(|(of, _)| *of == id) {
            // SAFETY: EnableWindow accepts any window handle.
            unsafe { EnableWindow(*button, enabled as i32) };
        }
    }

    fn dialog_set_note(&self, id: u32, text: &str) {
        let Some(asking) = self.asking.borrow().clone() else { return };
        // SAFETY: takes a window handle and an identifier.
        set_text(unsafe { GetDlgItem(asking.panel.hwnd, ID_BASE + id as i32) }, text);
        for item in asking.panel.items.borrow_mut().iter_mut() {
            if let Item::Note(of, shown) = item {
                if *of == id {
                    *shown = text.to_string();
                }
            }
        }
        asking.panel.layout(self);
    }

    fn quit(&self) {
        self.close_dialog();
        // SAFETY: plain call on a window of this thread.
        unsafe { DestroyWindow(self.main) };
    }
}

fn low(value: usize) -> u32 {
    (value & 0xffff) as u32
}

fn high(value: usize) -> u32 {
    ((value >> 16) & 0xffff) as u32
}

unsafe extern "system" fn main_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(win) = win() else { return DefWindowProcW(hwnd, message, wparam, lparam) };
    match message {
        WM_COMMAND => {
            let id = low(wparam) as i32;
            if high(wparam) == BN_CLICKED && lparam != 0 {
                let event = match id {
                    ID_PHONE => Some(UiEvent::PhoneCard),
                    ID_STOP => Some(UiEvent::Stop),
                    ID_BACK => Some(UiEvent::Back),
                    ID_DETAILS => Some(UiEvent::Details(send(win.details, BM_GETCHECK, 0, 0) == 1)),
                    _ if (ID_TAB..ID_TAB + 4).contains(&id) => Some(UiEvent::Nav(PAGES[(id - ID_TAB) as usize])),
                    _ if id >= ID_BASE => Some(UiEvent::Click((id - ID_BASE) as u32)),
                    _ => None,
                };
                if let Some(event) = event {
                    dispatch(&win, event);
                }
            }
            0
        }
        WM_TIMER => {
            dispatch(&win, UiEvent::Tick);
            0
        }
        WM_WAKE => {
            dispatch(&win, UiEvent::Wake);
            0
        }
        WM_LATER => {
            loop {
                let Some(event) = win.later.borrow_mut().pop_front() else { break };
                dispatch(&win, event);
                if win.front.try_borrow_mut().is_err() {
                    break;
                }
            }
            0
        }
        WM_SIZE => {
            win.layout();
            0
        }
        WM_GETMINMAXINFO => {
            let info = lparam as *mut MINMAXINFO;
            (*info).ptMinTrackSize.x = win.px(760);
            (*info).ptMinTrackSize.y = win.px(480);
            0
        }
        WM_DPICHANGED => {
            win.rescale(high(wparam));
            let rc = &*(lparam as *const RECT);
            SetWindowPos(hwnd, null_mut(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            win.layout();
            0
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let grey = lparam as HWND == win.sub || lparam as HWND == win.footer;
            SetTextColor(hdc, GetSysColor(if grey { COLOR_GRAYTEXT } else { COLOR_WINDOWTEXT }));
            SetBkColor(hdc, GetSysColor(COLOR_BTNFACE));
            GetSysColorBrush(COLOR_BTNFACE) as LRESULT
        }
        WM_ACTIVATE => {
            if low(wparam) == 0 {
                let focus = GetFocus();
                if !focus.is_null() && IsChild(hwnd, focus) != 0 {
                    win.focus.set(focus);
                }
            } else {
                let focus = win.focus.get();
                if IsWindow(focus) != 0 && IsWindowVisible(focus) != 0 && IsWindowEnabled(focus) != 0 {
                    SetFocus(focus);
                }
            }
            0
        }
        WM_CLOSE => {
            dispatch(&win, UiEvent::Close);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// The panels: they scroll their items, colour them and pass what happens in them on.
unsafe extern "system" fn panel_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_ERASEBKGND => {
            FillRect(wparam as HDC, &client(hwnd), GetSysColorBrush(COLOR_WINDOW));
            return 1;
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let (hdc, child) = (wparam as HDC, lparam as HWND);
            let special = win().and_then(|win| match win.panel(hwnd) {
                Some(panel) => panel.color(child),
                None => (child == win.status).then(|| GetSysColor(COLOR_GRAYTEXT)),
            });
            SetTextColor(hdc, special.unwrap_or_else(|| GetSysColor(COLOR_WINDOWTEXT)));
            SetBkColor(hdc, GetSysColor(COLOR_WINDOW));
            return GetSysColorBrush(COLOR_WINDOW) as LRESULT;
        }
        WM_COMMAND => {
            if matches!(high(wparam), BN_SETFOCUS | EN_SETFOCUS) {
                if let Some((win, panel)) = win().and_then(|win| win.panel(hwnd).map(|panel| (win, panel))) {
                    panel.reveal(&win, lparam as HWND);
                }
            }
            return SendMessageW(GetParent(hwnd), message, wparam, lparam);
        }
        WM_VSCROLL | WM_MOUSEWHEEL | WM_SIZE => {
            if let Some((win, panel)) = win().and_then(|win| win.panel(hwnd).map(|panel| (win, panel))) {
                match message {
                    WM_VSCROLL => panel.on_scroll_bar(&win, low(wparam)),
                    WM_MOUSEWHEEL => panel.scroll_to(panel.scroll.get() - (high(wparam) as u16 as i16 as i32) * win.px(72) / 120),
                    _ => panel.layout(&win),
                }
                return 0;
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

unsafe extern "system" fn ask_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(win) = win() else { return DefWindowProcW(hwnd, message, wparam, lparam) };
    let asking = win.asking.try_borrow().ok().and_then(|a| a.clone()).filter(|a| a.hwnd == hwnd);
    match message {
        WM_COMMAND => {
            let Some(asking) = asking else { return 0 };
            let (id, code) = (low(wparam) as i32, high(wparam));
            let event = if id == IDCANCEL {
                Some(UiEvent::DialogClose)
            } else if id < ID_BASE {
                None
            } else {
                let item = (id - ID_BASE) as u32;
                match code {
                    BN_CLICKED if asking.buttons.iter().any(|(of, _)| *of == item) => Some(UiEvent::DialogButton(item)),
                    BN_CLICKED if asking.panel.has_link(item) => Some(UiEvent::DialogClick(item)),
                    EN_CHANGE => Some(UiEvent::DialogChanged(item)),
                    _ => None,
                }
            };
            if let Some(event) = event {
                dispatch(&win, event);
            }
            0
        }
        // Enter presses the button this names
        DM_GETDEFID => match asking.and_then(|a| a.default) {
            Some(id) => (DC_HASDEFID << 16) | (ID_BASE as isize + id as isize),
            None => 0,
        },
        WM_DPICHANGED => {
            let rc = &*(lparam as *const RECT);
            SetWindowPos(hwnd, null_mut(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            0
        }
        WM_CLOSE => {
            dispatch(&win, UiEvent::DialogClose);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Says what went wrong when the window's thread fails: there is no terminal to print it to.
fn report_panics() {
    let window_thread = std::thread::current().id();
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        if std::thread::current().id() == window_thread {
            let (text, title) = (wide(&format!("{info}")), wide("lumia-installer"));
            // SAFETY: both strings are NUL-terminated and outlive the call.
            unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), 0x10) };
        }
    }));
}

/// Shows the window and runs it until it is closed.
pub fn run(front: Front) -> Result<i32, String> {
    // SAFETY: plain calls; the structures passed are complete and outlive the calls.
    unsafe {
        // a console of our own (double click) goes away; one shared with a terminal stays
        let mut sharing = [0u32; 2];
        if GetConsoleProcessList(sharing.as_mut_ptr(), 2) == 1 {
            FreeConsole();
        }
        // already said by the manifest: this is for a program built without it (-4: per monitor, v2)
        SetProcessDpiAwarenessContext(-4isize as _);
        InitCommonControlsEx(&INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: 0x4000 | 0x0020 });
    }
    report_panics();
    register(MAIN_CLASS, main_proc, COLOR_BTNFACE);
    register(PANEL_CLASS, panel_proc, COLOR_WINDOW);
    register(ASK_CLASS, ask_proc, COLOR_BTNFACE);

    let (class, title) = (wide(MAIN_CLASS), wide("Android Installer"));
    // SAFETY: the class is registered; both strings are NUL-terminated and outlive the call.
    let main = unsafe {
        CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            null_mut(),
            null_mut(),
            instance(),
            null(),
        )
    };
    if main.is_null() {
        return Err("cannot create the window".into());
    }
    let hub = front.hub();
    let win = Win::build(main, front);
    WIN.with(|w| *w.borrow_mut() = Some(win.clone()));
    let target = main as usize;
    hub.set_waker(Arc::new(move || {
        // SAFETY: PostMessageW may be called from any thread, also for a window that is gone.
        unsafe { PostMessageW(target as HWND, WM_WAKE, 0, 0) };
    }));

    // SAFETY: plain calls on windows of this thread; the message structure is valid.
    unsafe {
        SetWindowPos(main, null_mut(), 0, 0, win.px(1080), win.px(740), SWP_NOZORDER | SWP_NOMOVE | SWP_NOACTIVATE);
        dispatch(&win, UiEvent::Start);
        // the first call follows what started the program, which may ask for a hidden window
        ShowWindow(main, SW_SHOWNORMAL);
        if IsWindowVisible(main) == 0 {
            ShowWindow(main, SW_SHOWNORMAL);
        }
        SetForegroundWindow(main);
        SetFocus(win.tabs[PAGES.iter().position(|p| *p == win.page.get()).unwrap_or(0)]);
        SetTimer(main, 1, 1000, None);

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            let top = win.asking.borrow().as_ref().map(|a| a.hwnd).unwrap_or(main);
            if IsDialogMessageW(top, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        KillTimer(main, 1);
    }
    WIN.with(|w| *w.borrow_mut() = None);
    win.fonts.get().free();
    Ok(if crate::app::interrupted() { 130 } else { 0 })
}
