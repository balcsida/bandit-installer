// The views of the window: a side bar, the page next to it, and the question over both.
// They draw what the model holds and report what the person does; nothing is decided here.

import AppKit
import SwiftUI

struct WindowView: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        ZStack {
            HStack(spacing: 0) {
                SideBar(model: model)
                    .frame(width: 250)
                Divider()
                PageArea(model: model)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            // what is under a question cannot be used, with the keyboard either
            .disabled(model.asking != nil)
            if let asking = model.asking {
                Color.black.opacity(0.25)
                AskCard(model: model, asking: asking)
                    .id(asking.serial)
            }
        }
        .frame(minWidth: 860, minHeight: 560)
    }
}

// MARK: - the side bar

struct SideBar: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(model.brand)
                .font(.title2)
                .fontWeight(.bold)
            Text(model.sub)
                .foregroundColor(.secondary)
                .padding(.bottom, 10)
            PhoneCard(model: model)
                .padding(.bottom, 12)
            ForEach(model.tabs.filter { $0.shown }) { tab in
                TabRow(tab: tab, selected: tab.id == model.page)
            }
            Spacer(minLength: 12)
            Text(model.footer)
                .font(.footnote)
                .foregroundColor(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

/// What the phone is doing; a click runs the diagnostics.
struct PhoneCard: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        Button(action: { tell(["e": "phone"]) }) {
            Text(model.phone)
                .foregroundColor(model.phoneProblem ? Color.red : Color.primary)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color(nsColor: .separatorColor)))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

struct TabRow: View {
    let tab: SideTab
    let selected: Bool

    var body: some View {
        Button(action: { tell(["e": "nav", "page": tab.id]) }) {
            Text(tab.text)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 10)
                .background(RoundedRectangle(cornerRadius: 6).fill(selected ? Color.accentColor.opacity(0.25) : Color.clear))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

// MARK: - the pages

struct PageArea: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        if model.page == "task" {
            TaskPage(model: model)
        } else {
            ScrollView {
                ItemList(model: model, items: model.items[model.page] ?? [], asking: false)
                    .padding(.horizontal, 24)
                    .padding(.vertical, 18)
                    .frame(maxWidth: 780, alignment: .leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            // each page starts at its top
            .id(model.page)
        }
    }
}

/// The items of a page or of a question, from top to bottom.
struct ItemList: View {
    @ObservedObject var model: WindowModel
    let items: [PageItem]
    let asking: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(items) { item in
                ItemView(model: model, item: item, asking: asking)
            }
        }
    }
}

func toneColor(_ tone: String) -> Color {
    switch tone {
    case "good": return Color(red: 0.16, green: 0.62, blue: 0.36)
    case "bad": return Color(red: 0.82, green: 0.20, blue: 0.17)
    default: return Color.primary
    }
}

/// A text that starts at the left and wraps at the width it is given.
struct Wrapped: View {
    let text: String
    var font: Font = .body
    /// Left out, the font keeps its own weight: a headline stays a headline.
    var weight: Font.Weight?
    var color: Color = .primary

    var body: some View {
        Text(text)
            .font(font)
            .fontWeight(weight)
            .foregroundColor(color)
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct ItemView: View {
    @ObservedObject var model: WindowModel
    let item: PageItem
    let asking: Bool

    var body: some View {
        switch item.kind {
        case "title":
            Wrapped(text: item.text, font: .title, weight: .bold)
                .padding(.bottom, 4)
        case "heading":
            Wrapped(text: item.text, font: .headline)
                .padding(.top, item.id > 0 ? 12 : 0)
        case "text":
            Wrapped(text: item.text)
        case "note":
            // the note of a question may be changed while the question is open
            Wrapped(text: model.notes[item.ref] ?? item.text, font: .callout, color: .secondary)
        case "status":
            Wrapped(text: item.text, color: toneColor(item.tone))
        case "row":
            RowView(item: item)
        case "radio":
            RadioView(model: model, item: item, asking: asking)
        case "check":
            CheckView(model: model, item: item)
        case "entry":
            EntryView(model: model, item: item)
        case "button":
            Button(item.text) { tell(["e": "click", "id": item.ref]) }
                .disabled(!item.enabled)
                .padding(.top, 2)
                .padding(.bottom, 4)
        case "link":
            LinkView(item: item, asking: asking)
        case "space":
            Color.clear.frame(height: 6)
        default:
            EmptyView()
        }
    }
}

/// A name and what belongs to it, in two columns.
struct RowView: View {
    let item: PageItem

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Wrapped(text: item.text)
                .frame(width: 210)
            Wrapped(text: item.note, color: toneColor(item.tone))
        }
    }
}

