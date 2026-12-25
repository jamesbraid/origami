// What the views observe: a MachineModel per library machine and the AppModel
// that owns them. The core's observer reports changes, so nothing polls; its
// blocking calls (start, stop) run on a background queue.

import AppKit
import Combine
import SwiftUI

enum MachineState: Equatable {
    case stopped, starting, running, noPicture, stopping
    case stoppedUnexpectedly, leftRunning, paused
    /// Made by an older Origami; it cannot start until it is upgraded.
    case needsUpgrade

    var isActive: Bool { self != .stopped && self != .stoppedUnexpectedly && self != .needsUpgrade }

    /// What the core calls this state, before the install guide and unreadable machines are told apart.
    var shown: OrigamiShownState {
        switch self {
        case .stopped: return .stopped
        case .starting: return .starting
        case .running: return .running
        case .noPicture: return .noPicture
        case .stopping: return .saving
        case .stoppedUnexpectedly: return .exited
        case .leftRunning: return .leftRunning
        case .paused: return .paused
        case .needsUpgrade: return .needsUpgrade
        }
    }

    /// The core's word for the state.
    var word: String { origamiStateLabel(state: shown).word }
}

/// A core error that reached the app as an operation's failure rather than a thrown one.
struct InfoError: Error { let info: OrigamiErrorInfo }

enum PointerMode: String { case follow, capture }

/// How long a running machine may show nothing before the view says so.
let noPictureTimeout: TimeInterval = 90

