// What the window shows: filled from the JSON objects of the installer, read by the views.
// Used on the main thread only.

import AppKit
import SwiftUI

func jsonText(_ object: [String: Any], _ key: String) -> String {
    object[key] as? String ?? ""
}

func jsonInt(_ object: [String: Any], _ key: String) -> Int {
    (object[key] as? NSNumber)?.intValue ?? 0
}

func jsonFlag(_ object: [String: Any], _ key: String, _ otherwise: Bool = false) -> Bool {
    (object[key] as? NSNumber)?.boolValue ?? otherwise
}

func jsonList(_ object: [String: Any], _ key: String) -> [[String: Any]] {
    object[key] as? [[String: Any]] ?? []
}

/// One thing in a page or in a question, from top to bottom (Item in src/gui/mod.rs).
struct PageItem: Identifiable {
    /// Its place in the list.
    let id: Int
    let kind: String
    /// The number the installer knows it by; 0 when it has none.
    let ref: Int
    let text: String
    /// The second text: the value of a row, the line under a link.
    let note: String
    let tone: String
    let checked: Bool
    let enabled: Bool
    let number: Bool

    init(place: Int, json: [String: Any]) {
        id = place
        kind = jsonText(json, "k")
        ref = jsonInt(json, "id")
        text = jsonText(json, "text")
        note = jsonText(json, "note")
        tone = jsonText(json, "tone")
        checked = jsonFlag(json, "checked")
        enabled = jsonFlag(json, "enabled", true)
        number = jsonFlag(json, "number")
    }
}

func pageItems(_ message: [String: Any]) -> [PageItem] {
    jsonList(message, "items").enumerated().map { PageItem(place: $0.offset, json: $0.element) }
}

/// A page of the side bar.
struct SideTab: Identifiable {
    /// "install", "tools", "task" or "settings".
    let id: String
    let text: String
    let shown: Bool
}

struct LogLine: Identifiable {
    let id: Int
    let kind: String
    let text: String
    /// A step starts a new part of the log: room above it.
    let gap: Bool
}

struct AskButton: Identifiable {
    let id: Int
    let text: String
    /// Return presses it.
    let isDefault: Bool
    /// Escape presses it.
    let isCancel: Bool
}

/// A question, over the window.
struct Asking {
    /// Which question it is: a new one is drawn from scratch.
    let serial: Int
    let items: [PageItem]
    let buttons: [AskButton]
    /// The entry that gets the keyboard, if any.
    let focus: Int?
}

final class WindowModel: ObservableObject {
    // the side bar
    @Published var brand = ""
    @Published var sub = ""
    @Published var phone = ""
    @Published var phoneProblem = false
    @Published var tabs: [SideTab] = []
    @Published var footer = ""
    @Published var words: [String: String] = [:]

    // the pages
    @Published var page = "install"
    @Published var items: [String: [PageItem]] = [:]

    // the activity page
    @Published var taskTitle = ""
    @Published var running = false
    @Published var details = false
    @Published var detailsLabel = ""
    @Published var stopLabel = ""
    @Published var backLabel = ""
    @Published var log: [LogLine] = []
    /// Goes up when the log changes: the view then scrolls to its end.
    @Published var logTurn = 0
    /// "hidden", "busy" or "part".
    @Published var bar = "hidden"
    @Published var barText = ""
    @Published var barPart = 0.0
    @Published var barPercent = ""
    @Published var status = ""

    // the question, and what is typed and ticked in it
    @Published var asking: Asking?
    @Published var texts: [Int: String] = [:]
    @Published var checks: [Int: Bool] = [:]
    @Published var notes: [Int: String] = [:]
    @Published var buttonsEnabled: [Int: Bool] = [:]

    private var lines = 0
    private var asked = 0

    func apply(_ message: [String: Any]) {
        switch jsonText(message, "m") {
        case "nav":
            brand = jsonText(message, "brand")
            sub = jsonText(message, "sub")
            phone = jsonText(message, "phone")
            phoneProblem = jsonFlag(message, "problem")
            tabs = jsonList(message, "tabs").map { SideTab(id: jsonText($0, "page"), text: jsonText($0, "text"), shown: jsonFlag($0, "shown")) }
            footer = jsonText(message, "footer")
            words = message["words"] as? [String: String] ?? [:]
        case "page":
            page = jsonText(message, "page")
        case "items":
            items[jsonText(message, "page")] = pageItems(message)
        case "task":
            taskTitle = jsonText(message, "title")
            running = jsonFlag(message, "running")
            details = jsonFlag(message, "details")
            detailsLabel = jsonText(message, "details_label")
            stopLabel = jsonText(message, "stop_label")
            backLabel = jsonText(message, "back_label")
        case "log":
            addLines(jsonList(message, "lines"), reset: jsonFlag(message, "reset"))
        case "progress":
            bar = jsonText(message, "kind")
            barText = jsonText(message, "text")
            barPart = (message["part"] as? NSNumber)?.doubleValue ?? 0
            barPercent = jsonText(message, "percent")
        case "status":
            status = jsonText(message, "text")
        case "dialog":
            open(message)
        case "dialog_close":
            asking = nil
            texts = [:]
            checks = [:]
            notes = [:]
            buttonsEnabled = [:]
        case "dialog_button":
            buttonsEnabled[jsonInt(message, "id")] = jsonFlag(message, "enabled")
        case "dialog_note":
            notes[jsonInt(message, "id")] = jsonText(message, "text")
        case "dialog_checks":
            for one in jsonList(message, "set") {
                checks[jsonInt(one, "id")] = jsonFlag(one, "on")
            }
        default:
            break
        }
    }

    private func addLines(_ added: [[String: Any]], reset: Bool) {
        var all = reset ? [] : log
        for line in added {
            lines += 1
            let kind = jsonText(line, "kind")
            all.append(LogLine(id: lines, kind: kind, text: jsonText(line, "text"), gap: kind == "step" && !all.isEmpty))
        }
        log = all
        logTurn += 1
    }

    private func open(_ message: [String: Any]) {
        let list = pageItems(message)
        var startTexts: [Int: String] = [:]
        var startChecks: [Int: Bool] = [:]
        var startNotes: [Int: String] = [:]
        for item in list {
            switch item.kind {
            case "entry":
                startTexts[item.ref] = item.text
            case "check", "radio":
                startChecks[item.ref] = item.checked
            case "note":
                if item.ref != 0 {
                    startNotes[item.ref] = item.text
                }
            default:
                break
            }
        }
        var enabled: [Int: Bool] = [:]
        var buttons: [AskButton] = []
        for button in jsonList(message, "buttons") {
            let id = jsonInt(button, "id")
            enabled[id] = jsonFlag(button, "enabled", true)
            buttons.append(AskButton(id: id, text: jsonText(button, "text"), isDefault: jsonFlag(button, "default"), isCancel: jsonFlag(button, "cancel")))
        }
        texts = startTexts
        checks = startChecks
        notes = startNotes
        buttonsEnabled = enabled
        asked += 1
        asking = Asking(serial: asked, items: list, buttons: buttons, focus: (message["focus"] as? NSNumber)?.intValue)
    }
}
