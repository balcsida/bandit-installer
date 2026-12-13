// The window of the installer on macOS, as the Rust code sees it: three C functions.
//
// The installer (src/gui/swiftui.rs) decides everything the window shows and does. It sends
// JSON objects that say what to draw ({"m": ...}, see src/gui/remote.rs), and it is told
// what the person did the same way ({"e": ...}), always on the main thread and one turn of
// the main loop later, so never while SwiftUI is drawing.
//
// build.rs compiles this folder into a static library that is linked into the program.

import AppKit
import SwiftUI

/// Where the installer takes what the window reports.
private var report: (@convention(c) (UnsafePointer<CChar>) -> Void)?

/// One JSON object for the installer, at the next turn of the main loop. From any thread.
func post(_ line: String) {
    DispatchQueue.main.async {
        guard let report = report else { return }
        line.withCString { report($0) }
    }
}

/// Tells the installer what the person did.
func tell(_ event: [String: Any]) {
    guard let data = try? JSONSerialization.data(withJSONObject: event), let line = String(data: data, encoding: .utf8) else { return }
    post(line)
}

/// Runs code of the main actor from a call that C made on the main thread: Swift cannot
/// know by itself which thread such a call is on.
private func onMainThread<Value>(_ body: @MainActor () -> Value) -> Value {
    precondition(Thread.isMainThread, "the window is used on the main thread only")
    return withoutActuallyEscaping(body) { escaping in
        unsafeBitCast(escaping, to: (() -> Value).self)()
    }
}

/// Shows the window and runs the application until the installer says `quit`. 0, or 1 when
/// this process cannot reach a display. Main thread only.
@_cdecl("bandit_ui_run")
public func bandit_ui_run(_ onEvent: @convention(c) (UnsafePointer<CChar>) -> Void) -> Int32 {
    report = onEvent
    return onMainThread { Shell.run() }
}

/// One JSON object for the window. Main thread only.
@_cdecl("bandit_ui_send")
public func bandit_ui_send(_ json: UnsafePointer<CChar>) {
    let line = String(cString: json)
    onMainThread { Shell.apply(line) }
}

/// One JSON object that goes back to the installer as if the window had reported it. From
/// any thread: this is how a task wakes the window.
@_cdecl("bandit_ui_post")
public func bandit_ui_post(_ json: UnsafePointer<CChar>) {
    post(String(cString: json))
}

/// The application and its one window.
@MainActor
enum Shell {
    static let model = WindowModel()
    static var window: NSWindow?
    static var keeper: Keeper?
    static var timer: Timer?
    static var words: [String: String] = [:]

    static func run() -> Int32 {
        // outside a session of the window server (over SSH) there is nothing to draw on
        guard CGSessionCopyCurrentDictionary() != nil else { return 1 }

        let app = NSApplication.shared
        // a program started from a terminal is an application with a window all the same
        app.setActivationPolicy(.regular)
        let keeper = Keeper()
        Shell.keeper = keeper
        app.delegate = keeper
        setMenu()

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1080, height: 740),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        // as root, nothing about the window is written into the home of the person
        window.isRestorable = false
        window.title = "Android Installer"
        window.contentView = NSHostingView(rootView: WindowView(model: model))
        window.contentMinSize = NSSize(width: 860, height: 560)
        window.setContentSize(NSSize(width: 1080, height: 740))
        window.center()
        window.delegate = keeper
        Shell.window = window
        window.makeKeyAndOrderFront(nil)
        app.activate(ignoringOtherApps: true)
        // Where the keyboard moves between all controls, the first one (the phone card) would
        // start with the focus ring, drawn for the size it had before its text arrived. Tab
        // reaches it as before.
        window.makeFirstResponder(nil)

        timer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { _ in tell(["e": "tick"]) }
        tell(["e": "start"])
        app.run()
        timer?.invalidate()
        timer = nil
        return 0
    }

    /// What the installer sends: the window's own matters are dealt with here, the rest is
    /// what the views show.
    static func apply(_ line: String) {
        guard let data = line.data(using: .utf8),
              let message = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        else { return }
        switch jsonText(message, "m") {
        case "title":
            window?.title = jsonText(message, "text")
        case "quit":
            quit()
        case "snapshot":
            snapshot(jsonText(message, "path"))
        case "nav":
            let now = message["words"] as? [String: String] ?? [:]
            if now != words {
                words = now
                setMenu()
            }
            model.apply(message)
        default:
            model.apply(message)
        }
    }

    /// The menu bar: Quit, and the Edit menu without which no field has Copy and Paste.
    static func setMenu() {
        func word(_ key: String, _ otherwise: String) -> String {
            words[key] ?? otherwise
        }
        let bar = NSMenu()
        let appItem = NSMenuItem()
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: word("quit", "Quit"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appItem.submenu = appMenu
        bar.addItem(appItem)
        let editItem = NSMenuItem()
        let edit = NSMenu(title: word("edit", "Edit"))
        edit.addItem(withTitle: word("cut", "Cut"), action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: word("copy", "Copy"), action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: word("paste", "Paste"), action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: word("select_all", "Select All"), action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editItem.submenu = edit
        bar.addItem(editItem)
        NSApplication.shared.mainMenu = bar
    }

    /// Ends the loop of run(): the installer goes on from there and ends the program.
    static func quit() {
        timer?.invalidate()
        timer = nil
        window?.orderOut(nil)
        let app = NSApplication.shared
        app.stop(nil)
        // stop() is only looked at after an event: one that does nothing
        let nothing = NSEvent.otherEvent(
            with: .applicationDefined, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil, subtype: 0,
            data1: 0, data2: 0)
        if let nothing = nothing {
            app.postEvent(nothing, atStart: true)
        }
    }

    /// For the tests: what the window shows, as a PNG file.
    static func snapshot(_ path: String) {
        guard let view = window?.contentView, let image = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
        view.cacheDisplay(in: view.bounds, to: image)
        if let png = image.representation(using: .png, properties: [:]) {
            try? png.write(to: URL(fileURLWithPath: path))
        }
    }
}

/// Closing the window and Quit are requests to the installer: a running task is stopped
/// first, so that it can tidy up.
final class Keeper: NSObject, NSApplicationDelegate, NSWindowDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApplication.shared.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        tell(["e": "close"])
        return .terminateCancel
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        tell(["e": "close"])
        return false
    }
}
