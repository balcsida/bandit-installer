//! The window on macOS: SwiftUI.
//!
//! The Swift code (macos/*.swift) is compiled by the build script and linked into the
//! program, which stays one file. It only draws: [`Remote`] turns every call of
//! [`super::View`] into a JSON object for it, and what the person does comes back the same
//! way, on the main thread, one turn of the main loop later.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, CStr, CString};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use super::remote::Remote;
use super::{Front, UiEvent};

extern "C" {
    /// Shows the window and runs the application until `quit`: 0, or 1 when this process
    /// cannot reach a display. Main thread only.
    fn bandit_ui_run(on_event: extern "C" fn(*const c_char)) -> c_int;
    /// One JSON object for the window. Main thread only.
    fn bandit_ui_send(json: *const c_char);
    /// One JSON object that comes back through `on_event` at the next turn of the main
    /// loop. From any thread.
    fn bandit_ui_post(json: *const c_char);
}

struct Window {
    remote: Remote,
    front: RefCell<Front>,
    /// Events that arrived while the model was at work.
    later: RefCell<VecDeque<UiEvent>>,
}

thread_local! {
    static WINDOW: RefCell<Option<Rc<Window>>> = const { RefCell::new(None) };
}

/// A string as C wants it.
fn c(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap_or_default()
}

fn send(json: &str) {
    // SAFETY: a NUL-terminated string that Swift copies before it returns; View is only
    // called on the window's thread, which is the main one.
    unsafe { bandit_ui_send(c(json).as_ptr()) };
}

fn post(json: &str) {
    // SAFETY: a NUL-terminated string that Swift copies before it returns.
    unsafe { bandit_ui_post(c(json).as_ptr()) };
}

/// Hands an event to the model; one that arrives while the model is at work waits its turn.
fn dispatch(window: &Rc<Window>, event: UiEvent) {
    window.later.borrow_mut().push_back(event);
    let Ok(mut front) = window.front.try_borrow_mut() else { return };
    loop {
        let Some(event) = window.later.borrow_mut().pop_front() else { break };
        front.handle(&window.remote, event);
    }
}

extern "C" fn on_event(json: *const c_char) {
    let Some(window) = WINDOW.with(|w| w.borrow().clone()) else { return };
    // SAFETY: Swift hands over a NUL-terminated string that lives until this returns.
    let line = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
    if let Some(event) = window.remote.incoming(&line) {
        dispatch(&window, event);
    }
}

/// Plays a script of the tests in the window: a line is `sleep <milliseconds>` or one JSON
/// object, which arrives as if the window had reported it.
fn play(script: String) {
    std::thread::spawn(move || {
        for line in script.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            match line.strip_prefix("sleep ") {
                Some(time) => std::thread::sleep(Duration::from_millis(time.trim().parse().unwrap_or(0))),
                None => post(line),
            }
        }
    });
}

/// Shows the window and runs it until it is closed.
pub fn run(front: Front) -> Result<i32, String> {
    let hub = front.hub();
    let window = Rc::new(Window { remote: Remote::new(Box::new(send)), front: RefCell::new(front), later: RefCell::default() });
    WINDOW.with(|w| *w.borrow_mut() = Some(window));
    hub.set_waker(Arc::new(|| post(r#"{"e":"wake"}"#)));
    if let Some(script) = std::env::var_os("BANDIT_UI_SCRIPT").and_then(|path| std::fs::read_to_string(path).ok()) {
        play(script);
    }
    // SAFETY: this is the main thread, and the callback is a plain function.
    let code = unsafe { bandit_ui_run(on_event) };
    WINDOW.with(|w| *w.borrow_mut() = None);
    if code != 0 {
        return Err("no display".into());
    }
    Ok(if crate::app::interrupted() { 130 } else { 0 })
}