@MainActor
final class MachineModel: ObservableObject, Identifiable {
    private(set) var record: MachineRecord
    private let host: CoreHost
    var coreHost: CoreHost { host }
    /// Opened on first use; nil until then.
    private(set) var session: MachineSession?
    @Published private(set) var state: MachineState = .stopped
    /// Set while a power action runs ("Starting…", "Saving…", "Resetting…").
    @Published private(set) var busy: String?
    @Published private(set) var picture: (width: Int, height: Int)?
    @Published var pointerMode: PointerMode { didSet { if oldValue != pointerMode { refresh() } } }
    @Published private(set) var captured = false
    /// Whether the core reports this machine's sound as muted on the host.
    @Published private(set) var muted = false
    /// The capture hint shows until this moment.
    @Published private(set) var hudUntil: Date?
    @Published private(set) var failure: String?
    /// Why the last start or move to another engine failed, in the core's words, until the next start.
    @Published private(set) var startError: OrigamiErrorInfo?
    /// Why the core would refuse a start now, as of the last listing or refresh; nil when it would not.
    @Published private(set) var startProblem: OrigamiStartProblem?
    /// The core's words for a machine paused because its disk is full, until it runs again.
    @Published private(set) var diskFull: String?
    @Published var installing = false { didSet { if oldValue != installing { console().report() } } }
    @Published private(set) var stage: OrigamiStage?
    @Published var consolePanel: Bool { didSet { AppModel.defaults.set(consolePanel, forKey: "consolePanel:\(record.key)") } }
    /// The panel shows only for a machine with a screen; for one without, the console is the whole stage.
    var panelShown: Bool { consolePanel && stage?.hasScreen == true }
    /// The panel's saved height; it changes half a second after the last drag, not on every layout pass.
    private(set) var panelHeight: CGFloat = 220
    private var heightSave: DispatchWorkItem?
    func panelResized(_ h: CGFloat) {
        heightSave?.cancel()
        let key = "consolePanelHeight:\(record.key)"
        let item = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.panelHeight = h; AppModel.defaults.set(Double(h), forKey: key) }
        }
        heightSave = item
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: item)
    }
    /// The bar under the picture, from the core; nil unless the machine runs.
    @Published private(set) var statusBar: OrigamiStatusBar?
    @Published private(set) var hasPicture = false
    /// The emulator is up (the first starting stage).
    @Published private(set) var emulatorUp = false

    weak var view: MachineView?
    /// Sizes the window for this machine's picture; the View menu's scales go through it.
    weak var fitter: FitView?
    private(set) var consoleModel: ConsoleModel?
    func console() -> ConsoleModel {
        if let c = consoleModel { return c }
        let c = ConsoleModel(machine: self); consoleModel = c; return c
    }
    func openSession() throws -> MachineSession { try open() }
    private(set) var startedAt: Date?
    private var expectedStop = false
    private var noPictureTimer: DispatchWorkItem?
    var id: String { record.key }
    var name: String { record.name }

    /// The state a person sees: the core's list of them, with the guide and unreadable machines told apart.
    var shown: OrigamiShownState {
        if state == .needsUpgrade { return .needsUpgrade }
        if record.problem != nil { return .cantOpen }
        if installing && (state == .starting || state == .running) { return .installing }
        return state.shown
    }
    var word: String { origamiStateLabel(state: shown).word }
    var tone: OrigamiTone { origamiStateLabel(state: shown).tone }
    /// The library row's second line.
    var line: OrigamiLibraryLine { origamiLibraryLineFor(state: shown, model: record.modelName) }
    /// The row's tooltip and accessibility label.
    var rowDescription: String {
        origamiRowDescriptionFor(state: shown, name: name, model: record.modelName, os: record.systemDisk)
    }

    init(summary: OrigamiMachineSummary, host: CoreHost, defaultPointer: PointerMode) {
        record = MachineRecord(summary)
        self.host = host
        pointerMode = defaultPointer
        consolePanel = AppModel.defaults.bool(forKey: "consolePanel:\(summary.key)")
        let saved = AppModel.defaults.double(forKey: "consolePanelHeight:\(summary.key)")
        if saved > 0 { panelHeight = CGFloat(saved) }
        refresh(summary: summary)
    }

    // MARK: state

    /// Take in a library summary: what the machine was before this app opened it.
    func refresh(summary: OrigamiMachineSummary) {
        record = MachineRecord(summary)
        if summary.needsUpgrade { set(.needsUpgrade); return }
        if state == .needsUpgrade { set(.stopped) }
        if session == nil {
            let problem = Self.lasting(summary.startProblem)
            if startProblem != problem { startProblem = problem }
            // The core lists a machine another process runs as left running.
            if summary.state == .leftRunning { set(.leftRunning) }
            else if state == .leftRunning {
                // A machine we found running died while nobody was watching: not a clean stop.
                failure = "The machine stopped while Origami was not watching it."
                set(.stoppedUnexpectedly)
            } else if state != .stoppedUnexpectedly { set(.stopped) }
        }
    }

    /// Only memory and network-mode problems gate Start from a refresh. Running and
    /// in-flight describe the machine's state, which is stale once it stops.
    nonisolated static func lasting(_ p: OrigamiStartProblem?) -> OrigamiStartProblem? {
        guard let p, p.kind == .memory || p.kind == .networkMode else { return nil }
        return p
    }

    private var refreshing = false
    private var refreshAgain = false
    /// The core's view as of the last refresh (Diagnostics and quit read this, never the core itself).
    private(set) var coreView: OrigamiMachineView?
    var isRefreshing: Bool { refreshing }

    /// Ask the core for the machine's state. The core's `view()` can query a live emulator, so it is
    /// read on a background queue and the result applied here; overlapping requests coalesce.
    func refresh() {
        guard let machine = session?.machine else { return }
        if refreshing { refreshAgain = true; return }
        refreshing = true
        let (follows, captured, epoch) = (pointerMode == .follow, self.captured, surfaceEpoch)
        DispatchQueue.global(qos: .utility).async {
            let view = machine.view()
            let problem = Self.lasting(machine.startProblem())
            let bar = machine.statusBar(follows: follows, captured: captured, platform: thisPlatform)
            let stage = machine.stage(platform: thisPlatform)
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.refreshing = false
                    // A stage read that began before the person's last choice is stale; the next refresh reads again.
                    self.apply(view, stage: epoch == self.surfaceEpoch ? stage : self.stage)
                    if self.statusBar != bar { self.statusBar = bar }
                    if self.startProblem != problem { self.startProblem = problem }
                    if self.refreshAgain { self.refreshAgain = false; self.refresh() }
                }
            }
        }
    }

    func apply(_ view: OrigamiMachineView, stage readStage: OrigamiStage? = nil) {
        coreView = view
        if muted != view.hostAudioMuted { muted = view.hostAudioMuted }
        session?.setHead(from: view)
        let head = view.heads.first
        let active = head?.active ?? false
        if hasPicture != active { hasPicture = active }
        if active, let head, picture?.width != Int(head.width) || picture?.height != Int(head.height) {
            picture = (Int(head.width), Int(head.height))
        }
        if let e = view.startError, startError != e { startError = e }
        else if view.startError == nil, startError?.kind == .notMoved { startError = nil }
        let full = view.problem == .diskWriteNoSpace ? view.lastError : nil
        if diskFull != full { diskFull = full }
        let up = view.state == .running || view.state == .paused
        if emulatorUp != up { emulatorUp = up }
        // What the stage shows means nothing while the emulator is down.
        let shownStage = up ? readStage : nil
        if stage != shownStage { stage = shownStage }
        consoleModel?.report()
        let next: MachineState
        if busy == "Saving…" || busy == "Stopping…" || view.state == .stopping {
            next = .stopping
        } else if view.state == .paused && up {
            next = .paused
        } else if busy == "Starting…" || view.state == .starting {
            next = .starting
        } else if up {
            let waited = startedAt.map { Date().timeIntervalSince($0) } ?? .infinity
            // The core says when the stage shows the console; it is shown whatever the picture does.
            if active || stage?.surface == .console { next = .running }
            else if waited > noPictureTimeout { next = .noPicture }
            else { next = .starting; scheduleNoPictureCheck() }
        } else if state == .stoppedUnexpectedly && !expectedStop && !Self.endedCleanly(view) {
            next = state   // sticky: a start error or a crash stays until the next start
        } else if [.starting, .running, .noPicture, .leftRunning, .paused].contains(state) && !expectedStop && busy == nil {
            // It ended on its own, and the core says how: a guest that powered itself off, or a stop
            // something asked for, is clean; a crash or an engine that left no word is not.
            switch view.exitReason {
            case .guestPoweredOff, .hostStopped:
                next = .stopped
            case nil where view.state == .exited:
                // The core has the machine ended but not yet why: look again rather than guess.
                next = state
                scheduleNoPictureCheck()
            default:
                failure = Self.exitSentence(view)
                next = .stoppedUnexpectedly
            }
        } else {
            next = .stopped
        }
        if next == .stopped && Self.endedCleanly(view) { failure = nil }   // an earlier guess that it crashed no longer stands
        set(next)
    }

    /// The core says the machine ended on the guest's or the host's own account, whatever was thought before.
    nonisolated static func endedCleanly(_ v: OrigamiMachineView) -> Bool {
        guard v.state == .exited, v.lastError == nil else { return false }
        return v.exitReason == .guestPoweredOff || v.exitReason == .hostStopped
    }

    /// What to tell the person about an emulator that ended badly, in the core's words where it has them.
    nonisolated static func exitSentence(_ v: OrigamiMachineView) -> String {
        if let e = v.lastError, !e.isEmpty { return e }
        let how = v.exitDetail.map { " (\($0))" } ?? ""
        switch v.exitReason {
        case .crashed?: return "The emulator crashed\(how)."
        case .runnerError?: return "The emulator's runner ended without saying why\(how)."
        default: return v.exitCode.map { "The emulator exited with code \($0)." } ?? "The emulator stopped without being asked."
        }
    }

    private func set(_ next: MachineState) {
        guard state != next else { return }
        state = next
        // The terminal lives while the machine runs; a stop drops it, and a new start makes a fresh one.
        if next == .stopping || !next.isActive { consoleModel?.detach() }
    }

    private func scheduleNoPictureCheck() {
        guard noPictureTimer == nil else { return }
        let item = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.noPictureTimer = nil; self?.refresh() }
        }
        noPictureTimer = item
        DispatchQueue.main.asyncAfter(deadline: .now() + 1, execute: item)
    }

    // MARK: upgrade

    @Published private(set) var upgrading = false
    @Published private(set) var upgradeError: OrigamiErrorInfo?

    /// Run the core's upgrade off the main thread. The core's library event makes the listing show the result;
    /// `prom` and `ioProm` are firmware files the person chose instead of a download.
    func upgrade(prom: String? = nil, ioProm: String? = nil, done: (@MainActor (Bool) -> Void)? = nil) {
        guard record.needsUpgrade, !upgrading else { return }
        upgrading = true
        upgradeError = nil
        let (host, key) = (host, record.key)
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { try host.core.upgradeMachineWith(key: key, prom: prom, ioProm: ioProm) }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.upgrading = false
                    switch result {
                    case .success: done?(true)
                    case .failure(let e): self.upgradeError = Self.info(of: e); done?(false)
                    }
                }
            }
        }
    }

    /// An error as the core's value: its plain sentence, technical detail and fix.
    nonisolated static func info(of error: Error) -> OrigamiErrorInfo {
        if let c = error as? CoreError { return origamiErrorInfo(error: c) }
        if let i = error as? InfoError { return i.info }
        return OrigamiErrorInfo(kind: .internal, message: error.localizedDescription, detail: nil, fix: OrigamiErrorFix.none)
    }

    // MARK: power

    var canStart: Bool { (state == .stopped || state == .stoppedUnexpectedly || state == .leftRunning) && startProblem == nil }
    var canRemove: Bool { state == .stopped || state == .stoppedUnexpectedly || state == .needsUpgrade }
    var canStop: Bool { [.starting, .running, .noPicture, .leftRunning, .paused].contains(state) && busy == nil }
    var isRunning: Bool { [.starting, .running, .noPicture, .stopping, .leftRunning, .paused].contains(state) }
    var isUp: Bool { state == .running || state == .paused }

    /// For tests: a start that failed with `message`.
    func openForTest() { _ = try? open() }

    func failStartForTest(_ message: String) {
        busy = "Starting…"; set(.starting)
        finished(NSError(domain: "origami", code: 1, userInfo: [NSLocalizedDescriptionKey: message]), failureState: .stoppedUnexpectedly, done: nil)
    }

    /// For tests: a start that failed with the core's own error, fix and detail included.
    func failStartForTest(_ info: OrigamiErrorInfo) {
        busy = "Starting…"; set(.starting)
        finished(InfoError(info: info), failureState: .stoppedUnexpectedly, done: nil)
    }

    /// For tests: pretend the UI is stale.
    func injectStaleState(_ s: MachineState) { set(s) }

    /// Open the machine with the core and wire its frame plane.
    private func open() throws -> MachineSession {
        if let session { return session }
        let machine = try host.core.openMachine(key: record.key)
        let s = MachineSession(machine: machine)
        session = s
        return s
    }

    /// Run `work` off the main thread; `done` runs on it afterwards. A failure
    /// leaves `failureState` (a start that failed shows its error, not "Stopped").
    private func background(_ title: String, failureState: MachineState? = nil,
                            _ work: @escaping @Sendable (MachineSession) throws -> Void,
                            done: (@MainActor (Error?) -> Void)?) {
        busy = title
        do {
            let s = try open()
            DispatchQueue.global(qos: .userInitiated).async {
                var error: Error?
                do { try work(s) } catch let e { error = e }
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self.finished(error, failureState: failureState, done: done) }
                }
            }
        } catch {
            finished(error, failureState: failureState, done: done)
        }
    }

    private func finished(_ error: Error?, failureState: MachineState?, done: (@MainActor (Error?) -> Void)?) {
        busy = nil
        // Stopping a machine that has already ended is not a failure.
        if let e = error as? CoreError, case .NotRunning = e { expectedStop = false; refresh(); done?(nil); return }
        if let error {
            let info = Self.info(of: error)
            failure = info.message
            startError = failureState == nil ? startError : info
            expectedStop = false
            if let failureState { set(failureState) }
        }
        refresh()
        done?(error)
        if let queued = pendingStop {
            pendingStop = nil
            stop(force: queued.force, done: { e in for d in queued.done { d?(e) } })
        }
    }

    /// Wait for an operation; a failure becomes the thrown error.
    private nonisolated static func finish(_ op: OrigamiOperation) throws {
        if case .failed(_, let message) = op.wait(timeoutMs: nil) {
            throw InfoError(info: op.failure() ?? OrigamiErrorInfo(kind: .engine, message: message, detail: nil, fix: OrigamiErrorFix.none))
        }
    }

    /// `engine` is the one to start on and move to, with its own part for each of `standIns` for this run.
    func start(on engine: String? = nil, standIns: [String] = [], done: (@MainActor (Error?) -> Void)? = nil) {
        guard canStart, busy == nil else { done?(nil); return }
        failure = nil
        startError = nil
        expectedStop = false
        startedAt = Date()
        noPictureTimer?.cancel(); noPictureTimer = nil
        set(.starting)
        background("Starting…", failureState: .stoppedUnexpectedly, { s in
            // A machine left running is already up: attach, don't start it again.
            let now = s.machine.view().state
            if now == .running || now == .starting { return }
            // The core's own refusal, in its words, if the list the button read was stale.
            if let p = s.machine.startProblem() {
                throw InfoError(info: OrigamiErrorInfo(kind: .busy, message: p.message, detail: nil, fix: OrigamiErrorFix.none))
            }
            try Self.finish(try s.machine.startOn(engine: engine, standIns: standIns))
        }, done: done)
    }

    private var pendingStop: (force: Bool, done: [(@MainActor (Error?) -> Void)?])?

    /// Always calls `done`. A stop asked for while another action runs waits for
    /// it, then runs; a force stop does not wait.
    func stop(force: Bool = false, done: (@MainActor (Error?) -> Void)? = nil) {
        guard isRunning else { done?(nil); return }
        if let busy, !(force && busy != "Stopping…") {
            var queued = pendingStop ?? (force: force, done: [])
            queued.force = queued.force || force
            queued.done.append(done)
            pendingStop = queued
            return
        }
        expectedStop = true
        set(.stopping)
        background(force ? "Stopping…" : "Saving…", { s in
            try Self.finish(try s.machine.stop(how: force ? .force : .clean))
        }, done: done)
    }

    func reset(done: (@MainActor (Error?) -> Void)? = nil) {
        guard state == .running || state == .starting, busy == nil else { done?(nil); return }
        startedAt = Date()
        background("Resetting…", { s in try s.machine.control(control: .reset) }, done: done)
    }

    func pause(done: (@MainActor (Error?) -> Void)? = nil) {
        guard state == .running, busy == nil else { done?(nil); return }
        background("Pausing…", { s in try s.machine.control(control: .pause) }, done: done)
    }

    func resume(done: (@MainActor (Error?) -> Void)? = nil) {
        guard state == .paused, busy == nil else { done?(nil); return }
        background("Resuming…", { s in try s.machine.control(control: .resume) }, done: done)
    }

    /// Silence the machine's sound here, or bring it back. The guest's sound hardware is untouched.
    func toggleMute(done: @escaping @MainActor (Error?) -> Void) {
        guard let machine = session?.machine, isUp else { done(nil); return }
        let next = !muted
        DispatchQueue.global(qos: .userInitiated).async {
            var failure: Error?
            do { try machine.setHostAudioMuted(muted: next) } catch let e { failure = e }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    // The core's view says what happened; read it now rather than at the next poll.
                    if failure == nil { self.refresh() }
                    done(failure)
                }
            }
        }
    }

    /// Save the machine's screen to `url` as a PNG.
    func screenshot(to url: URL, done: @escaping @MainActor (Error?) -> Void) {
        guard let s = session, state == .running || state == .paused else { done(ScreenshotError.noPicture); return }
        let ppm = FileManager.default.temporaryDirectory.appendingPathComponent("origami-\(UUID().uuidString).ppm")
        DispatchQueue.global(qos: .userInitiated).async {
            var failure: Error?
            do {
                try s.machine.screendump(head: 0, path: ppm.path)
                try Screenshot.writePNG(fromPPM: ppm, to: url)
            } catch let e { failure = e }
            try? FileManager.default.removeItem(at: ppm)
            DispatchQueue.main.async { MainActor.assumeIsolated { done(failure) } }
        }
    }

    // MARK: pointer

    /// Called by the display view whenever it captures or releases.
    func captureChanged(_ now: Bool) {
        captured = now
        hudUntil = now ? Date().addingTimeInterval(3) : nil
        refresh()
    }

    func capture() { view?.beginCapture() }
    func release() { view?.endCapture() }


    private var surfaceEpoch = 0
    func showSurface(_ surface: OrigamiSurface) {
        guard let machine = session?.machine else { return }
        if surface == .console { console().engaged = true; release() }
        machine.showSurface(surface: surface)
        surfaceEpoch += 1
        stage?.surface = surface
        refresh()
    }

    func screenReadyShown() {
        session?.machine.screenReadyShown()
        stage?.screenReady = false
    }

    func consoleKeyed() { session?.machine.consoleKeyed() }
}


