// A machine's settings, read from and edited through the core. Every core call runs off the main actor.

import Foundation

@MainActor
final class SettingsModel: ObservableObject {
    let machine: MachineModel
    @Published private(set) var settings: OrigamiMachineSettings?
    /// What went wrong, in the core's words, shown under the pane.
    @Published private(set) var error: String?
    @Published private(set) var working = false
    /// The Drives list as the core words it: a title and a caption for each drive, read in the background.
    @Published private(set) var driveRows: [OrigamiDriveRow] = []
    /// What each engine makes of the machine; empty while it runs.
    @Published private(set) var engines: [OrigamiEngineRow] = []
    /// Why the engines or the modules could not be read; the rest of Settings still works.
    @Published private(set) var enginesError: String?
    @Published private(set) var modulesError: String?
    /// The engine the machine is on, as a person knows it.
    @Published private(set) var engine: String?
    /// The Modules page; nil where the machine's modules cannot be changed.
    @Published private(set) var modules: OrigamiModulePane?
    /// Where the startup messages show, as the core words it: Screen or Console.
    @Published private(set) var startup: String?
    /// A disk is being copied, from the request on: the first progress comes later.
    @Published private(set) var copying = false
    /// The copy's progress, while one runs.
    @Published private(set) var progress: (fraction: Double, text: String)?
    /// Advice the last edit returned, such as the lease to clear after a network move.
    @Published private(set) var notes: [OrigamiReportLine] = []
    /// The Bridged choice was made but not applied: the core needs the device with the mode.
    @Published var bridging = false
    @Published var bridgeDevice = ""
    @Published var bridgeShare = ""
    @Published var subnetText = ""
    /// A folder picked to share, waiting for the name IRIX will call it.
    struct ShareDraft: Identifiable { let dir: URL; var name: String; var id: String { dir.path } }
    @Published var draft: ShareDraft?
    let networkChoices = origamiHostNetworkModes()
    private var operation: OrigamiOperation?
    private var ticker: Timer?
    /// The newest read of the rows; an older one that lands later is dropped.
    private var reading = 0

    init(machine: MachineModel) { self.machine = machine }

    /// Whether edits are allowed: the machine file changes only while it is stopped.
    var locked: Bool { machine.isRunning }

    func load() {
        guard !working else { return }
        run { m in (try m.settings(), []) }
    }

    func apply(_ change: OrigamiChange) {
        guard !working else { return }
        if locked { error = ui(.powerOffToChangeHardwareSettings); return }
        run { m in let lines = try m.applyChange(change: change); return (try m.settings(), lines) }
    }

    /// Insert a CD-ROM image in a new drive at `target`, while stopped.
    func attachCD(_ url: URL, target: OrigamiScsiAddress) {
        apply(.attachDrive(path: url.path, kind: .cdrom, target: target, overlay: false))
    }

    /// Swap or eject the CD in `drive`. Unlike the other edits it works while the machine runs.
    func changeMedia(_ drive: String, to url: URL?) {
        guard !working else { return }
        run { m in _ = try m.changeMedia(drive: drive, image: url?.path); return (try m.settings(), []) }
    }

