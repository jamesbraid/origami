// A machine's serial console: the core's terminal model on the machine's console. One per machine,
// shared by its stage, its panel and its Console window, and kept for as long as the machine runs.

import AppKit

@MainActor
final class ConsoleModel {
    let machine: MachineModel
    private(set) var terminal: OrigamiTerminal?
    /// Why there is no terminal, or why the last input was not taken.
    private(set) var error: String?
    /// The grid the terminal was first made at. The model replays the console's history at that size and
    /// does not reflow it, so it must be the view's real size.
    private(set) var firstAttach: (rows: Int, cols: Int)?
    var anchor: (row: Int, col: Int)?
    var head: (row: Int, col: Int)?
    var hasSelection: Bool { if let a = anchor, let h = head { return a != h } else { return false } }
    weak var detachedWindow: NSWindow?
    /// The person chose this console, clicked in it or typed in it. Until then the keyboard in it is not use,
    /// so a console that came up by itself at a start does not hold the core's switch to the screen.
    var engaged = false
    private var focusOwner: ObjectIdentifier?
    private var reported: [Bool] = []

    init(machine: MachineModel) { self.machine = machine }

    private final class Mapped { weak var view: NSView?; init(_ v: NSView) { view = v } }
    private var views: [Mapped] = []

    /// A view showing this console appears or goes. The newest one that is on screen sizes the terminal.
    func shows(_ view: NSView, _ on: Bool) {
        views.removeAll { $0.view == nil || $0.view === view }
        if on { views.append(Mapped(view)) }
    }

    private func sizes(_ view: NSView) -> Bool {
        let newest = views.last { $0.view?.window?.isVisible == true }?.view
        return newest == nil || newest === view
    }

    /// Make the terminal on first use, at the given grid size, and resize it afterwards. With two views (the
    /// stage and the Console window) only the newest on screen resizes; the other draws what fits.
    func attach(rows: Int, cols: Int, by view: NSView? = nil) {
        let r = UInt16(max(1, min(256, rows))), c = UInt16(max(1, min(512, cols)))
        if let terminal {
            // A view that takes up the kept terminal at its size leaves its scroll position alone.
            let size = terminal.size()
            if (size.rows != r || size.cols != c) && (view.map(sizes) ?? true) { anchor = nil; head = nil; terminal.resize(rows: r, cols: c) }
            return
        }
        guard let session = machine.session else { error = "The machine is not running."; return }
        do {
            terminal = try OrigamiTerminal(machine: session.machine, rows: r, cols: c)
            firstAttach = (Int(r), Int(c))
            error = nil
        } catch let e { error = "\(e)" }
    }

    func detach() { terminal = nil; anchor = nil; head = nil; engaged = false; report() }

    /// The rows a view has to redraw since its own `seen`, or nil for all of them. Each view keeps its
    /// own cursor, since the stage and the Console window draw the same terminal.
    func damage(since seen: inout UInt64) -> [UInt16]? {
        guard let terminal else { return [] }
        let d = terminal.changedSince(since: seen)
        seen = d.sequence
        return d.full ? nil : d.rows
    }

    func focus(_ view: AnyObject, _ on: Bool) {
        let id = ObjectIdentifier(view)
        if on { focusOwner = id } else if focusOwner == id { focusOwner = nil }
        report()
    }

    func report() {
        guard let m = machine.session?.machine else { return }
        let use = [engaged && focusOwner != nil, hasSelection, (terminal?.scrollOffset() ?? 0) > 0, machine.installing]
        if use == reported { return }
        reported = use
        m.setConsoleUse(focused: use[0], selected: use[1], scrolledBack: use[2], waiting: use[3])
    }

    /// Input goes to the core from a serial queue, so a slow core call never holds the main thread and
    /// keys still arrive in order.
    private let sender = DispatchQueue(label: "origami.console.input")

    func send(_ key: OrigamiTerminalKey, shift: Bool = false, ctrl: Bool = false, alt: Bool = false) {
        guard let terminal else { return }
        machine.consoleKeyed()
        sender.async { [weak self] in
            do { try terminal.sendKeyWith(key: key, shift: shift, ctrl: ctrl, alt: alt) } catch { self?.inputFailed(error) }
        }
    }

    func paste(_ text: String) {
        guard let terminal else { return }
        machine.consoleKeyed()
        sender.async { [weak self] in
            do { try terminal.paste(text: text) } catch { self?.inputFailed(error) }
        }
    }

    private nonisolated func inputFailed(_ e: Error) {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.error = "\(e)" } }
    }

    /// Wait until the input sent so far has reached the core; for the self-test.
    func drainInput() { sender.sync {} }
}

/// What a Mac key press sends a serial terminal, or nil for none.
enum ConsoleKeys {
    /// The Option-as-Meta setting: off by default, so Option still types the Mac's own characters.
    static let optionAsMetaKey = "consoleOptionAsMeta"

    struct Mapped: Equatable {
        let key: OrigamiTerminalKey
        var shift = false, ctrl = false, alt = false
    }

    static func key(keyCode: UInt16, chars: String, ignoring: String, flags: NSEvent.ModifierFlags,
                    optionAsMeta: Bool) -> Mapped? {
        // Command chords (Cmd-arrow, Cmd-Backspace, Cmd-C) belong to the app.
        if flags.contains(.command) { return nil }
        let special: OrigamiTerminalKey?
        switch keyCode {
        case 126: special = .up
        case 125: special = .down
        case 124: special = .right
        case 123: special = .left
        case 115: special = .home
        case 119: special = .end
        case 116: special = .pageUp
        case 121: special = .pageDown
        case 114: special = .insert
        case 117: special = .delete
        case 122: special = .function(number: 1)
        case 120: special = .function(number: 2)
        case 99: special = .function(number: 3)
        case 118: special = .function(number: 4)
        case 96: special = .function(number: 5)
        case 97: special = .function(number: 6)
        case 98: special = .function(number: 7)
        case 100: special = .function(number: 8)
        case 101: special = .function(number: 9)
        case 109: special = .function(number: 10)
        case 103: special = .function(number: 11)
        case 111: special = .function(number: 12)
        case 36, 76: special = .enter
        case 51: special = .backspace
        case 48: special = flags.contains(.shift) ? .backTab : .tab
        case 53: special = .escape
        default: special = nil
        }
        let alt = flags.contains(.option) && optionAsMeta
        // The core turns Shift, Control and Meta on these keys into xterm's modified forms.
        let shift = flags.contains(.shift)
        if let special { return Mapped(key: special, shift: shift && special != .backTab, ctrl: flags.contains(.control), alt: alt) }
        let ctrl = flags.contains(.control)
        if ctrl || alt {
            // Control and Meta take one bare key.
            guard let scalar = ignoring.unicodeScalars.first, scalar.value >= 0x20, scalar.value != 0x7f else { return nil }
            return Mapped(key: .text(text: String(scalar)), ctrl: ctrl, alt: alt)
        }
        // Otherwise everything typed, with Option's composed characters, minus control and function-key codes.
        let text = String(String.UnicodeScalarView(chars.unicodeScalars.filter {
            $0.value >= 0x20 && $0.value != 0x7f && !(0xF700...0xF8FF).contains($0.value)
        }))
        return text.isEmpty ? nil : Mapped(key: .text(text: text))
    }
}