@MainActor
final class AppModel: ObservableObject {
    let host: CoreHost?
    let launchError: String?
    /// The versions and the host, read once off the main actor.
    let facts = Facts()
    @Published private(set) var root: URL
    @Published private(set) var models: [MachineModel] = []
    /// Which machine each window shows; the core owns the rules.
    let workspace = OrigamiWorkspace()
    /// The library window's selection, and the machines that have a window of their own.
    @Published private(set) var selected: String?
    @Published private(set) var machineWindows: [OrigamiMachineWindow] = []
    /// The window commands act on: the library's, or the machine window last made key.
    @Published private(set) var focus = origamiLibraryWindow()
    /// Whether Close can act on the key window, which the library window never allows.
    @Published private(set) var closable = false
    @Published var sidebarVisible = true { didSet { if oldValue != sidebarVisible { workspace.setSidebarShown(shown: sidebarVisible); saveWorkspace() } } }
    /// Window-opening requests the scene turns into windows.
    @Published var wantSettings = false
    @Published var wantNewMachine = false
    /// The Settings pane to open on, once; Choose a disk opens Drives.
    var settingsPane: MachineSettings.Pane = .general
    /// The machine whose install set-up sheet shows; the guide takes over the sidebar once the install starts.
    @Published var installSheet: String?
    /// The machine whose install guide is running, once its set-up is done.
    @Published var guideKey: String?
    /// The sidebar shows that guide in place of the library.
    @Published var sidebarGuide = false
    /// A disk image dropped on the library, for New machine to start from.
    @Published var droppedDisk: URL?
    /// Shows one of the core's alerts and returns the index of the button pressed. Tests answer it themselves.
    var present: (_ alert: OrigamiAlert) -> Int = { Alerts.run($0) }
    /// The core's prompt for a running install, with its own text for a quit or a window close; true to stop it.
    /// Return keeps installing, Escape too. Tests answer it themselves.
    var confirmStopInstall: (_ quitting: Bool) -> Bool = { quitting in
        let t = origamiInstallTexts()
        let alert = NSAlert()
        alert.messageText = t.quitHeading
        alert.informativeText = quitting ? t.quitText : t.windowText
        alert.addButton(withTitle: quitting ? t.stopAndQuit : t.stopAndClose)
        alert.addButton(withTitle: t.keep)
        alert.buttons[0].keyEquivalent = ""
        alert.buttons[1].keyEquivalent = "\r"
        return alert.runModal() == .alertFirstButtonReturn
    }
    var openFolderPanel: () -> URL? = {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.message = ui(.chooseTheFolderThatHoldsYourMachines)
        return panel.runModal() == .OK ? panel.url : nil
    }
    /// Where screenshots go: the Pictures folder.
    var screenshotFolder = FileManager.default.urls(for: .picturesDirectory, in: .userDomainMask).first
        ?? FileManager.default.homeDirectoryForCurrentUser