    /// Add the chosen image as a disk at `target`; a copy shows progress and can be cancelled.
    func addDisk(_ choice: ImageChoice, target: OrigamiScsiAddress, done: @escaping @MainActor (Bool) -> Void) {
        guard !working, let path = choice.path else { return }
        if locked { error = ui(.powerOffToChangeHardwareSettings); return }
        (working, copying) = (true, true)
        let (copy, overlay) = (choice.copy, choice.overlay)
        let host = machine.coreHost, key = machine.record.key
        DispatchQueue.global(qos: .userInitiated).async {
            var failure: String?
            do {
                let op = try host.core.openMachine(key: key).importDrive(path: path.path, kind: .disk, target: target, overlay: overlay, copy: copy)
                DispatchQueue.main.async { MainActor.assumeIsolated { self.watch(op) } }
                if case .failed(_, let message) = op.wait(timeoutMs: nil) { failure = message }
            } catch { failure = Self.say(error) }
            let settings = failure == nil ? (try? host.core.openMachine(key: key).settings()) : nil
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.ticker?.invalidate(); self.progress = nil; self.operation = nil
                    (self.working, self.copying) = (false, false)
                    if let failure { self.error = failure; done(false); return }
                    if let settings { self.settings = settings; self.error = nil; self.readRows() }
                    done(true)
                }
            }
        }
    }

    func cancelCopy() { operation?.cancel() }

    private func watch(_ op: OrigamiOperation) {
        operation = op
        progress = (0, op.progress())
        ticker = Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                if let f = op.fraction() { self?.progress = (Double(f), op.progress()) }
            }
        }
    }

    /// Read the Drives list: titles and captions, with the OS where the core knows it, and the engines. Off the main actor.
    /// `changed` is the Modules page a change came back with, which is kept.
    func readRows(modules changed: OrigamiModulePane? = nil) {
        let host = machine.coreHost, key = machine.record.key, stopped = !locked
        reading += 1
        let mine = reading
        DispatchQueue.global(qos: .utility).async {
            let m = try? host.core.openMachine(key: key)
            let rows = (try? m?.driveRows()) ?? []
            // A running machine cannot move, and asking may start the engines' programs.
            let engines = Result { stopped ? try m?.engineRows() ?? [] : [] }
            let engine = m.map { m in let id = m.view().engine; return host.core.engines().first { $0.id == id }?.name ?? id }
            let modules = Result { try changed ?? m?.modulePane() }
            let console = (try? m?.bootConsole()).map { origamiStartupValue(console: $0) }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard mine == self.reading else { return }
                    if self.driveRows != rows { self.driveRows = rows }
                    self.engines = (try? engines.get()) ?? []
                    self.enginesError = engines.failure.map { Self.say($0) }
                    if self.engine != engine { self.engine = engine }
                    self.modules = (try? modules.get()) ?? nil
                    self.modulesError = modules.failure.map { Self.say($0) }
                    if self.startup != console { self.startup = console }
                }
            }
        }
    }

    private static func isBridged(_ m: OrigamiNetworkMode) -> Bool { m == .tap || m == .vmnet }

    /// The mode the picker shows: the Bridged choice while its fields are open, else the file's.
    var networkMode: OrigamiNetworkMode? {
        if bridging { return networkChoices.first { Self.isBridged($0.mode) }?.mode }
        return networkChoices.first { $0.mode == currentMode }?.mode
    }

    /// The file's mode.
    private var currentMode: OrigamiNetworkMode? { settings?.network.mode }

    private func readNetwork(_ n: OrigamiNetworkSetting) {
        bridging = networkChoices.contains { Self.isBridged($0.mode) && $0.mode == currentMode }
        bridgeDevice = n.device
        bridgeShare = n.shareAddress ?? ""
        subnetText = n.subnet
    }

    /// A picked mode. Bridged only opens its fields; choosing the file's own mode closes them.
    func chooseNetwork(_ mode: OrigamiNetworkMode) {
        bridging = Self.isBridged(mode)
        if !bridging && mode != currentMode { applyNetwork(mode, device: "", share: nil, subnet: nil) }
    }

    /// Apply Bridged with the device or socket and the shared-folder address as typed.
    func applyBridged() {
        guard let mode = networkChoices.first(where: { Self.isBridged($0.mode) })?.mode else { return }
        applyNetwork(mode, device: bridgeDevice, share: bridgeShare, subnet: nil)
    }

    /// Move the private /24 of Shared or Private.
    func applySubnet() {
        guard let mode = currentMode else { return }
        applyNetwork(mode, device: "", share: nil, subnet: subnetText)
    }

    /// The core builds the change from the machine's file; both steps run off the main actor.
    private func applyNetwork(_ mode: OrigamiNetworkMode, device: String, share: String?, subnet: String?) {
        guard !working else { return }
        if locked { error = ui(.powerOffToChangeHardwareSettings); return }
        run { m in
            let lines = try m.setNetwork(mode: mode, device: device, shareAddress: share, subnet: subnet)
            return (try m.settings(), lines)
        }
    }

    func chooseShareFolder(_ dir: URL) { draft = ShareDraft(dir: dir, name: origamiSuggestShareName(dir: dir.path)) }

    /// Why the name in the sheet cannot be used, in the core's words.
    var draftProblem: String? {
        guard let d = draft else { return nil }
        do { try origamiCheckShareName(name: d.name); return nil } catch { return Self.say(error) }
    }

    func addDraft() {
        guard let d = draft, draftProblem == nil else { return }
        draft = nil
        apply(.addShare(name: d.name, hostDir: d.dir.path))
    }

    /// The default line is chosen by sending none, as the CLI's console-set without --port does.
    func setConsole(_ name: String) {
        let isDefault = settings?.consolePorts.first { $0.name == name }?.isDefault ?? false
        apply(.setConsole(port: isDefault ? nil : name))
    }

    /// Move the machine to `engine`, which can run it as it is.
    func setEngine(_ engine: String) {
        guard !working else { return }
        if locked { error = ui(.powerOffToChangeHardwareSettings); return }
        run { m in try m.setEngine(engine: engine); return (try m.settings(), []) }
    }

    /// Copy `drives` with what the guest wrote apart from them, and move to `engine`.
    func foldAndMove(_ engine: String, drives: [String]) {
        guard !working else { return }
        if locked { error = ui(.powerOffToChangeHardwareSettings); return }
        (working, copying) = (true, true)
        let host = machine.coreHost, key = machine.record.key
        DispatchQueue.global(qos: .userInitiated).async {
            var failure: String?
            do {
                let op = try host.core.openMachine(key: key).foldAndMove(engine: engine, drives: drives)
                DispatchQueue.main.async { MainActor.assumeIsolated { self.watch(op) } }
                if case .failed(_, let message) = op.wait(timeoutMs: nil) { failure = message }
            } catch { failure = Self.say(error) }
            // Read again even after a failure: the copies may be in use although the move was refused.
            let settings = try? host.core.openMachine(key: key).settings()
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.ticker?.invalidate(); self.progress = nil; self.operation = nil
                    (self.working, self.copying) = (false, false)
                    self.error = failure
                    if let settings { self.settings = settings }
                    self.readRows()
                    // The machine's page shows a failure, which outlasts this window.
                    self.machine.refresh()
                }
            }
        }
    }

    /// Change the modules. A refusal comes back on the page, against the row it is about.
    func changeModules(_ action: OrigamiModuleAction) {
        guard !working else { return }
        if locked { error = ui(.powerOffToChangeHardwareSettings); return }
        let host = machine.coreHost, key = machine.record.key
        working = true
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result {
                let m = try host.core.openMachine(key: key)
                return (try m.changeModules(action: action), try m.settings())
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.working = false
                    switch result {
                    case .success(let (pane, settings)):
                        self.settings = settings; self.error = nil
                        self.modules = pane
                        // A read would lose why the change was refused, or what it left behind.
                        self.readRows(modules: pane)
                    case .failure(let e): self.error = Self.say(e)
                    }
                }
            }
        }
    }

    func setHostGpu(_ on: Bool) { apply(.setHostGpu(on: on)) }

    private func run(_ work: @escaping @Sendable (OrigamiMachine) throws -> (OrigamiMachineSettings, [OrigamiReportLine])) {
        let host = machine.coreHost
        let key = machine.record.key
        let open = machine.session?.machine
        working = true
        DispatchQueue.global(qos: .userInitiated).async {
            let result: Result<(OrigamiMachineSettings, [OrigamiReportLine]), Error>
            do { result = .success(try work(try open ?? host.core.openMachine(key: key))) } catch { result = .failure(error) }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.working = false
                    switch result {
                    case .success(let (s, lines)):
                        self.settings = s; self.error = nil; self.readRows()
                        self.notes = lines.filter { $0.shown != nil }
                        self.readNetwork(s.network)
                    case .failure(let e): self.error = Self.say(e)
                    }
                }
            }
        }
    }

    /// The core's plain sentence.
    nonisolated static func say(_ e: Error) -> String { MachineModel.info(of: e).message }
}
