//! A window that other code draws: every call of [`View`] leaves as one JSON object, and what
//! the person does comes back the same way. The SwiftUI window of macOS (swiftui.rs and
//! macos/*.swift) is drawn like this, and so nothing of what the window shows or does is
//! decided in Swift.
//!
//! What is typed and ticked in a question is kept here too, so that [`View::dialog_text`]
//! and [`View::dialog_checked`] answer without asking the window.
//!
//! To the window, `{"m": …}`:
//! `title`, `nav`, `page`, `items`, `task`, `log`, `progress`, `status`, `dialog`,
//! `dialog_close`, `dialog_button`, `dialog_note`, `dialog_checks`, `quit`.
//! From the window, `{"e": …}`:
//! `start`, `tick`, `wake`, `nav`, `phone`, `click`, `stop`, `details`, `back`,
//! `dialog_button`, `dialog_click`, `dialog_text`, `dialog_check`, `dialog_close`, `close`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::{Bar, Dialog, Item, LineKind, LogLine, Nav, Page, TaskHead, Tone, UiEvent, View, NO};

const PAGES: [(Page, &str); 4] = [(Page::Install, "install"), (Page::Tools, "tools"), (Page::Task, "task"), (Page::Settings, "settings")];

fn page_name(page: Page) -> &'static str {
    PAGES.iter().find(|(p, _)| *p == page).map(|(_, name)| *name).unwrap_or("install")
}

fn page_of(name: &str) -> Option<Page> {
    PAGES.iter().find(|(_, n)| *n == name).map(|(page, _)| *page)
}

fn tone_name(tone: Tone) -> &'static str {
    match tone {
        Tone::Plain => "plain",
        Tone::Good => "good",
        Tone::Bad => "bad",
    }
}

fn item_json(item: &Item) -> Value {
    match item {
        Item::Title(text) => json!({"k": "title", "text": text}),
        Item::Heading(text) => json!({"k": "heading", "text": text}),
        Item::Text(text) => json!({"k": "text", "text": text}),
        Item::Note(id, text) => json!({"k": "note", "id": id, "text": text}),
        Item::Status(text, tone) => json!({"k": "status", "text": text, "tone": tone_name(*tone)}),
        Item::Row(name, value, tone) => json!({"k": "row", "text": name, "note": value, "tone": tone_name(*tone)}),
        Item::Radio { id, group, label, checked, enabled } => {
            json!({"k": "radio", "id": id, "group": group, "text": label, "checked": checked, "enabled": enabled})
        }
        Item::Check { id, label, checked, enabled } => {
            json!({"k": "check", "id": id, "text": label, "checked": checked, "enabled": enabled})
        }
        Item::Entry { id, text, number, enabled } => json!({"k": "entry", "id": id, "text": text, "number": number, "enabled": enabled}),
        Item::Button { id, label, enabled } => json!({"k": "button", "id": id, "text": label, "enabled": enabled}),
        Item::Link { id, title, note, enabled } => json!({"k": "link", "id": id, "text": title, "note": note, "enabled": enabled}),
        Item::Space => json!({"k": "space"}),
    }
}

fn line_json(line: &LogLine) -> Value {
    let kind = match line.kind {
        LineKind::Step => "step",
        LineKind::Info => "info",
        LineKind::Ok => "ok",
        LineKind::Warn => "warn",
        LineKind::Error => "error",
        LineKind::Detail => "detail",
        LineKind::BlockTitle => "block_title",
        LineKind::Block => "block",
    };
    json!({"kind": kind, "text": line.shown()})
}

/// The entries, check boxes and radios of the open question.
#[derive(Default)]
struct Asking {
    texts: BTreeMap<u32, String>,
    checks: BTreeMap<u32, bool>,
    /// The group of each radio.
    groups: BTreeMap<u32, u32>,
}

pub struct Remote {
    send: Box<dyn Fn(&str)>,
    asking: RefCell<Asking>,
}

impl Remote {
    /// `send` takes one JSON object as text and hands it to the window.
    pub fn new(send: Box<dyn Fn(&str)>) -> Remote {
        Remote { send, asking: RefCell::default() }
    }

    fn say(&self, message: Value) {
        (self.send)(&message.to_string());
    }