    /// A toast over the window, with an action that shows a file when there is one.
    struct Notice: Equatable { let text: String; let reveal: URL?; var action: String?; var screenOf: String?; var showMachine: String? }
    @Published private(set) var notice: Notice?

    func announce(_ text: String, reveal: URL? = nil, action: String? = nil, screenOf: String? = nil, showMachine: String? = nil) {
        let n = Notice(text: text, reveal: reveal, action: action, screenOf: screenOf, showMachine: showMachine)
        notice = n
        DispatchQueue.main.asyncAfter(deadline: .now() + Double(Tokens.Motion.toastMs) / 1000) { MainActor.assumeIsolated { if self.notice == n { self.notice = nil } } }
    }

    /// One of the core's toasts.
    func toast(_ kind: OrigamiToastKind, reveal: URL? = nil, screenOf: String? = nil, showMachine: String? = nil) {
        let t = origamiToast(kind: kind, platform: thisPlatform)
        announce(t.text, reveal: reveal, action: reveal == nil && screenOf == nil && showMachine == nil ? nil : t.action,
                 screenOf: screenOf, showMachine: showMachine)
    }

    func showScreen(of key: String) {
        models.first { $0.id == key }?.showSurface(.screen)
        notice = nil
    }

    func screenshotURL(for machine: String) -> URL {
        let f = DateFormatter(); f.dateFormat = "yyyy-MM-dd 'at' HH.mm.ss"; f.locale = Locale(identifier: "en_US_POSIX")
        return screenshotFolder.appendingPathComponent("\(machine) \(f.string(from: Date())).png")
    }
    var openWindow: ((String) -> Void)?
    var openConsole: ((String) -> Void)?
    var openMachineWindow: ((String) -> Void)?
    /// Machine windows restored at launch, for the main window to open once it has a scene to ask.
    var pendingWindows: [String] = []
    /// Whether the CPU panel is shown; hidden, nothing is polled.
    @Published var showsCpu = false

    private var forwards: [AnyCancellable] = []
    /// A change in the versions or the host redraws what shows them: a failed start's details, for one.
    private var factsForward: AnyCancellable?
    private var watchdog: Timer?
    static let defaults = UserDefaults.standard

