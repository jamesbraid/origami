// The versions of the app's parts and the facts about this computer, which the core reads by
// running programs: read once, off the main actor, for About, Diagnostics and a failed start's details.

import AppKit

@MainActor
final class Facts: ObservableObject {
    @Published private(set) var versionText: String?
    @Published private(set) var hostText: String?
    /// True for a moment after the versions were copied, by whichever route.
    @Published private(set) var copied = false
    private var copies = 0
    private var loading = false
    private var waiting: [@MainActor () -> Void] = []

    /// Reads them if they are not read yet; `then` runs once they are in.
    func load(_ core: OrigamiCore, then: (@MainActor () -> Void)? = nil) {
        if let then {
            if versionText != nil { then(); return }
            waiting.append(then)
        }
        guard versionText == nil, !loading else { return }
        loading = true
        Task {
            let read = await Task.detached { (core.versionText(), core.hostText()) }.value
            versionText = read.0
            hostText = read.1
            loading = false
            let run = waiting
            waiting = []
            run.forEach { $0() }
        }
    }

    /// Says Copied: About shows it and VoiceOver is told, which the button's label would otherwise hide.
    func flashCopied() {
        copied = true
        copies += 1
        let mine = copies
        NSAccessibility.post(element: NSApp as Any, notification: .announcementRequested, userInfo: [
            .announcement: ui(.copied), .priority: NSAccessibilityPriorityLevel.high.rawValue,
        ])
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
            MainActor.assumeIsolated { if self?.copies == mine { self?.copied = false } }
        }
    }

    /// The parts, one `Name version` line each, as About lists them.
    var components: String? { versionText.map { origamiComponentLines(versionText: $0) } }

    /// A start failure's details with the versions after them; others keep theirs.
    func details(_ details: String?, failed: Bool) -> String? {
        guard failed, let versionText else { return details }
        return origamiDetailsWithVersions(details: details ?? "", versionText: versionText)
    }
}

extension AppModel {
    /// Puts the version text on the pasteboard once it is read; `then` runs after.
    func copyVersionInformation(then: @escaping @MainActor () -> Void = {}) {
        guard let core = host?.core else { return }
        facts.load(core) { [self] in
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(facts.versionText ?? "", forType: .string)
            facts.flashCopied()
            then()
        }
    }

    /// Diagnostics' groups: the versions and this computer, then the selected machine.
    func diagnosticsGroups(for machine: MachineModel?) -> [OrigamiDiagnosticsGroup] {
        origamiDiagnosticsGroups(
            versionText: facts.versionText ?? "", hostText: facts.hostText ?? "",
            machine: machine.map { OrigamiDiagnosticsGroup(title: $0.name, text: diagnosticsReport($0)) })
    }
}

/// A file in the selected machine's logs folder, to reveal that folder with. Starting a machine makes its logs, so it
/// looks again when the machine or its state changes, off the main actor, not on every refresh.
@MainActor
final class LogsProbe: ObservableObject {
    @Published private(set) var file: URL?
    private var seen = ""

    func look(for machine: MachineModel?, in app: AppModel) {
        let now = machine.map { "\($0.id)|\($0.word)" } ?? ""
        guard now != seen else { return }
        seen = now
        file = nil
        guard let machine else { return }
        let dir = app.root.appendingPathComponent(machine.name)
        Task {
            let found = await Task.detached {
                ["runner.log", "serial.log"].map { dir.appendingPathComponent("logs/\($0)") }
                    .first { FileManager.default.fileExists(atPath: $0.path) }
            }.value
            if seen == now { file = found }
        }
    }
}

/// A menu word in Title Case, as macOS menus write them; the core words it in sentence case.
func menuTitle(_ sentence: String) -> String {
    sentence.split(separator: " ", omittingEmptySubsequences: false)
        .map { $0.prefix(1).uppercased() + $0.dropFirst() }.joined(separator: " ")
}