    /// What the window reports, as the event it is for [`super::Front`]. What is typed or
    /// ticked in a question is noted first; a report that is no event gives nothing.
    pub fn incoming(&self, line: &str) -> Option<UiEvent> {
        let v: Value = serde_json::from_str(line).ok()?;
        let id = || v["id"].as_u64().and_then(|id| u32::try_from(id).ok());
        Some(match v["e"].as_str()? {
            "start" => UiEvent::Start,
            "tick" => UiEvent::Tick,
            "wake" => UiEvent::Wake,
            "nav" => UiEvent::Nav(page_of(v["page"].as_str()?)?),
            "phone" => UiEvent::PhoneCard,
            "click" => UiEvent::Click(id()?),
            "stop" => UiEvent::Stop,
            "details" => UiEvent::Details(v["on"].as_bool()?),
            "back" => UiEvent::Back,
            "dialog_button" => UiEvent::DialogButton(id()?),
            "dialog_click" => UiEvent::DialogClick(id()?),
            "dialog_text" => {
                let id = id()?;
                // a late word from a question that is closed already is not one of this question
                *self.asking.borrow_mut().texts.get_mut(&id)? = v["text"].as_str()?.to_string();
                UiEvent::DialogChanged(id)
            }
            "dialog_check" => {
                self.tick(id()?, v["on"].as_bool()?);
                return None;
            }
            "dialog_close" => UiEvent::DialogClose,
            "close" => UiEvent::Close,
            // a test script (BANDIT_UI_SCRIPT) speaks to the window through here
            "_send" => {
                self.say(v["m"].clone());
                return None;
            }
            _ => return None,
        })
    }

    /// A check box was switched, or a radio was picked: the others of its group go off. The
    /// window is told how they all stand, so that it never shows anything else than what is here.
    fn tick(&self, id: u32, on: bool) {
        let mut asking = self.asking.borrow_mut();
        if !asking.checks.contains_key(&id) {
            return;
        }
        let changed: Vec<(u32, bool)> = match asking.groups.get(&id).copied() {
            Some(group) => asking.groups.iter().filter(|(_, of)| **of == group).map(|(radio, _)| (*radio, *radio == id)).collect(),
            None => vec![(id, on)],
        };
        asking.checks.extend(changed.iter().copied());
        drop(asking);
        let set: Vec<Value> = changed.iter().map(|(id, on)| json!({"id": id, "on": on})).collect();
        self.say(json!({"m": "dialog_checks", "set": set}));
    }
}

impl View for Remote {
    fn set_title(&self, title: &str) {
        self.say(json!({"m": "title", "text": title}));
    }

    fn set_nav(&self, nav: &Nav) {
        let tabs: Vec<Value> =
            nav.tabs.iter().map(|(page, label, shown)| json!({"page": page_name(*page), "text": label, "shown": shown})).collect();
        self.say(json!({
            "m": "nav",
            "brand": nav.brand,
            "sub": nav.sub,
            "phone": nav.phone,
            "problem": nav.phone_problem,
            "tabs": tabs,
            "selected": page_name(nav.selected),
            "footer": nav.footer,
            // the words of the window itself: they come with the side bar because it is drawn
            // again when the language changes
            "words": {
                "quit": L!("Esci", "Quit"),
                "edit": L!("Modifica", "Edit"),
                "cut": L!("Taglia", "Cut"),
                "copy": L!("Copia", "Copy"),
                "paste": L!("Incolla", "Paste"),
                "select_all": L!("Seleziona tutto", "Select All"),
                "copy_log": L!("Copia tutto il registro", "Copy the whole log"),
            },
        }));
    }

    fn show_page(&self, page: Page) {
        self.say(json!({"m": "page", "page": page_name(page)}));
    }

    fn set_items(&self, page: Page, items: &[Item]) {
        self.say(json!({"m": "items", "page": page_name(page), "items": items.iter().map(item_json).collect::<Vec<_>>()}));
    }

    fn set_task(&self, head: &TaskHead) {
        self.say(json!({
            "m": "task",
            "title": head.title,
            "running": head.running,
            "details": head.details,
            "details_label": head.details_label,
            "stop_label": head.stop_label,
            "back_label": head.back_label,
        }));
    }

    fn log_reset(&self, lines: &[LogLine]) {
        self.say(json!({"m": "log", "reset": true, "lines": lines.iter().map(line_json).collect::<Vec<_>>()}));
    }

    fn log_append(&self, lines: &[LogLine]) {
        self.say(json!({"m": "log", "reset": false, "lines": lines.iter().map(line_json).collect::<Vec<_>>()}));
    }

    fn set_progress(&self, bar: &Bar) {
        self.say(match bar {
            Bar::Hidden => json!({"m": "progress", "kind": "hidden"}),
            Bar::Busy(label) => json!({"m": "progress", "kind": "busy", "text": label}),
            Bar::Part(label, part, percent) => json!({"m": "progress", "kind": "part", "text": label, "part": part, "percent": percent}),
        });
    }