    init(root: URL) {
        self.root = root
        var h: CoreHost?
        var err: String?
        do {
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            h = try CoreHost(libraryRoot: root.path)
        } catch let e { err = "\(e)" }
        host = h
        launchError = err
        h?.onChange = { [weak self] keys, library in self?.changed(keys, library: library) }
        factsForward = facts.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        if let h { CoreCommands.load(h.core); facts.load(h.core) }
        rescanNow()
        restoreWorkspace()
        watchWindows()
        // A safety net for an exit the core does not announce: look at machines that should be
        // up every two seconds. Machines at rest cost nothing.
        watchdog = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.checkLiveness() }
        }
    }

    var defaultPointer: PointerMode {
        PointerMode(rawValue: AppModel.defaults.string(forKey: "pointerMode") ?? "") ?? .follow
    }

    /// The machine the focused window shows: the library's selection, or the machine window's machine.
    var active: String? { workspace.selection(window: focus) }
    var current: MachineModel? { models.first { $0.id == active } }
    /// What the library window selects, shown or not.
    var selectedModel: MachineModel? { models.first { $0.id == selected } }
    func windowOf(_ key: String) -> UInt32? { machineWindows.first { $0.key == key }?.window }
    func model(named name: String) -> MachineModel? { models.first { $0.name == name } }

    // MARK: library and events

    /// Re-read the library on a background queue; the models change only if it did.
    func rescan() {
        guard let host else { return }
        scanIssued += 1
        let n = scanIssued
        DispatchQueue.global(qos: .utility).async {
            let found = try? host.core.listMachines()
            DispatchQueue.main.async { MainActor.assumeIsolated { if let found { self.applyListing(found, issued: n) } } }
        }
    }

    /// Listings are numbered when asked for; one that was asked for before the newest applied one is dropped.
    private var scanIssued = 0, scanApplied = 0
    private func applyListing(_ summaries: [OrigamiMachineSummary], issued: Int, force: Bool = false) {
        guard issued > scanApplied else { return }
        scanApplied = issued
        apply(summaries, force: force)
    }

    /// The same on the calling thread, for callers that need the answer now.
    func rescanNow() {
        if let host, let found = try? host.core.listMachines() { scanIssued += 1; applyListing(found, issued: scanIssued) }
    }

    private var lastSummaries: [OrigamiMachineSummary]?

    private func apply(_ summaries: [OrigamiMachineSummary], force: Bool = false) {
        guard let host, force || summaries != lastSummaries else { return }
        lastSummaries = summaries
        var next: [MachineModel] = []
        for s in summaries {
            if let existing = models.first(where: { $0.id == s.key }) {
                existing.refresh(summary: s)
                next.append(existing)
            } else {
                next.append(MachineModel(summary: s, host: host, defaultPointer: defaultPointer))
            }
        }
        if next.map(\.id) != models.map(\.id) {
            models = next
            // A change in any machine redraws what shows the app's state: menus, toolbar.
            forwards = models.map { m in m.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() } }
            stateWatchers = models.flatMap { m -> [AnyCancellable] in
                let stopped = m.$state.removeDuplicates().dropFirst().sink { [weak self, weak m] now in
                    if now == .stoppedUnexpectedly, let m { self?.stoppedOutOfSight(m) }
                }
                let full = m.$diskFull.removeDuplicates().compactMap { $0 }.sink { [weak self] text in self?.announce(text) }
                return [stopped, full]
            }
        }
        syncWorkspace()
    }

    private var stateWatchers: [AnyCancellable] = []

    // MARK: selection and windows

    /// The core is told the rows in order, with which are up; it moves the selection off a machine that went.
    private func syncWorkspace() {
        let before = workspace.machineWindows()
        let gone = workspace.libraryChanged(rows: models.map { OrigamiWorkspaceRow(key: $0.id, running: $0.isRunning) })
        for w in gone {
            guard let key = before.first(where: { $0.window == w })?.key else { continue }
            machineNS[key]?.window?.close(); machineNS[key] = nil
        }
        publishWorkspace()
        if !gone.isEmpty { saveWorkspace() }
    }

    private func publishWorkspace() {
        if selected != workspace.selection(window: origamiLibraryWindow()) { selected = workspace.selection(window: origamiLibraryWindow()) }
        let windows = workspace.machineWindows()
        if windows != machineWindows { machineWindows = windows }
        if focus != origamiLibraryWindow(), !windows.contains(where: { $0.window == focus }) { focus = origamiLibraryWindow() }
    }

    /// Show the machine in the library window, as the core's selection says.
    func select(_ id: String) {
        _ = workspace.select(window: origamiLibraryWindow(), key: id)
        afterSelect()
    }

    /// A click, an arrow or a shortcut in the library: the keyboard stays where the person has it.
    func userSelect(_ id: String) {
        KeyboardFocus.beginSwitch()
        select(id)
    }

    /// Row `n` of the library, counting from 1; from a machine window it comes to the library.
    func selectRow(_ n: Int) {
        syncWorkspace()
        KeyboardFocus.beginSwitch()
        raiseLibrary()
        guard workspace.selectIndex(window: origamiLibraryWindow(), n: UInt32(n)) != nil else { return }
        afterSelect(announce: true)
    }

    /// The next (1) or previous (-1) running machine that is not in a window of its own.
    func step(_ delta: Int) {
        syncWorkspace()
        KeyboardFocus.beginSwitch()
        raiseLibrary()
        guard workspace.step(window: origamiLibraryWindow(), delta: Int32(delta)) != nil else { return }
        afterSelect(announce: true)
    }

    private func afterSelect(announce: Bool = false) {
        publishWorkspace()
        // The guide is the sidebar of the machine being installed; any other machine shows the library.
        if guideKey != nil { sidebarGuide = selected == guideKey }
        saveWorkspace()
        if announce, let m = selectedModel {
            Self.speak(origamiShowing(name: m.name, state: m.shown))
        }
    }

    private static func speak(_ text: String) {
        guard let element = NSApp.mainWindow ?? NSApp.keyWindow else { return }
        NSAccessibility.post(element: element, notification: .announcementRequested,
                             userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue])
    }

    /// Return on a row: the machine takes the keyboard, or its window comes forward.
    func activateSelection() {
        guard let key = selected else { return }
        if windowOf(key) != nil { raiseMachineWindow(key); return }
        KeyboardFocus.given()
        if let v = selectedModel?.view { v.window?.makeFirstResponder(v) }
    }

    // MARK: machine windows

    /// A weak hold on each machine window's NSWindow, by the machine's key.
    private var machineNS: [String: WeakWindow] = [:]
    private(set) weak var libraryWindow: NSWindow?
    private final class WeakWindow { weak var window: NSWindow?; init(_ w: NSWindow) { window = w } }

    func openInNewWindow(_ key: String) {
        syncWorkspace()
        guard workspace.openInNewWindow(key: key) != nil else { return }
        publishWorkspace()
        if guideKey == key { sidebarGuide = false }
        saveWorkspace()
        openMachineWindow?(key)
    }

    func raiseMachineWindow(_ key: String) {
        if let w = machineNS[key]?.window { w.makeKeyAndOrderFront(nil) } else { openMachineWindow?(key) }
    }

    func raiseLibrary() {
        if let w = libraryWindow { w.makeKeyAndOrderFront(nil) } else { openWindow?("main") }
    }

    /// Bring the machine back into the library window and show it there, without a question.
    func bringBack(_ key: String) {
        guard let id = windowOf(key) else { return }
        closeNow(window: id)
        select(key)
        raiseLibrary()
    }

    /// A machine window appeared: the scene may have been opened by the system's own restoration, so only a
    /// running machine of the library keeps one.
    func registerMachineWindow(_ key: String, _ window: NSWindow) {
        machineNS[key] = WeakWindow(window)
        syncWorkspace()
        if windowOf(key) == nil {
            guard models.first(where: { $0.id == key })?.isRunning == true, workspace.openInNewWindow(key: key) != nil else {
                machineNS[key] = nil; window.close(); return
            }
            publishWorkspace(); saveWorkspace()
        }
        if NSApp.keyWindow === window, let id = windowOf(key) { focus = id; closable = true }
        guardClose(window) { [weak self] in self?.requestClose(key) }
    }

    func registerLibraryWindow(_ window: NSWindow) {
        libraryWindow = window
        if NSApp.keyWindow === window { focus = origamiLibraryWindow(); closable = false }
        // The library window is the app's: closing it quits, and quitting asks about running machines.
        guardClose(window) { NSApp.terminate(nil) }
    }

    /// The red button runs `action` instead of closing the window.
    private func guardClose(_ window: NSWindow, _ action: @escaping () -> Void) {
        let g = CloseGuard(action)
        closeGuards.append(g)
        window.standardWindowButton(.closeButton).map { $0.target = g; $0.action = #selector(CloseGuard.fire) }
    }
    private var closeGuards: [CloseGuard] = []

    final class CloseGuard: NSObject {
        let action: () -> Void
        init(_ action: @escaping () -> Void) { self.action = action }
        @objc func fire() { action() }
    }

    /// Set once a quit is going ahead: the windows closing with the app are not the person closing them.
    private(set) var terminating = false

    /// A quit is accepted: keep the windows of machines still running, then let the windows go.
    func beginTerminating() {
        saveWorkspace()
        terminating = true
    }

    /// The machine window went away by itself.
    func machineWindowGone(_ key: String) {
        machineNS[key] = nil
        if terminating { return }
        if let id = windowOf(key) { _ = workspace.closeWindow(window: id); publishWorkspace(); saveWorkspace() }
    }

    private func closeNow(window id: UInt32) {
        let keys = workspace.closeWindow(window: id)
        for k in keys { machineNS[k]?.window?.close(); machineNS[k] = nil }
        publishWorkspace()
        saveWorkspace()
    }

    /// Closing a machine window never ends a machine without asking: Keep running, Power off or Cancel.
    func requestClose(_ key: String) {
        guard let id = windowOf(key) else { machineNS[key]?.window?.close(); return }
        if let install = installs[key], installRunning(key) {
            if confirmStopInstall(false) { install.stopInstall { self.closeNow(window: id) } }
            return
        }
        guard let m = models.first(where: { $0.id == key }), m.isRunning else { closeNow(window: id); return }
        let alert = origamiAlert(kind: .closeWindow(name: m.name), platform: thisPlatform)
        let i = present(alert)
        guard alert.buttons.indices.contains(i) else { return }
        switch alert.buttons[i].role {
        case .safe: closeNow(window: id)
        case .destructive: m.stop { [weak self] e in if let e { self?.stopFailed(m, e) } else { self?.closeNow(window: id) } }
        case .cancel: break
        }
    }

    /// File > Close: a machine window asks first; Console, Diagnostics and Settings close as they are.
    func closeKeyWindow() {
        guard let w = NSApp.keyWindow, w !== libraryWindow else { return }
        if let key = machineNS.first(where: { $0.value.window === w })?.key { requestClose(key) } else { w.performClose(nil) }
    }

    /// Which window commands act on, and whether Close can.
    private func watchWindows() {
        NotificationCenter.default.addObserver(forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main) { [weak self] n in
            guard let w = n.object as? NSWindow else { return }
            MainActor.assumeIsolated {
                guard let self else { return }
                if w === self.libraryWindow { self.focus = origamiLibraryWindow() }
                else if let key = self.machineNS.first(where: { $0.value.window === w })?.key, let id = self.windowOf(key) { self.focus = id }
                self.closable = w !== self.libraryWindow && w.styleMask.contains(.closable)
            }
        }
    }

    /// A machine that ended by itself while no window shows it says so, with a way to it.
    private func stoppedOutOfSight(_ m: MachineModel) {
        let viewed = (selected == m.id && windowOf(m.id) == nil) || windowOf(m.id) != nil
        guard !viewed else { return }
        toast(.stoppedUnexpectedly(name: m.name), showMachine: m.id)
    }

    /// Show the machine where it is: raise its window, or select it in the library.
    func show(_ key: String) {
        if windowOf(key) != nil { raiseMachineWindow(key) } else { select(key); raiseLibrary() }
    }

    // MARK: saved state

    static let workspaceKey = "workspace"
    /// Self-tests and documentation pictures get no cross-fade and neither read nor leave the person's saved windows.
    static let underTest = CommandLine.arguments.dropFirst().first.map { $0.hasPrefix("--selftest") || $0 == "--docs-shots" } ?? false

    func saveWorkspace() {
        guard !Self.underTest else { return }
        _ = workspace.libraryChanged(rows: models.map { OrigamiWorkspaceRow(key: $0.id, running: $0.isRunning) })
        AppModel.defaults.set(workspace.state(), forKey: Self.workspaceKey)
    }

    /// Select what was selected and bring back the windows of machines still running; nothing starts.
    private func restoreWorkspace() {
        guard !Self.underTest, let text = AppModel.defaults.string(forKey: Self.workspaceKey) else { return }
        let r = workspace.restore(text: text)
        sidebarVisible = r.sidebar
        pendingWindows = r.windows.map(\.key)
        publishWorkspace()
    }

    /// Re-read every machine that should be running, and the library if one was left running.
    func checkLiveness() {
        for m in models where m.session != nil && m.state.isActive { m.refresh() }
        if models.contains(where: { $0.state == .leftRunning }) { rescan() }
    }

    /// The core said something changed; pull what we show.
    func changed(_ keys: Set<String>, library: Bool) {
        if library { rescan() }
        for k in keys { models.first { $0.id == k }?.refresh() }
    }

    func chooseLibrary(_ url: URL) {
        AppModel.defaults.set(url.path, forKey: "libraryRoot")
        useLibrary(url)
    }

    /// Switch the library now. Machines running from the old folder keep running in the core.
    func useLibrary(_ url: URL) {
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        host?.core.setLibraryRoot(libraryRoot: url.path)
        root = url
        rescanNow()
    }

    /// The Input preference changed: every machine follows it at once.
    func defaultPointerChanged() { for m in models { m.pointerMode = defaultPointer } }

    // MARK: commands

    /// `target` is the machine a window's own toolbar acts on; menus and shortcuts use the focused window's.
    func isEnabled(_ command: CommandID, on target: MachineModel? = nil) -> Bool {
        let m = target ?? current
        switch command {
        case .start: return m?.canStart ?? false
        case .powerOff: return (m?.canStop ?? false) && m?.state != .starting
        case .cancelStart: return m?.state == .starting
        case .cpuLoad: return m?.state == .running
        case .forceQuit: return m?.isRunning ?? false
        case .reset: return (m?.state == .running)
        case .pause: return m?.state == .running
        case .resume: return m?.state == .paused
        case .mute: return m?.isUp ?? false
        case .screenshot: return (m?.state == .running || m?.state == .paused) && m?.busy == nil
        case .captureInput: return m?.state == .running && !(m?.captured ?? false)
        case .followMouse: return m != nil
        case .settings: return m != nil && m?.state != .needsUpgrade
        case .installIrix: return m?.record.runsIrix == true && (m?.state == .stopped || m?.state == .stoppedUnexpectedly)
        case .diagnostics, .copyVersions: return host != nil
        case .showInFinder: return m != nil
        case .remove: return m.map { $0.canRemove } ?? false
        case .closeWindow: return closable
        case .nextMachine, .previousMachine: return models.contains { $0.isRunning && windowOf($0.id) == nil }
        case .openInNewWindow: return selected != nil && focus == origamiLibraryWindow()
        case .fit, .actualSize, .pointScale, .doubleScale: return m?.state == .running
        case .console: return m.map { $0.isUp && $0.stage?.hasScreen == true && !$0.panelShown } ?? false
        case .consolePanel: return m.map { $0.isUp && $0.stage?.hasScreen == true } ?? false
        case .consoleWindow: return m?.isUp ?? false
        case .newMachine: return host != nil
        case .pasteAsTyping: return false
        case .chooseLibrary, .showLibrary, .library, .keyboardShortcuts: return true
        }
    }

    /// Ask with the core's alert; true when the answer is a button that does the thing.
    func confirmed(_ kind: OrigamiAlertKind) -> Bool {
        let alert = origamiAlert(kind: kind, platform: thisPlatform)
        let i = present(alert)
        return alert.buttons.indices.contains(i) && alert.buttons[i].role == .destructive
    }

    func invoke(_ command: CommandID, on target: MachineModel? = nil) {
        guard isEnabled(command, on: target) else { return }
        let m = target ?? current
        switch command {
        case .start: m?.start()
        case .powerOff:
            if let m, confirmed(.powerOff(name: m.name)) {
                m.stop { [weak self, weak m] e in if let e, let m { self?.stopFailed(m, e) } }
            }
        case .forceQuit:
            if let m, confirmed(.forceQuit(name: m.name)) { m.stop(force: true) }
        case .reset:
            if let m, confirmed(.reset(name: m.name)) { m.reset() }
        case .pause: m?.pause()
        case .resume: m?.resume()
        case .mute: m?.toggleMute { [weak self] e in if let e { self?.announce(Self.sentence(of: e)) } }
        case .cancelStart: m?.stop(force: true)
        case .cpuLoad: showsCpu.toggle()
        case .screenshot:
            if let m {
                let url = screenshotURL(for: m.name)
                m.screenshot(to: url) { [weak self] e in
                    if let e { self?.announce("The screenshot was not saved: \(e.localizedDescription)") }
                    else { self?.toast(.screenshotSaved, reveal: url) }
                }
            }
        case .captureInput: m?.capture()
        case .followMouse:
            if let m {
                m.pointerMode = m.pointerMode == .follow ? .capture : .follow
                if m.pointerMode == .follow { m.release() }
            }
        case .diagnostics: openWindow?("diagnostics")
        case .copyVersions: copyVersionInformation { [self] in announce(ui(.copied)) }
        case .console:
            if let m {
                let toConsole = m.stage?.surface != .console
                // An open Console window comes forward instead of the stage swapping to the console.
                if toConsole, let w = m.console().detachedWindow, w.isVisible { w.makeKeyAndOrderFront(nil) }
                else { m.showSurface(toConsole ? .console : .screen) }
            }
        case .consolePanel: m?.consolePanel.toggle()
        case .consoleWindow: if let m { openConsole?(m.id) }
        case .settings: wantSettings = true
        // The guide takes over the sidebar of the window that shows the machine, so the machine comes back first.
        case .installIrix: if let m { bringBack(m.id); installIrix(m.id) }
        case .showInFinder:
            if let m { NSWorkspace.shared.activateFileViewerSelecting([root.appendingPathComponent(m.name)]) }
        case .remove: if let m { remove(m.id) }
        case .closeWindow: closeKeyWindow()
        case .nextMachine: step(1)
        case .previousMachine: step(-1)
        case .openInNewWindow: if let id = selected { openInNewWindow(id) }
        case .showLibrary: sidebarVisible.toggle()
        case .library: raiseLibrary(); sidebarVisible = true; sidebarGuide = false
        case .fit: toast(.pictureSize(name: command.title))   // the picture always fills the window
        case .pointScale: m?.fitter?.show(pointsPerPixel: 1); toast(.pictureSize(name: command.title))
        case .doubleScale: m?.fitter?.show(pointsPerPixel: 2); toast(.pictureSize(name: command.title))
        case .actualSize:
            if let f = m?.fitter { f.show(pointsPerPixel: 1 / max(1, f.backing.rounded())); toast(.pictureSize(name: command.title)) }
        case .chooseLibrary: if let url = openFolderPanel() { chooseLibrary(url) }
        case .newMachine: raiseLibrary(); wantNewMachine = true
        case .pasteAsTyping: break
        case .keyboardShortcuts: openWindow?("shortcuts")
        }
    }

    // MARK: remove

    /// Move a stopped machine to the Trash after the core's alert, then say so. Reports whether it went.
    @discardableResult
    func remove(_ key: String) -> Bool {
        guard let m = models.first(where: { $0.id == key }), m.canRemove else { return false }
        // The core says what would move and what would stay, before anything does.
        let plan: OrigamiRemoved
        do { plan = try host?.core.removePlan(key: key) ?? OrigamiRemoved(name: m.name, diskLeft: []) } catch {
            announce(Self.sentence(of: error))
            return false
        }
        guard confirmed(.remove(name: plan.name, diskLeft: plan.diskLeft)) else { return false }
        do {
            _ = try host?.core.removeMachine(key: key)
        } catch {
            announce(Self.sentence(of: error))
            return false
        }
        rescanNow()
        toast(.removed(name: m.name))
        return true
    }

    nonisolated static func sentence(of error: Error) -> String { MachineModel.info(of: error).message }

    // MARK: drag and drop

    /// A CD image dropped on a machine goes into its CD drive. Reports whether the drop was one.
    @discardableResult
    func dropOnMachine(_ urls: [URL], _ model: MachineModel) -> Bool {
        guard let host, let url = urls.first(where: { origamiClassifyDrop(path: $0.path) == .cdImage }) else { return false }
        let key = model.record.key
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                let machine = try host.core.openMachine(key: key)
                guard let drive = try machine.settings().drives.first(where: { $0.kind == "cdrom" }) else { return }
                _ = try machine.changeMedia(drive: drive.name, image: url.path)
            } catch {
                DispatchQueue.main.async { MainActor.assumeIsolated { self.announce(Self.sentence(of: error)) } }
            }
        }
        return true
    }

    /// A disk image dropped on the library opens New machine with that disk chosen.
    @discardableResult
    func dropOnLibrary(_ urls: [URL]) -> Bool {
        guard let url = urls.first(where: { origamiClassifyDrop(path: $0.path) == .diskImage }) else { return false }
        droppedDisk = url
        wantNewMachine = true
        return true
    }

    // MARK: install assistants

    /// One assistant per machine; a window takes its model from here, so a second request finds the first.
    private var installs: [String: InstallModel] = [:]

    func installModel(for key: String) -> InstallModel? {
        if let open = installs[key] { return open }
        guard let m = models.first(where: { $0.id == key }) else { return nil }
        let made = InstallModel(machine: m, app: self)
        installs[key] = made
        return made
    }

    func installIrix(_ key: String) {
        guard installModel(for: key) != nil else { return }
        installSheet = key
    }

    func forgetInstall(_ key: String) {
        installs[key] = nil
        if installSheet == key { installSheet = nil }
        if guideKey == key { guideKey = nil; sidebarGuide = false }
        models.first { $0.id == key }.map { $0.installing = false }
    }

    /// Cancel every running server and force-stop its machine, for a quit that was confirmed.
    func stopInstalls(done: @escaping @MainActor () -> Void) {
        let running = installs.filter { installRunning($0.key) }.map { $0.value }
        var left = running.count
        if left == 0 { done(); return }
        for i in running { i.stopInstall { left -= 1; if left == 0 { done() } } }
    }

    /// Stop every copy of a machine's disks, off the main thread.
    func stopCopying(_ done: @escaping @MainActor () -> Void) {
        guard let core = host?.core else { done(); return }
        DispatchQueue.global(qos: .userInitiated).async {
            core.stopCopying()
            DispatchQueue.main.async { MainActor.assumeIsolated { done() } }
        }
    }

    /// Whether any assistant's media server is running, which quitting would stop.
    var installServing: Bool { installs.keys.contains { installRunning($0) } }

    /// Whether the machine's install is running and quitting or closing its window would stop it.
    func installRunning(_ id: String) -> Bool { installs[id]?.busyInstalling ?? false }

    // MARK: quit

    /// The machines running now, from the live core and off the main thread: the library is
    /// re-read and every opened machine asked, so a stale entry for a stopped machine is not counted.
    func liveRunning(_ done: @escaping @MainActor ([MachineModel]) -> Void) {
        guard let host else { done([]); return }
        let opened = models.compactMap { m in m.session.map { (m.id, $0.machine) } }
        scanIssued += 1
        let issued = scanIssued
        DispatchQueue.global(qos: .userInitiated).async {
            let summaries = try? host.core.listMachines()
            var live = Set<String>()
            for (id, machine) in opened where [.starting, .running, .paused, .stopping].contains(machine.view().state) { live.insert(id) }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    if let summaries { self.applyListing(summaries, issued: issued, force: true) }
                    for m in self.models where m.session == nil && m.state == .leftRunning { live.insert(m.id) }
                    done(self.models.filter { live.contains($0.id) })
                }
            }
        }
    }

    /// What quitting does: nothing to ask when none runs; otherwise one prompt naming them.
    enum QuitPlan: Equatable { case quitNow, ask([String]) }
    func quitPlan(_ done: @escaping @MainActor (QuitPlan) -> Void) {
        liveRunning { up in done(up.isEmpty ? .quitNow : .ask(up.map(\.name))) }
    }

    /// Stop every running machine in turn. A machine that errors or takes longer
    /// than `bound` seconds is reported in `done` as failed, and the next one goes on.
    func stopAll(force: Bool = false, bound: TimeInterval = 60,
                 progress: ((String) -> Void)? = nil,
                 done: @escaping @MainActor (_ failed: [MachineModel]) -> Void) {
        liveRunning { list in self.stopEach(list, force: force, bound: bound, progress: progress, done: done) }
    }

    private func stopEach(_ list: [MachineModel], force: Bool, bound: TimeInterval, progress: ((String) -> Void)?,
                          done: @escaping @MainActor (_ failed: [MachineModel]) -> Void) {
        var failed: [MachineModel] = []
        func next(_ i: Int) {
            guard i < list.count else { done(failed); return }
            let m = list[i]
            progress?(origamiPowerOffProgress(name: m.name, force: force))
            var finished = false
            let advance: @MainActor (Bool) -> Void = { ok in
                guard !finished else { return }
                finished = true
                if !ok { failed.append(m) }
                next(i + 1)
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + bound) { MainActor.assumeIsolated { advance(false) } }
            m.stop(force: force) { e in advance(e == nil) }
        }
        next(0)
    }

    /// Power Off did not finish: offer a force quit.
    func stopFailed(_ m: MachineModel, _ error: Error) {
        if confirmed(.powerOffFailed(names: [m.name])) { m.stop(force: true) }
    }
}