/// One of a group. On a page the installer says which one is on; in a question the person does.
struct RadioView: View {
    @ObservedObject var model: WindowModel
    let item: PageItem
    let asking: Bool

    var body: some View {
        let on = asking ? (model.checks[item.ref] ?? item.checked) : item.checked
        Button(action: {
            if asking {
                model.checks[item.ref] = true
                tell(["e": "dialog_check", "id": item.ref, "on": true])
            } else if !on {
                tell(["e": "click", "id": item.ref])
            }
        }) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: on ? "largecircle.fill.circle" : "circle")
                    .foregroundColor(on ? Color.accentColor : Color.secondary)
                Text(item.text)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!item.enabled)
        .opacity(item.enabled ? 1 : 0.5)
    }
}

struct CheckView: View {
    @ObservedObject var model: WindowModel
    let item: PageItem

    var body: some View {
        Toggle(item.text, isOn: Binding(
            get: { model.checks[item.ref] ?? item.checked },
            set: { on in
                model.checks[item.ref] = on
                tell(["e": "dialog_check", "id": item.ref, "on": on])
            }))
            .disabled(!item.enabled)
    }
}

/// A field of a question.
struct EntryView: View {
    @ObservedObject var model: WindowModel
    let item: PageItem
    @FocusState private var focused: Bool

    var body: some View {
        TextField("", text: Binding(
            get: { model.texts[item.ref] ?? item.text },
            set: { typed in
                if model.texts[item.ref] != typed {
                    model.texts[item.ref] = typed
                    tell(["e": "dialog_text", "id": item.ref, "text": typed])
                }
            }))
            .textFieldStyle(.roundedBorder)
            .frame(width: item.number ? 140 : 380)
            .disabled(!item.enabled)
            .focused($focused)
            .onAppear {
                if model.asking?.focus == item.ref {
                    // the field takes the keyboard once it is in the window
                    DispatchQueue.main.async { focused = true }
                }
            }
    }
}

/// A choice with a title and a line under it; a click picks it.
struct LinkView: View {
    let item: PageItem
    let asking: Bool

    var body: some View {
        Button(action: { tell(["e": asking ? "dialog_click" : "click", "id": item.ref]) }) {
            VStack(alignment: .leading, spacing: 2) {
                Wrapped(text: item.text, font: .headline)
                if !item.note.isEmpty {
                    Wrapped(text: item.note, font: .callout, color: .secondary)
                }
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color(nsColor: .separatorColor)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!item.enabled)
        .opacity(item.enabled ? 1 : 0.5)
    }
}

// MARK: - the activity

struct TaskPage: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            TaskHead(model: model)
            if model.bar != "hidden" {
                TaskBar(model: model)
            }
            if !model.status.isEmpty {
                Wrapped(text: model.status, color: .secondary)
            }
            LogView(model: model)
        }
        .padding(.horizontal, 24)
        .padding(.vertical, 18)
    }
}

struct TaskHead: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Wrapped(text: model.taskTitle, font: .title, weight: .bold)
            Toggle(model.detailsLabel, isOn: Binding(get: { model.details }, set: { on in tell(["e": "details", "on": on]) }))
                .toggleStyle(.button)
            if model.running {
                Button(model.stopLabel) { tell(["e": "stop"]) }
            } else {
                Button(model.backLabel) { tell(["e": "back"]) }
            }
        }
    }
}