    fn set_status(&self, text: &str) {
        self.say(json!({"m": "status", "text": text}));
    }

    fn open_dialog(&self, dialog: &Dialog) {
        let mut asking = Asking::default();
        for item in &dialog.items {
            match item {
                Item::Entry { id, text, .. } => {
                    asking.texts.insert(*id, text.clone());
                }
                Item::Check { id, checked, .. } => {
                    asking.checks.insert(*id, *checked);
                }
                Item::Radio { id, group, checked, .. } => {
                    asking.checks.insert(*id, *checked);
                    asking.groups.insert(*id, *group);
                }
                _ => {}
            }
        }
        *self.asking.borrow_mut() = asking;
        // Return presses the default button, Escape the one that says no
        let buttons: Vec<Value> = dialog
            .buttons
            .iter()
            .map(|b| json!({"id": b.id, "text": b.label, "enabled": b.enabled, "default": b.default, "cancel": b.id == NO}))
            .collect();
        self.say(json!({
            "m": "dialog",
            "title": dialog.title,
            "items": dialog.items.iter().map(item_json).collect::<Vec<_>>(),
            "buttons": buttons,
            "focus": dialog.focus,
        }));
    }

    fn close_dialog(&self) {
        *self.asking.borrow_mut() = Asking::default();
        self.say(json!({"m": "dialog_close"}));
    }

    fn dialog_text(&self, id: u32) -> String {
        self.asking.borrow().texts.get(&id).cloned().unwrap_or_default()
    }

    fn dialog_checked(&self, id: u32) -> bool {
        self.asking.borrow().checks.get(&id).copied().unwrap_or(false)
    }

    fn dialog_enable_button(&self, id: u32, enabled: bool) {
        self.say(json!({"m": "dialog_button", "id": id, "enabled": enabled}));
    }

    fn dialog_set_note(&self, id: u32, text: &str) {
        self.say(json!({"m": "dialog_note", "id": id, "text": text}));
    }

