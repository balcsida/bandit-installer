//! The window on Linux and macOS: GTK 4, told what to show by [`Front`].
//!
//! GTK is not linked. It is loaded when the window is wanted, so the same program starts
//! on a system without GTK or without a desktop and works in the terminal there. A Mac has
//! no GTK of its own: there the window is for those who installed it (`brew install gtk4`).
//! Everything here runs on the thread that made the window, GTK's main loop; a task tells
//! it that there are events through an idle call, which may come from any thread.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Arc;

use super::{Bar, Dialog, Front, Item, LineKind, LogLine, Nav, Page, TaskHead, Tone, UiEvent, View};

/// Any object of GTK.
type W = *mut c_void;
type Flag = c_int;

/// The functions of GTK and GLib in use, looked up by name in the loaded library.
macro_rules! api {
    ($( fn $name:ident($($arg:ty),*) $(-> $ret:ty)?; )*) => {
        struct Api {
            $( $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?, )*
        }

        impl Api {
            /// # Safety
            /// `library` is a handle of dlopen() for GTK 4, whose functions have these signatures.
            unsafe fn load(library: *mut c_void) -> Result<Api, String> {
                Ok(Api {
                    $( $name: {
                        let found = libc::dlsym(library, concat!(stringify!($name), "\0").as_ptr() as *const c_char);
                        if found.is_null() {
                            return Err(format!("{} is missing", stringify!($name)));
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(found)
                    }, )*
                })
            }
        }
    };
}

api! {
    fn gtk_init_check() -> Flag;
    fn g_main_loop_new(W, Flag) -> W;
    fn g_main_loop_run(W);
    fn g_main_loop_quit(W);
    fn g_main_loop_unref(W);
    fn g_timeout_add(c_uint, *const c_void, *mut c_void) -> c_uint;
    fn g_idle_add(*const c_void, *mut c_void) -> c_uint;
    fn g_signal_connect_data(W, *const c_char, *const c_void, *mut c_void, *const c_void, c_uint) -> c_ulong;
    fn g_object_unref(W);
    fn g_object_set_property(W, *const c_char, *const Value);
    fn g_value_init(*mut Value, usize) -> *mut Value;
    fn g_value_set_string(*mut Value, *const c_char);
    fn g_value_set_int(*mut Value, c_int);
    fn g_value_unset(*mut Value);

    fn gdk_display_get_default() -> W;
    fn gtk_css_provider_new() -> W;
    fn gtk_css_provider_load_from_data(W, *const c_char, isize);
    fn gtk_style_context_add_provider_for_display(W, W, c_uint);

    fn gtk_window_new() -> W;
    fn gtk_window_set_title(W, *const c_char);
    fn gtk_window_set_default_size(W, c_int, c_int);
    fn gtk_window_set_child(W, W);
    fn gtk_window_present(W);
    fn gtk_window_destroy(W);
    fn gtk_window_set_modal(W, Flag);
    fn gtk_window_set_transient_for(W, W);
    fn gtk_window_set_default_widget(W, W);

    fn gtk_widget_set_visible(W, Flag);
    fn gtk_widget_set_sensitive(W, Flag);
    fn gtk_widget_set_hexpand(W, Flag);
    fn gtk_widget_set_vexpand(W, Flag);
    fn gtk_widget_set_halign(W, c_int);
    fn gtk_widget_set_valign(W, c_int);
    fn gtk_widget_set_margin_start(W, c_int);
    fn gtk_widget_set_margin_end(W, c_int);
    fn gtk_widget_set_margin_top(W, c_int);
    fn gtk_widget_set_margin_bottom(W, c_int);
    fn gtk_widget_set_size_request(W, c_int, c_int);
    fn gtk_widget_add_css_class(W, *const c_char);
    fn gtk_widget_grab_focus(W) -> Flag;
    fn gtk_widget_get_first_child(W) -> W;
    fn gtk_widget_add_controller(W, W);
    fn gtk_event_controller_key_new() -> W;

    fn gtk_box_new(c_int, c_int) -> W;
    fn gtk_box_append(W, W);
    fn gtk_box_remove(W, W);
    fn gtk_separator_new(c_int) -> W;
    fn gtk_label_new(*const c_char) -> W;
    fn gtk_label_set_text(W, *const c_char);
    fn gtk_label_set_wrap(W, Flag);
    fn gtk_label_set_wrap_mode(W, c_int);
    fn gtk_label_set_xalign(W, f32);
    fn gtk_label_set_max_width_chars(W, c_int);
    fn gtk_button_new() -> W;
    fn gtk_button_new_with_label(*const c_char) -> W;
    fn gtk_button_set_label(W, *const c_char);
    fn gtk_button_set_child(W, W);
    fn gtk_button_get_child(W) -> W;
    fn gtk_toggle_button_new_with_label(*const c_char) -> W;
    fn gtk_toggle_button_set_active(W, Flag);
    fn gtk_toggle_button_get_active(W) -> Flag;
    fn gtk_check_button_new_with_label(*const c_char) -> W;
    fn gtk_check_button_set_group(W, W);
    fn gtk_check_button_set_active(W, Flag);
    fn gtk_check_button_get_active(W) -> Flag;
    fn gtk_entry_new() -> W;
    fn gtk_entry_set_activates_default(W, Flag);
    fn gtk_entry_set_input_purpose(W, c_int);
    fn gtk_editable_set_text(W, *const c_char);
    fn gtk_editable_get_text(W) -> *const c_char;
    fn gtk_scrolled_window_new() -> W;
    fn gtk_scrolled_window_set_child(W, W);
    fn gtk_scrolled_window_set_policy(W, c_int, c_int);
    fn gtk_scrolled_window_set_propagate_natural_height(W, Flag);
    fn gtk_scrolled_window_set_max_content_height(W, c_int);
    fn gtk_stack_new() -> W;
    fn gtk_stack_add_named(W, W, *const c_char) -> W;
    fn gtk_stack_set_visible_child_name(W, *const c_char);
    fn gtk_progress_bar_new() -> W;
    fn gtk_progress_bar_set_fraction(W, f64);
    fn gtk_progress_bar_pulse(W);

    fn gtk_text_view_new() -> W;
    fn gtk_text_view_get_buffer(W) -> W;
    fn gtk_text_view_set_editable(W, Flag);
    fn gtk_text_view_set_cursor_visible(W, Flag);
    fn gtk_text_view_set_wrap_mode(W, c_int);
    fn gtk_text_view_set_left_margin(W, c_int);
    fn gtk_text_view_set_right_margin(W, c_int);
    fn gtk_text_view_set_top_margin(W, c_int);
    fn gtk_text_view_set_bottom_margin(W, c_int);
    fn gtk_text_view_scroll_to_mark(W, W, f64, Flag, f64, f64);
    fn gtk_text_buffer_set_text(W, *const c_char, c_int);
    fn gtk_text_buffer_get_char_count(W) -> c_int;
    fn gtk_text_buffer_get_end_iter(W, *mut Iter);
    fn gtk_text_buffer_get_iter_at_offset(W, *mut Iter, c_int);
    fn gtk_text_buffer_insert(W, *mut Iter, *const c_char, c_int);
    fn gtk_text_buffer_apply_tag_by_name(W, *const c_char, *const Iter, *const Iter);
    fn gtk_text_buffer_create_mark(W, *const c_char, *const Iter, Flag) -> W;
    fn gtk_text_buffer_get_tag_table(W) -> W;
    fn gtk_text_tag_new(*const c_char) -> W;
    fn gtk_text_tag_table_add(W, W) -> Flag;
}

/// GValue: a type and two words of data.
#[repr(C)]
struct Value {
    kind: usize,
    data: [u64; 2],
}

/// GtkTextIter is 80 bytes of private fields; this leaves room to spare.
#[repr(C)]
struct Iter([u64; 16]);

const G_TYPE_INT: usize = 6 << 2;
const G_TYPE_STRING: usize = 16 << 2;
const HORIZONTAL: c_int = 0;
const VERTICAL: c_int = 1;
const START: c_int = 1;
const END: c_int = 2;
const NEVER: c_int = 2;
const AUTOMATIC: c_int = 1;
const WRAP_WORD_CHAR_PANGO: c_int = 2;
const WRAP_WORD_CHAR: c_int = 3;
const PURPOSE_DIGITS: c_int = 2;
const KEY_ESCAPE: c_uint = 0xff1b;
const PRIORITY_APPLICATION: c_uint = 600;

/// What the stock theme does not have a class for, in colours that read on light and dark.
const STYLE: &str = "
.bandit-title { font-size: 1.6em; font-weight: 700; }
.bandit-brand { font-size: 1.35em; font-weight: 700; }
.bandit-heading { font-weight: 700; }
.bandit-dim { opacity: 0.62; }
.bandit-good { color: #2a9d5c; }
.bandit-bad { color: #d0342c; }
.bandit-side { padding: 16px; }
.bandit-tab { padding: 6px 10px; }
.bandit-link { padding: 8px 12px; }
";

const PAGES: [Page; 4] = [Page::Install, Page::Tools, Page::Task, Page::Settings];
const NAMES: [&str; 4] = ["install", "tools", "task", "settings"];

/// A string as C wants it.
fn c(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap_or_default()
}

/// The window of a question.
struct Asking {
    window: W,
    /// The entries, check boxes, radios and notes by the id of their item.
    widgets: HashMap<u32, W>,
    buttons: Vec<(u32, W)>,
}

struct Gtk {
    api: Api,
    main_loop: W,
    window: W,
    brand: W,
    sub: W,
    phone: W,
    tabs: [W; 4],
    footer: W,
    stack: W,
    /// The boxes of the install, tools and settings pages.
    pages: [W; 3],
    task_title: W,
    details: W,
    stop: W,
    back: W,
    bar_label: W,
    bar_percent: W,
    bar: W,
    status: W,
    log_view: W,
    log: W,
    log_end: W,
    log_empty: Cell<bool>,
    busy: Cell<bool>,
    ticks: Cell<u32>,
    /// Above zero while widgets are made or set: what they signal then is not the person's doing.
    building: Cell<u32>,
    asking: RefCell<Option<Asking>>,
    front: RefCell<Front>,
    later: RefCell<VecDeque<UiEvent>>,
}

thread_local! {
    static GTK: RefCell<Option<Rc<Gtk>>> = const { RefCell::new(None) };
}

fn gtk() -> Option<Rc<Gtk>> {
    GTK.with(|g| g.borrow().clone())
}

/// Hands an event to the model; one that arrives while the model is at work waits its turn.
fn dispatch(gtk: &Rc<Gtk>, event: UiEvent) {
    match gtk.front.try_borrow_mut() {
        Ok(mut front) => front.handle(&**gtk, event),
        Err(_) => {
            gtk.later.borrow_mut().push_back(event);
            // SAFETY: the callback has the signature of a GSourceFunc.
            unsafe { (gtk.api.g_idle_add)(on_later as *const c_void, null_mut()) };
        }
    }
}

/// Something the person did in a widget.
fn emit(event: UiEvent) {
    if let Some(gtk) = gtk() {
        if gtk.building.get() == 0 {
            dispatch(&gtk, event);
        }
    }
}

unsafe extern "C" fn on_later(_data: *mut c_void) -> Flag {
    if let Some(gtk) = gtk() {
        loop {
            let Some(event) = gtk.later.borrow_mut().pop_front() else { break };
            dispatch(&gtk, event);
        }
    }
    0
}

unsafe extern "C" fn on_wake(_data: *mut c_void) -> Flag {
    if let Some(gtk) = gtk() {
        dispatch(&gtk, UiEvent::Wake);
    }
    0
}

unsafe extern "C" fn on_timer(_data: *mut c_void) -> Flag {
    let Some(gtk) = gtk() else { return 0 };
    if gtk.busy.get() {
        (gtk.api.gtk_progress_bar_pulse)(gtk.bar);
    }
    let ticks = gtk.ticks.get() + 1;
    gtk.ticks.set(ticks);
    if ticks % 8 == 0 {
        dispatch(&gtk, UiEvent::Tick);
    }
    1
}

unsafe extern "C" fn on_tab(_widget: W, data: *mut c_void) {
    emit(UiEvent::Nav(PAGES[(data as usize).min(3)]));
}

unsafe extern "C" fn on_phone(_widget: W, _data: *mut c_void) {
    emit(UiEvent::PhoneCard);
}

unsafe extern "C" fn on_stop(_widget: W, _data: *mut c_void) {
    emit(UiEvent::Stop);
}

unsafe extern "C" fn on_back(_widget: W, _data: *mut c_void) {
    emit(UiEvent::Back);
}

unsafe extern "C" fn on_details(widget: W, _data: *mut c_void) {
    if let Some(gtk) = gtk() {
        emit(UiEvent::Details((gtk.api.gtk_toggle_button_get_active)(widget) != 0));
    }
}

/// A button or link of a page.
unsafe extern "C" fn on_page_click(_widget: W, data: *mut c_void) {
    emit(UiEvent::Click(data as usize as u32));
}

/// A radio of a page: the one that was switched on.
unsafe extern "C" fn on_page_radio(widget: W, data: *mut c_void) {
    if let Some(gtk) = gtk() {
        if (gtk.api.gtk_check_button_get_active)(widget) != 0 {
            emit(UiEvent::Click(data as usize as u32));
        }
    }
}

unsafe extern "C" fn on_ask_link(_widget: W, data: *mut c_void) {
    emit(UiEvent::DialogClick(data as usize as u32));
}

unsafe extern "C" fn on_ask_button(_widget: W, data: *mut c_void) {
    emit(UiEvent::DialogButton(data as usize as u32));
}

unsafe extern "C" fn on_ask_changed(_widget: W, data: *mut c_void) {
    emit(UiEvent::DialogChanged(data as usize as u32));
}

unsafe extern "C" fn on_ask_close(_window: W, _data: *mut c_void) -> Flag {
    emit(UiEvent::DialogClose);
    1
}

unsafe extern "C" fn on_ask_key(_controller: W, key: c_uint, _code: c_uint, _state: c_uint, _data: *mut c_void) -> Flag {
    if key == KEY_ESCAPE {
        emit(UiEvent::DialogClose);
        return 1;
    }
    0
}

unsafe extern "C" fn on_close(_window: W, _data: *mut c_void) -> Flag {
    emit(UiEvent::Close);
    1
}

impl Gtk {
    fn connect(&self, widget: W, signal: &str, handler: *const c_void, data: usize) {
        // SAFETY: the handler has the signature of this signal; the data is a number, not a pointer.
        unsafe { (self.api.g_signal_connect_data)(widget, c(signal).as_ptr(), handler, data as *mut c_void, null(), 0) };
    }

    fn class(&self, widget: W, name: &str) {
        // SAFETY: a widget and a NUL-terminated name.
        unsafe { (self.api.gtk_widget_add_css_class)(widget, c(name).as_ptr()) };
    }

    /// A label that starts at the left and wraps, at most this many characters wide by itself.
    fn label(&self, text: &str, class: &str, chars: c_int) -> W {
        let a = &self.api;
        // SAFETY: plain calls on a widget just made.
        unsafe {
            let label = (a.gtk_label_new)(c(text).as_ptr());
            (a.gtk_label_set_xalign)(label, 0.0);
            (a.gtk_label_set_wrap)(label, 1);
            (a.gtk_label_set_wrap_mode)(label, WRAP_WORD_CHAR_PANGO);
            // as wide as what it is in, so that it wraps there and not at a width of its own
            (a.gtk_label_set_max_width_chars)(label, chars);
            if !class.is_empty() {
                self.class(label, class);
            }
            label
        }
    }

    fn margins(&self, widget: W, side: c_int, top: c_int) {
        let a = &self.api;
        // SAFETY: plain calls on a widget.
        unsafe {
            (a.gtk_widget_set_margin_start)(widget, side);
            (a.gtk_widget_set_margin_end)(widget, side);
            (a.gtk_widget_set_margin_top)(widget, top);
            (a.gtk_widget_set_margin_bottom)(widget, top);
        }
    }

    /// Replaces what is in this box with the widgets of these items; those with an id are returned.
    fn fill(&self, container: W, items: &[Item], asking: bool) -> HashMap<u32, W> {
        let a = &self.api;
        let chars = if asking { 64 } else { 104 };
        let mut by_id = HashMap::new();
        // the radio group the last control was part of, and its first radio
        let mut group: Option<(u32, W)> = None;
        self.building.set(self.building.get() + 1);
        // SAFETY: plain calls on widgets of this thread; the strings are NUL-terminated and copied by GTK.
        unsafe {
            loop {
                let child = (a.gtk_widget_get_first_child)(container);
                if child.is_null() {
                    break;
                }
                (a.gtk_box_remove)(container, child);
            }
            for (i, item) in items.iter().enumerate() {
                let tone = |tone: &Tone| match tone {
                    Tone::Good => "bandit-good",
                    Tone::Bad => "bandit-bad",
                    Tone::Plain => "",
                };
                let widget = match item {
                    Item::Title(text) => {
                        let label = self.label(text, "bandit-title", chars);
                        (a.gtk_widget_set_margin_bottom)(label, 4);
                        label
                    }
                    Item::Heading(text) => {
                        let label = self.label(text, "bandit-heading", chars);
                        (a.gtk_widget_set_margin_top)(label, if i > 0 { 12 } else { 0 });
                        label
                    }
                    Item::Text(text) => self.label(text, "", chars),
                    Item::Note(id, text) => {
                        let label = self.label(text, "bandit-dim", chars);
                        if *id != 0 {
                            by_id.insert(*id, label);
                        }
                        label
                    }
                    Item::Status(text, of) => self.label(text, tone(of), chars),
                    Item::Row(name, value, of) => {
                        let row = (a.gtk_box_new)(HORIZONTAL, 12);
                        let name = self.label(name, "", 28);
                        (a.gtk_widget_set_size_request)(name, 210, -1);
                        (a.gtk_widget_set_valign)(name, START);
                        let value = self.label(value, tone(of), chars - 30);
                        (a.gtk_widget_set_hexpand)(value, 1);
                        (a.gtk_box_append)(row, name);
                        (a.gtk_box_append)(row, value);
                        row
                    }
                    Item::Radio { id, group: of, label, checked, enabled } => {
                        let radio = (a.gtk_check_button_new_with_label)(c(label).as_ptr());
                        match group {
                            Some((same, first)) if same == *of => (a.gtk_check_button_set_group)(radio, first),
                            _ => group = Some((*of, radio)),
                        }
                        (a.gtk_check_button_set_active)(radio, *checked as Flag);
                        (a.gtk_widget_set_sensitive)(radio, *enabled as Flag);
                        if !asking {
                            self.connect(radio, "toggled", on_page_radio as *const c_void, *id as usize);
                        }
                        by_id.insert(*id, radio);
                        radio
                    }
                    Item::Check { id, label, checked, enabled } => {
                        let check = (a.gtk_check_button_new_with_label)(c(label).as_ptr());
                        (a.gtk_check_button_set_active)(check, *checked as Flag);
                        (a.gtk_widget_set_sensitive)(check, *enabled as Flag);
                        by_id.insert(*id, check);
                        check
                    }
                    Item::Entry { id, text, number, enabled } => {
                        let entry = (a.gtk_entry_new)();
                        (a.gtk_editable_set_text)(entry, c(text).as_ptr());
                        (a.gtk_entry_set_activates_default)(entry, 1);
                        if *number {
                            (a.gtk_entry_set_input_purpose)(entry, PURPOSE_DIGITS);
                        }
                        (a.gtk_widget_set_size_request)(entry, if *number { 140 } else { 380 }, -1);
                        (a.gtk_widget_set_halign)(entry, START);
                        (a.gtk_widget_set_sensitive)(entry, *enabled as Flag);
                        self.connect(entry, "changed", on_ask_changed as *const c_void, *id as usize);
                        by_id.insert(*id, entry);
                        entry
                    }
                    Item::Button { id, label, enabled } => {
                        let button = (a.gtk_button_new_with_label)(c(label).as_ptr());
                        (a.gtk_widget_set_halign)(button, START);
                        (a.gtk_widget_set_sensitive)(button, *enabled as Flag);
                        (a.gtk_widget_set_margin_top)(button, 2);
                        (a.gtk_widget_set_margin_bottom)(button, 4);
                        self.connect(button, "clicked", on_page_click as *const c_void, *id as usize);
                        button
                    }
                    Item::Link { id, title, note, enabled } => {
                        let button = (a.gtk_button_new)();
                        let inside = (a.gtk_box_new)(VERTICAL, 2);
                        (a.gtk_box_append)(inside, self.label(title, "bandit-heading", chars - 6));
                        if !note.is_empty() {
                            (a.gtk_box_append)(inside, self.label(note, "bandit-dim", chars - 6));
                        }
                        (a.gtk_button_set_child)(button, inside);
                        self.class(button, "bandit-link");
                        (a.gtk_widget_set_sensitive)(button, *enabled as Flag);
                        let handler = if asking { on_ask_link as *const c_void } else { on_page_click as *const c_void };
                        self.connect(button, "clicked", handler, *id as usize);
                        button
                    }
                    Item::Space => {
                        let space = (a.gtk_box_new)(VERTICAL, 0);
                        (a.gtk_widget_set_size_request)(space, -1, 6);
                        space
                    }
                };
                if !matches!(item, Item::Radio { .. } | Item::Note(..) | Item::Text(_)) {
                    group = None;
                }
                (a.gtk_box_append)(container, widget);
            }
        }
        self.building.set(self.building.get() - 1);
        by_id
    }

    fn append(&self, line: &LogLine) {
        let a = &self.api;
        let tag = match line.kind {
            LineKind::Step | LineKind::BlockTitle => "bold",
            LineKind::Ok => "ok",
            LineKind::Warn => "warn",
            LineKind::Error => "error",
            LineKind::Detail => "detail",
            LineKind::Info | LineKind::Block => "",
        };
        // a step starts a new part of the log
        let gap = if line.kind == LineKind::Step && !self.log_empty.get() { "\n" } else { "" };
        let text = c(&format!("{gap}{}\n", line.shown()));
        // SAFETY: the iterators are filled in by GTK before they are read, and used before the buffer changes again.
        unsafe {
            let (mut start, mut end) = (Iter([0; 16]), Iter([0; 16]));
            let before = (a.gtk_text_buffer_get_char_count)(self.log);
            (a.gtk_text_buffer_get_end_iter)(self.log, &mut end);
            (a.gtk_text_buffer_insert)(self.log, &mut end, text.as_ptr(), -1);
            if !tag.is_empty() {
                (a.gtk_text_buffer_get_iter_at_offset)(self.log, &mut start, before);
                (a.gtk_text_buffer_get_end_iter)(self.log, &mut end);
                (a.gtk_text_buffer_apply_tag_by_name)(self.log, c(tag).as_ptr(), &start, &end);
            }
        }
        self.log_empty.set(false);
    }

    fn to_the_end(&self) {
        // SAFETY: the mark belongs to the buffer of this view.
        unsafe { (self.api.gtk_text_view_scroll_to_mark)(self.log_view, self.log_end, 0.0, 0, 0.0, 0.0) };
    }

    fn set_label(&self, label: W, text: &str) {
        // SAFETY: a label and a NUL-terminated text.
        unsafe { (self.api.gtk_label_set_text)(label, c(text).as_ptr()) };
    }

    fn show(&self, widget: W, visible: bool) {
        // SAFETY: plain call on a widget.
        unsafe { (self.api.gtk_widget_set_visible)(widget, visible as Flag) };
    }
}

impl View for Gtk {
    fn set_title(&self, title: &str) {
        // SAFETY: a window and a NUL-terminated text.
        unsafe { (self.api.gtk_window_set_title)(self.window, c(title).as_ptr()) };
    }

    fn set_nav(&self, nav: &Nav) {
        self.set_label(self.brand, &nav.brand);
        self.set_label(self.sub, &nav.sub);
        self.set_label(self.phone, &nav.phone);
        self.set_label(self.footer, &nav.footer);
        for ((_, label, shown), tab) in nav.tabs.iter().zip(self.tabs) {
            // SAFETY: plain calls on a button; its child is the label made with it.
            unsafe {
                (self.api.gtk_button_set_label)(tab, c(label).as_ptr());
                let inside = (self.api.gtk_button_get_child)(tab);
                if !inside.is_null() {
                    (self.api.gtk_widget_set_halign)(inside, START);
                }
            }
            self.show(tab, *shown);
        }
    }

    fn show_page(&self, page: Page) {
        let index = PAGES.iter().position(|p| *p == page).unwrap_or(0);
        // SAFETY: plain calls on widgets of this thread.
        unsafe {
            (self.api.gtk_stack_set_visible_child_name)(self.stack, c(NAMES[index]).as_ptr());
            for (i, tab) in self.tabs.iter().enumerate() {
                (self.api.gtk_toggle_button_set_active)(*tab, (i == index) as Flag);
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
        self.fill(self.pages[index], items, false);
    }

    fn set_task(&self, head: &TaskHead) {
        self.set_label(self.task_title, &head.title);
        // SAFETY: plain calls on widgets of this thread.
        unsafe {
            (self.api.gtk_button_set_label)(self.details, c(&head.details_label).as_ptr());
            (self.api.gtk_toggle_button_set_active)(self.details, head.details as Flag);
            (self.api.gtk_button_set_label)(self.stop, c(&head.stop_label).as_ptr());
            (self.api.gtk_button_set_label)(self.back, c(&head.back_label).as_ptr());
        }
        self.show(self.stop, head.running);
        self.show(self.back, !head.running);
    }

    fn log_reset(&self, lines: &[LogLine]) {
        // SAFETY: a buffer and an empty text.
        unsafe { (self.api.gtk_text_buffer_set_text)(self.log, c("").as_ptr(), 0) };
        self.log_empty.set(true);
        for line in lines {
            self.append(line);
        }
        self.to_the_end();
    }

    fn log_append(&self, lines: &[LogLine]) {
        for line in lines {
            self.append(line);
        }
        self.to_the_end();
    }

    fn set_progress(&self, bar: &Bar) {
        let (label, percent) = match bar {
            Bar::Hidden => ("", ""),
            Bar::Busy(label) => (label.as_str(), ""),
            Bar::Part(label, _, percent) => (label.as_str(), percent.as_str()),
        };
        self.set_label(self.bar_label, label);
        self.set_label(self.bar_percent, percent);
        self.busy.set(matches!(bar, Bar::Busy(_)));
        if let Bar::Part(_, part, _) = bar {
            // SAFETY: plain call on the progress bar.
            unsafe { (self.api.gtk_progress_bar_set_fraction)(self.bar, *part) };
        }
        self.show(self.bar, *bar != Bar::Hidden);
    }

    fn set_status(&self, text: &str) {
        self.set_label(self.status, text);
    }

    fn open_dialog(&self, dialog: &Dialog) {
        self.close_dialog();
        let a = &self.api;
        // SAFETY: plain calls on widgets of this thread; the strings are NUL-terminated and copied by GTK.
        unsafe {
            let window = (a.gtk_window_new)();
            (a.gtk_window_set_title)(window, c(&dialog.title).as_ptr());
            (a.gtk_window_set_modal)(window, 1);
            (a.gtk_window_set_transient_for)(window, self.window);
            (a.gtk_window_set_default_size)(window, 560, -1);
            let outer = (a.gtk_box_new)(VERTICAL, 0);
            let scroll = (a.gtk_scrolled_window_new)();
            (a.gtk_scrolled_window_set_policy)(scroll, NEVER, AUTOMATIC);
            (a.gtk_scrolled_window_set_propagate_natural_height)(scroll, 1);
            (a.gtk_scrolled_window_set_max_content_height)(scroll, 520);
            let content = (a.gtk_box_new)(VERTICAL, 6);
            self.margins(content, 20, 18);
            (a.gtk_scrolled_window_set_child)(scroll, content);
            let widgets = self.fill(content, &dialog.items, true);
            let row = (a.gtk_box_new)(HORIZONTAL, 8);
            (a.gtk_widget_set_halign)(row, END);
            self.margins(row, 20, 12);
            let mut buttons = Vec::new();
            for b in &dialog.buttons {
                let button = (a.gtk_button_new_with_label)(c(&b.label).as_ptr());
                (a.gtk_widget_set_sensitive)(button, b.enabled as Flag);
                if b.default {
                    self.class(button, "suggested-action");
                    (a.gtk_window_set_default_widget)(window, button);
                }
                self.connect(button, "clicked", on_ask_button as *const c_void, b.id as usize);
                (a.gtk_box_append)(row, button);
                buttons.push((b.id, button));
            }
            (a.gtk_box_append)(outer, scroll);
            (a.gtk_box_append)(outer, (a.gtk_separator_new)(HORIZONTAL));
            (a.gtk_box_append)(outer, row);
            (a.gtk_window_set_child)(window, outer);
            self.connect(window, "close-request", on_ask_close as *const c_void, 0);
            let keys = (a.gtk_event_controller_key_new)();
            self.connect(keys, "key-pressed", on_ask_key as *const c_void, 0);
            (a.gtk_widget_add_controller)(window, keys);
            let focus = dialog.focus.and_then(|id| widgets.get(&id).copied());
            *self.asking.borrow_mut() = Some(Asking { window, widgets, buttons });
            (a.gtk_window_present)(window);
            if let Some(entry) = focus {
                (a.gtk_widget_grab_focus)(entry);
            }
        }
    }

    fn close_dialog(&self) {
        if let Some(asking) = self.asking.borrow_mut().take() {
            // SAFETY: the window was made by open_dialog and is not used again.
            unsafe { (self.api.gtk_window_destroy)(asking.window) };
        }
    }

    fn dialog_text(&self, id: u32) -> String {
        let Some(entry) = self.asking.borrow().as_ref().and_then(|a| a.widgets.get(&id).copied()) else { return String::new() };
        // SAFETY: the text belongs to the entry and is copied before anything else happens.
        unsafe {
            let text = (self.api.gtk_editable_get_text)(entry);
            if text.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            }
        }
    }

    fn dialog_checked(&self, id: u32) -> bool {
        let Some(check) = self.asking.borrow().as_ref().and_then(|a| a.widgets.get(&id).copied()) else { return false };
        // SAFETY: the widget is a check button of the open question.
        unsafe { (self.api.gtk_check_button_get_active)(check) != 0 }
    }

    fn dialog_enable_button(&self, id: u32, enabled: bool) {
        let button = self.asking.borrow().as_ref().and_then(|a| a.buttons.iter().find(|(of, _)| *of == id).map(|(_, b)| *b));
        if let Some(button) = button {
            // SAFETY: plain call on a button of the open question.
            unsafe { (self.api.gtk_widget_set_sensitive)(button, enabled as Flag) };
        }
    }

    fn dialog_set_note(&self, id: u32, text: &str) {
        if let Some(note) = self.asking.borrow().as_ref().and_then(|a| a.widgets.get(&id).copied()) {
            self.set_label(note, text);
        }
    }

    fn quit(&self) {
        self.close_dialog();
        // SAFETY: the loop is the one run() waits in.
        unsafe { (self.api.g_main_loop_quit)(self.main_loop) };
    }
}

/// Where GTK 4 is looked for. macOS has none of its own: Homebrew (Apple silicon, then Intel) and MacPorts bring it.
#[cfg(target_os = "macos")]
const LIBRARIES: [&CStr; 4] =
    [c"libgtk-4.1.dylib", c"/opt/homebrew/lib/libgtk-4.1.dylib", c"/usr/local/lib/libgtk-4.1.dylib", c"/opt/local/lib/libgtk-4.1.dylib"];
#[cfg(not(target_os = "macos"))]
const LIBRARIES: [&CStr; 1] = [c"libgtk-4.so.1"];

/// Loads GTK 4, or says why there is no window.
fn load() -> Result<Api, String> {
    // macOS has one display, and no variable that names it
    let has_display =
        cfg!(target_os = "macos") || ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()));
    if !has_display {
        return Err("no display".into());
    }
    // SAFETY: the names are NUL-terminated; the library stays loaded for the life of the program.
    unsafe {
        let library = LIBRARIES
            .iter()
            .map(|name| libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL))
            .find(|library| !library.is_null())
            .unwrap_or(std::ptr::null_mut());
        if library.is_null() {
            return Err(
                if cfg!(target_os = "macos") { "GTK 4 is not installed: brew install gtk4" } else { "GTK 4 is not installed" }.into()
            );
        }
        let api = Api::load(library)?;
        if (api.gtk_init_check)() == 0 {
            return Err("GTK cannot open the display".into());
        }
        Ok(api)
    }
}

/// What must be in the environment before anything of GTK runs, set while the program has one thread.
pub fn prepare() {
    // SAFETY: geteuid() has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    // as root, GTK must not write settings into the home of the person, nor look for their accessibility bus.
    // It also draws with Cairo: the OpenGL renderer of root cannot share memory with a display server that
    // belongs to the person, and where there is no direct rendering the window then stays black
    for (key, value) in [("GSETTINGS_BACKEND", "memory"), ("GTK_A11Y", "none"), ("NO_AT_BRIDGE", "1"), ("GSK_RENDERER", "cairo")] {
        if std::env::var_os(key).is_none() {
            std::env::set_var(key, value);
        }
    }
}

/// Shows the window and runs it until it is closed.
pub fn run(front: Front) -> Result<i32, String> {
    let api = load()?;
    let hub = front.hub();
    let a = &api;
    // SAFETY: GTK is initialised; plain calls on widgets of this thread, with NUL-terminated strings that GTK copies.
    let gtk = unsafe {
        let style = (a.gtk_css_provider_new)();
        (a.gtk_css_provider_load_from_data)(style, c(STYLE).as_ptr(), -1);
        (a.gtk_style_context_add_provider_for_display)((a.gdk_display_get_default)(), style, PRIORITY_APPLICATION);
        (a.g_object_unref)(style);

        let window = (a.gtk_window_new)();
        (a.gtk_window_set_default_size)(window, 1080, 740);
        let whole = (a.gtk_box_new)(HORIZONTAL, 0);

        // the side bar
        let side = (a.gtk_box_new)(VERTICAL, 6);
        (a.gtk_widget_set_size_request)(side, 250, -1);
        (a.gtk_widget_add_css_class)(side, c("bandit-side").as_ptr());
        let text = |class: &str| {
            let label = (a.gtk_label_new)(c("").as_ptr());
            (a.gtk_label_set_xalign)(label, 0.0);
            (a.gtk_label_set_wrap)(label, 1);
            (a.gtk_label_set_max_width_chars)(label, 26);
            if !class.is_empty() {
                (a.gtk_widget_add_css_class)(label, c(class).as_ptr());
            }
            label
        };
        let brand = text("bandit-brand");
        let sub = text("bandit-dim");
        (a.gtk_widget_set_margin_bottom)(sub, 10);
        let phone = text("");
        let card = (a.gtk_button_new)();
        (a.gtk_button_set_child)(card, phone);
        (a.gtk_widget_set_margin_bottom)(card, 12);
        (a.gtk_box_append)(side, brand);
        (a.gtk_box_append)(side, sub);
        (a.gtk_box_append)(side, card);
        let mut tabs = [null_mut(); 4];
        for tab in tabs.iter_mut() {
            *tab = (a.gtk_toggle_button_new_with_label)(c("").as_ptr());
            (a.gtk_widget_add_css_class)(*tab, c("bandit-tab").as_ptr());
            (a.gtk_box_append)(side, *tab);
        }
        let spring = (a.gtk_box_new)(VERTICAL, 0);
        (a.gtk_widget_set_vexpand)(spring, 1);
        (a.gtk_box_append)(side, spring);
        let footer = text("bandit-dim");
        (a.gtk_box_append)(side, footer);

        // the pages
        let stack = (a.gtk_stack_new)();
        (a.gtk_widget_set_hexpand)(stack, 1);
        let mut pages = [null_mut(); 3];
        for (page, name) in pages.iter_mut().zip(["install", "tools", "settings"]) {
            let scroll = (a.gtk_scrolled_window_new)();
            (a.gtk_scrolled_window_set_policy)(scroll, NEVER, AUTOMATIC);
            *page = (a.gtk_box_new)(VERTICAL, 6);
            (a.gtk_widget_set_halign)(*page, START);
            (a.gtk_widget_set_margin_start)(*page, 24);
            (a.gtk_widget_set_margin_end)(*page, 24);
            (a.gtk_widget_set_margin_top)(*page, 18);
            (a.gtk_widget_set_margin_bottom)(*page, 18);
            (a.gtk_scrolled_window_set_child)(scroll, *page);
            (a.gtk_stack_add_named)(stack, scroll, c(name).as_ptr());
        }

        // the activity page
        let task = (a.gtk_box_new)(VERTICAL, 6);
        (a.gtk_widget_set_margin_start)(task, 24);
        (a.gtk_widget_set_margin_end)(task, 24);
        (a.gtk_widget_set_margin_top)(task, 18);
        (a.gtk_widget_set_margin_bottom)(task, 18);
        let head = (a.gtk_box_new)(HORIZONTAL, 8);
        let task_title = text("bandit-title");
        (a.gtk_widget_set_hexpand)(task_title, 1);
        let details = (a.gtk_toggle_button_new_with_label)(c("").as_ptr());
        let stop = (a.gtk_button_new_with_label)(c("").as_ptr());
        let back = (a.gtk_button_new_with_label)(c("").as_ptr());
        for button in [details, stop, back] {
            (a.gtk_widget_set_valign)(button, START);
        }
        (a.gtk_widget_set_visible)(back, 0);
        for widget in [task_title, details, stop, back] {
            (a.gtk_box_append)(head, widget);
        }
        let line = (a.gtk_box_new)(HORIZONTAL, 8);
        let bar_label = text("");
        (a.gtk_widget_set_hexpand)(bar_label, 1);
        let bar_percent = text("");
        (a.gtk_box_append)(line, bar_label);
        (a.gtk_box_append)(line, bar_percent);
        let bar = (a.gtk_progress_bar_new)();
        (a.gtk_widget_set_visible)(bar, 0);
        let status = text("bandit-dim");
        let log_scroll = (a.gtk_scrolled_window_new)();
        (a.gtk_widget_set_vexpand)(log_scroll, 1);
        (a.gtk_widget_add_css_class)(log_scroll, c("frame").as_ptr());
        let log_view = (a.gtk_text_view_new)();
        (a.gtk_text_view_set_editable)(log_view, 0);
        (a.gtk_text_view_set_cursor_visible)(log_view, 0);
        (a.gtk_text_view_set_wrap_mode)(log_view, WRAP_WORD_CHAR);
        (a.gtk_text_view_set_left_margin)(log_view, 10);
        (a.gtk_text_view_set_right_margin)(log_view, 10);
        (a.gtk_text_view_set_top_margin)(log_view, 8);
        (a.gtk_text_view_set_bottom_margin)(log_view, 8);
        (a.gtk_scrolled_window_set_child)(log_scroll, log_view);
        let log = (a.gtk_text_view_get_buffer)(log_view);
        // the looks of the kinds of line
        let table = (a.gtk_text_buffer_get_tag_table)(log);
        for (name, color, bold) in [
            ("bold", "", true),
            ("ok", "#2a9d5c", false),
            ("warn", "#b5830a", false),
            ("error", "#d0342c", false),
            ("detail", "#8a8a8a", false),
        ] {
            let tag = (a.gtk_text_tag_new)(c(name).as_ptr());
            let mut value = Value { kind: 0, data: [0; 2] };
            if bold {
                (a.g_value_init)(&mut value, G_TYPE_INT);
                (a.g_value_set_int)(&mut value, 700);
                (a.g_object_set_property)(tag, c("weight").as_ptr(), &value);
            } else {
                (a.g_value_init)(&mut value, G_TYPE_STRING);
                (a.g_value_set_string)(&mut value, c(color).as_ptr());
                (a.g_object_set_property)(tag, c("foreground").as_ptr(), &value);
            }
            (a.g_value_unset)(&mut value);
            (a.gtk_text_tag_table_add)(table, tag);
            (a.g_object_unref)(tag);
        }
        let mut end = Iter([0; 16]);
        (a.gtk_text_buffer_get_end_iter)(log, &mut end);
        // a mark that stays after what is added at the end
        let log_end = (a.gtk_text_buffer_create_mark)(log, c("end").as_ptr(), &end, 0);
        for widget in [head, line, bar, status, log_scroll] {
            (a.gtk_box_append)(task, widget);
        }
        (a.gtk_stack_add_named)(stack, task, c("task").as_ptr());

        (a.gtk_box_append)(whole, side);
        (a.gtk_box_append)(whole, (a.gtk_separator_new)(VERTICAL));
        (a.gtk_box_append)(whole, stack);
        (a.gtk_window_set_child)(window, whole);
        let main_loop = (a.g_main_loop_new)(null_mut(), 0);

        let gtk = Rc::new(Gtk {
            api,
            main_loop,
            window,
            brand,
            sub,
            phone,
            tabs,
            footer,
            stack,
            pages,
            task_title,
            details,
            stop,
            back,
            bar_label,
            bar_percent,
            bar,
            status,
            log_view,
            log,
            log_end,
            log_empty: Cell::new(true),
            busy: Cell::new(false),
            ticks: Cell::new(0),
            building: Cell::new(0),
            asking: RefCell::new(None),
            front: RefCell::new(front),
            later: RefCell::default(),
        });
        gtk.connect(card, "clicked", on_phone as *const c_void, 0);
        for (i, tab) in gtk.tabs.iter().enumerate() {
            gtk.connect(*tab, "clicked", on_tab as *const c_void, i);
        }
        gtk.connect(details, "clicked", on_details as *const c_void, 0);
        gtk.connect(stop, "clicked", on_stop as *const c_void, 0);
        gtk.connect(back, "clicked", on_back as *const c_void, 0);
        gtk.connect(window, "close-request", on_close as *const c_void, 0);
        gtk
    };
    GTK.with(|g| *g.borrow_mut() = Some(gtk.clone()));

    // g_idle_add() may be called from any thread
    let (idle, wake) = (gtk.api.g_idle_add, on_wake as *const c_void as usize);
    hub.set_waker(Arc::new(move || {
        // SAFETY: the callback has the signature of a GSourceFunc and takes no data.
        unsafe { idle(wake as *const c_void, null_mut()) };
    }));

    dispatch(&gtk, UiEvent::Start);
    // SAFETY: the window and the loop were made above; the timer callback has the signature of a GSourceFunc.
    unsafe {
        (gtk.api.gtk_window_present)(gtk.window);
        (gtk.api.g_timeout_add)(125, on_timer as *const c_void, null_mut());
        (gtk.api.g_main_loop_run)(gtk.main_loop);
        (gtk.api.gtk_window_destroy)(gtk.window);
        (gtk.api.g_main_loop_unref)(gtk.main_loop);
    }
    GTK.with(|g| *g.borrow_mut() = None);
    Ok(if crate::app::interrupted() { 130 } else { 0 })
}
