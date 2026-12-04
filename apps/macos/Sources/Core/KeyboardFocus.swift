// Who gets the keyboard when a machine is chosen. A click, an arrow or a shortcut in the library never sends
// the next keys to the guest, unless the person already was in a guest.

import AppKit

@MainActor
enum KeyboardFocus {
    private static var switching = false
    private static var fromGuest = false
    private static var monitor: Any?

    /// A machine is about to be shown because the person chose it. The views it brings up leave the
    /// keyboard alone until the person gives it to one, with a click or Return, or does something else.
    static func beginSwitch() {
        if monitor == nil {
            monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .leftMouseDown, .rightMouseDown]) { event in
                MainActor.assumeIsolated { switching = false }
                return event
            }
        }
        switching = true
        let window = NSApp.keyWindow ?? NSApp.mainWindow ?? NSApp.windows.first { $0.isVisible }
        fromGuest = window?.firstResponder is MachineView
    }

    /// The person gave the keyboard to a machine: later views may take it as they appear.
    static func given() { switching = false }

    /// Whether a display or console view that has just appeared may take the keyboard.
    static func newViewMayTake() -> Bool { !switching || fromGuest }
}