    fn quit(&self) {
        self.say(json!({"m": "quit"}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Choice, Field, FieldKind};
    use crate::gui::{dialog_of, form_answers, DialogButton, Prompt};
    use std::rc::Rc;

    /// A remote window that keeps what it is sent.
    fn remote() -> (Remote, Rc<RefCell<Vec<Value>>>) {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let keep = sent.clone();
        (Remote::new(Box::new(move |line| keep.borrow_mut().push(serde_json::from_str(line).unwrap()))), sent)
    }

    fn last(sent: &Rc<RefCell<Vec<Value>>>) -> Value {
        sent.borrow().last().cloned().unwrap()
    }

    #[test]
    fn every_call_leaves_as_json() {
        let (window, sent) = remote();
        window.set_title("Lumia 930 Android Installer");
        assert_eq!(last(&sent), json!({"m": "title", "text": "Lumia 930 Android Installer"}));

        window.set_nav(&Nav {
            brand: "Lumia 930".into(),
            sub: "Android installer".into(),
            phone: "Phone\nnot connected".into(),
            phone_problem: true,
            tabs: vec![(Page::Install, "Install".into(), true), (Page::Task, "Activity".into(), false)],
            selected: Page::Install,
            footer: "lumia-installer".into(),
        });
        let nav = last(&sent);
        assert_eq!((nav["m"].as_str(), nav["brand"].as_str(), nav["problem"].as_bool()), (Some("nav"), Some("Lumia 930"), Some(true)));
        assert_eq!(nav["tabs"][1], json!({"page": "task", "text": "Activity", "shown": false}));
        assert_eq!(nav["selected"], "install");
        assert!(nav["words"]["quit"].is_string() && nav["words"]["copy_log"].is_string());

        window.show_page(Page::Settings);
        assert_eq!(last(&sent), json!({"m": "page", "page": "settings"}));

        let items = [
            Item::Title("Install Android".into()),
            Item::Heading("Phone".into()),
            Item::Text("Pick one.".into()),
            Item::Note(11, "small".into()),
            Item::Status("Ready".into(), Tone::Good),
            Item::Row("1.  Backup".into(), "next".into(), Tone::Bad),
            Item::Radio { id: 1, group: 1, label: "Lumia 1520".into(), checked: true, enabled: true },
            Item::Check { id: 100, label: "Start Android".into(), checked: false, enabled: true },
            Item::Entry { id: 102, text: "5".into(), number: true, enabled: false },
            Item::Button { id: 3, label: "Start".into(), enabled: true },
            Item::Link { id: 4, title: "Backup".into(), note: "the whole phone".into(), enabled: false },
            Item::Space,
        ];
        window.set_items(Page::Tools, &items);
        let said = last(&sent);
        assert_eq!((said["m"].as_str(), said["page"].as_str()), (Some("items"), Some("tools")));
        let kinds: Vec<&str> = said["items"].as_array().unwrap().iter().map(|i| i["k"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["title", "heading", "text", "note", "status", "row", "radio", "check", "entry", "button", "link", "space"]);
        assert_eq!(said["items"][4], json!({"k": "status", "text": "Ready", "tone": "good"}));
        assert_eq!(said["items"][5], json!({"k": "row", "text": "1.  Backup", "note": "next", "tone": "bad"}));
        assert_eq!(said["items"][6], json!({"k": "radio", "id": 1, "group": 1, "text": "Lumia 1520", "checked": true, "enabled": true}));
        assert_eq!(said["items"][8], json!({"k": "entry", "id": 102, "text": "5", "number": true, "enabled": false}));
        assert_eq!(said["items"][10], json!({"k": "link", "id": 4, "text": "Backup", "note": "the whole phone", "enabled": false}));

        window.set_task(&TaskHead {
            title: "Diagnostics".into(),
            running: true,
            details: false,
            details_label: "Details".into(),
            stop_label: "Stop".into(),
            back_label: "Back".into(),
        });
        assert_eq!((last(&sent)["title"].as_str(), last(&sent)["running"].as_bool()), (Some("Diagnostics"), Some(true)));

        window.log_reset(&[]);
        assert_eq!(last(&sent), json!({"m": "log", "reset": true, "lines": []}));
        window.log_append(&[
            LogLine { kind: LineKind::Step, text: "Checking TWRP".into() },
            LogLine { kind: LineKind::Ok, text: "one\ntwo".into() },
            LogLine { kind: LineKind::Detail, text: "$ adb devices".into() },
        ]);
        let log = last(&sent);
        assert_eq!(log["reset"], false);
        assert_eq!(log["lines"][0], json!({"kind": "step", "text": "Checking TWRP"}));
        assert_eq!(log["lines"][1], json!({"kind": "ok", "text": "✓  one\n     two"}));
        assert_eq!(log["lines"][2]["kind"], "detail");

        window.set_progress(&Bar::Hidden);
        assert_eq!(last(&sent), json!({"m": "progress", "kind": "hidden"}));
        window.set_progress(&Bar::Busy("Waiting".into()));
        assert_eq!(last(&sent), json!({"m": "progress", "kind": "busy", "text": "Waiting"}));
        window.set_progress(&Bar::Part("Copy".into(), 0.5, "50%".into()));
        assert_eq!(last(&sent), json!({"m": "progress", "kind": "part", "text": "Copy", "part": 0.5, "percent": "50%"}));
        window.set_status("Stopping…");
        assert_eq!(last(&sent), json!({"m": "status", "text": "Stopping…"}));

        window.open_dialog(&Dialog {
            title: "lumia-installer".into(),
            items: vec![Item::Heading("Go on?".into())],
            buttons: vec![
                DialogButton { id: 1, label: "Yes".into(), enabled: false, default: true },
                DialogButton { id: NO, label: "Cancel".into(), enabled: true, default: false },
            ],
            focus: None,
        });
        let dialog = last(&sent);
        assert_eq!(
            dialog["buttons"],
            json!([
                {"id": 1, "text": "Yes", "enabled": false, "default": true, "cancel": false},
                {"id": 2, "text": "Cancel", "enabled": true, "default": false, "cancel": true}
            ])
        );
        assert!(dialog["focus"].is_null());
        window.dialog_enable_button(1, true);
        assert_eq!(last(&sent), json!({"m": "dialog_button", "id": 1, "enabled": true}));
        window.dialog_set_note(11, "Use capital letters");
        assert_eq!(last(&sent), json!({"m": "dialog_note", "id": 11, "text": "Use capital letters"}));
        window.close_dialog();
        assert_eq!(last(&sent), json!({"m": "dialog_close"}));
        window.quit();
        assert_eq!(last(&sent), json!({"m": "quit"}));
    }

    #[test]
    fn what_the_window_reports_is_read() {
        let (window, sent) = remote();
        let read = |line: &str| window.incoming(line);
        assert_eq!(read(r#"{"e":"start"}"#), Some(UiEvent::Start));
        assert_eq!(read(r#"{"e":"tick"}"#), Some(UiEvent::Tick));
        assert_eq!(read(r#"{"e":"wake"}"#), Some(UiEvent::Wake));
        assert_eq!(read(r#"{"e":"nav","page":"tools"}"#), Some(UiEvent::Nav(Page::Tools)));
        assert_eq!(read(r#"{"e":"nav","page":"task"}"#), Some(UiEvent::Nav(Page::Task)));
        assert_eq!(read(r#"{"e":"nav","page":"moon"}"#), None);
        assert_eq!(read(r#"{"e":"phone"}"#), Some(UiEvent::PhoneCard));
        assert_eq!(read(r#"{"e":"click","id":3}"#), Some(UiEvent::Click(3)));
        assert_eq!(read(r#"{"e":"click"}"#), None);
        assert_eq!(read(r#"{"e":"click","id":-1}"#), None);
        assert_eq!(read(r#"{"e":"stop"}"#), Some(UiEvent::Stop));
        assert_eq!(read(r#"{"e":"details","on":true}"#), Some(UiEvent::Details(true)));
        assert_eq!(read(r#"{"e":"back"}"#), Some(UiEvent::Back));
        assert_eq!(read(r#"{"e":"dialog_button","id":2}"#), Some(UiEvent::DialogButton(2)));
        assert_eq!(read(r#"{"e":"dialog_click","id":1001}"#), Some(UiEvent::DialogClick(1001)));
        assert_eq!(read(r#"{"e":"dialog_close"}"#), Some(UiEvent::DialogClose));
        assert_eq!(read(r#"{"e":"close"}"#), Some(UiEvent::Close));
        assert_eq!(read(r#"{"e":"dance"}"#), None);
        assert_eq!(read("not json"), None);
        // no question is open: nothing is typed anywhere
        assert_eq!(read(r#"{"e":"dialog_text","id":10,"text":"x"}"#), None);
        assert!(sent.borrow().is_empty());

        // a test script speaks to the window
        assert_eq!(read(r#"{"e":"_send","m":{"m":"snapshot","path":"/tmp/a"}}"#), None);
        assert_eq!(last(&sent), json!({"m": "snapshot", "path": "/tmp/a"}));
    }

    #[test]
    fn what_is_typed_and_ticked_in_a_question_is_kept() {
        let (window, sent) = remote();
        let fields = vec![
            Field::new("android", FieldKind::Toggle(true), "Start Android", "at power-on"),
            Field::new(
                "lk",
                FieldKind::Select(vec![Choice::new("a", ""), Choice::new("b", "second"), Choice::new("c", "")], 1),
                "lk1st",
                "",
            ),
            Field::new("wait", FieldKind::Number(5), "Timeout", ""),
            Field::new("path", FieldKind::Text("x".into()), "Path", ""),
        ];
        let form = Prompt::Form { title: "Options".into(), body: String::new(), fields: fields.clone(), submit: "next".into() };
        window.open_dialog(&dialog_of(&form));
        assert_eq!(last(&sent)["focus"], 102);
        // as the question was made
        assert!(window.dialog_checked(100) && window.dialog_checked(2001) && !window.dialog_checked(2000));
        assert_eq!((window.dialog_text(102).as_str(), window.dialog_text(103).as_str()), ("5", "x"));

        assert_eq!(window.incoming(r#"{"e":"dialog_check","id":100,"on":false}"#), None);
        assert_eq!(last(&sent), json!({"m": "dialog_checks", "set": [{"id": 100, "on": false}]}));
        // a radio takes the place of the one that was on
        assert_eq!(window.incoming(r#"{"e":"dialog_check","id":2002,"on":true}"#), None);
        assert_eq!(
            last(&sent),
            json!({"m": "dialog_checks", "set": [{"id": 2000, "on": false}, {"id": 2001, "on": false}, {"id": 2002, "on": true}]})
        );
        // and is not switched off by a second click
        window.incoming(r#"{"e":"dialog_check","id":2002,"on":false}"#);
        assert!(window.dialog_checked(2002));
        assert_eq!(window.incoming(r#"{"e":"dialog_text","id":102,"text":" 12 "}"#), Some(UiEvent::DialogChanged(102)));
        assert_eq!(window.incoming(r#"{"e":"dialog_text","id":103,"text":"C:\\rom"}"#), Some(UiEvent::DialogChanged(103)));
        // something that is not of this question
        let before = sent.borrow().len();
        assert_eq!(window.incoming(r#"{"e":"dialog_check","id":77,"on":true}"#), None);
        assert_eq!(window.incoming(r#"{"e":"dialog_text","id":77,"text":"?"}"#), None);
        assert_eq!(sent.borrow().len(), before);

        let a = form_answers(&window, &fields);
        assert_eq!((a.flag("android"), a.index("lk"), a.number("wait"), a.text("path").as_str()), (false, 2, 12, "C:\\rom"));

        window.close_dialog();
        assert!(!window.dialog_checked(2002) && window.dialog_text(103).is_empty());
    }
}