struct TaskBar: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Wrapped(text: model.barText)
                Text(model.barPercent)
            }
            if model.bar == "part" {
                ProgressView(value: min(max(model.barPart, 0), 1))
            } else {
                ProgressView()
                    .progressViewStyle(.linear)
            }
        }
    }
}

func logColor(_ kind: String) -> Color {
    switch kind {
    case "ok": return Color(red: 0.16, green: 0.62, blue: 0.36)
    case "warn": return Color(red: 0.71, green: 0.51, blue: 0.04)
    case "error": return Color(red: 0.82, green: 0.20, blue: 0.17)
    case "detail": return Color.secondary
    default: return Color.primary
    }
}

struct LogRow: View {
    let line: LogLine

    var body: some View {
        Text(line.text)
            .fontWeight(line.kind == "step" || line.kind == "block_title" ? .bold : .regular)
            .foregroundColor(logColor(line.kind))
            .multilineTextAlignment(.leading)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, line.gap ? 10 : 0)
    }
}

struct LogView: View {
    @ObservedObject var model: WindowModel

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(model.log) { line in
                        LogRow(line: line)
                    }
                    Color.clear
                        .frame(height: 1)
                        .id("end")
                }
                .padding(10)
            }
            .background(Color(nsColor: .textBackgroundColor))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color(nsColor: .separatorColor)))
            .onChange(of: model.logTurn) { _ in
                reader.scrollTo("end", anchor: .bottom)
            }
            .contextMenu {
                Button(model.words["copy_log"] ?? "Copy the whole log") {
                    let all = model.log.map { $0.text }.joined(separator: "\n")
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(all, forType: .string)
                }
            }
        }
    }
}

// MARK: - the question

/// How high the content of a question is, so that the card is no higher than it needs.
struct HeightKey: PreferenceKey {
    static let defaultValue: CGFloat = 0

    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

struct AskCard: View {
    @ObservedObject var model: WindowModel
    let asking: Asking
    @State private var height: CGFloat = 160

    var body: some View {
        let measured = $height
        VStack(alignment: .leading, spacing: 0) {
            ScrollView {
                ItemList(model: model, items: asking.items, asking: true)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 18)
                    .background(GeometryReader { area in
                        Color.clear.preference(key: HeightKey.self, value: area.size.height)
                    })
            }
            .frame(height: min(max(height, 40), 520))
            .onPreferenceChange(HeightKey.self) { now in
                measured.wrappedValue = now
            }
            Divider()
            HStack(spacing: 8) {
                Spacer()
                ForEach(ordered) { button in
                    choice(button)
                        .disabled(!(model.buttonsEnabled[button.id] ?? true))
                }
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        }
        .frame(width: 560)
        // the shadow belongs to the card alone: on the whole view, every control in it gets one too
        .background(RoundedRectangle(cornerRadius: 12).fill(Color(nsColor: .windowBackgroundColor)).shadow(radius: 24))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color(nsColor: .separatorColor)))
    }

    /// As on every Mac: the button that Return presses is the last one.
    private var ordered: [AskButton] {
        asking.buttons.filter { !$0.isDefault } + asking.buttons.filter { $0.isDefault }
    }

    /// Return presses the default button and Escape the one that cancels. (A shortcut that may
    /// be absent needs macOS 12.3, so the three cases are written out.)
    @ViewBuilder
    private func choice(_ button: AskButton) -> some View {
        let plain = Button(button.text) { tell(["e": "dialog_button", "id": button.id]) }
        if button.isDefault {
            plain.keyboardShortcut(.defaultAction)
        } else if button.isCancel {
            plain.keyboardShortcut(.cancelAction)
        } else {
            plain
        }
    }
}
