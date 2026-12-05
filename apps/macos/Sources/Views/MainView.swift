// The library window: the library in the sidebar, the machine it selects, a
// toolbar and a status bar.

import SwiftUI

struct MainView: View {
    @EnvironmentObject var app: AppModel
    @State private var settingsFor: MachineModel?
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        if let error = app.launchError {
            Card(symbol: "exclamationmark.triangle.fill", tint: .red, title: "Origami cannot start its core",
                 detail: error, actions: [("Quit", { NSApp.terminate(nil) })])
                .frame(minWidth: 560, minHeight: 360)
        } else {
            content
        }
    }

    private var visibility: Binding<NavigationSplitViewVisibility> {
        Binding(get: { app.sidebarVisible ? .all : .detailOnly },
                set: { app.sidebarVisible = ($0 != .detailOnly) })
    }

    /// The library, or the install guide once an install has started and the person has not switched back.
    @ViewBuilder private var sidebar: some View {
        if app.sidebarGuide, let key = app.guideKey, let install = app.installModel(for: key) {
            InstallGuideSidebar(model: install)
        } else {
            LibrarySidebar()
        }
    }

    private var content: some View {
        NavigationSplitView(columnVisibility: visibility) {
            sidebar
                // Applied to the split view itself this leaves the system toggle beside ours, on macOS 15 and 26.
                .toolbar(removing: .sidebarToggle)
                // Last: placed before the toolbar modifier, the width is lost and the column comes up 140 wide.
                .navigationSplitViewColumnWidth(min: 200, ideal: 240, max: 340)
        } detail: {
            let model = app.selectedModel
            VStack(spacing: 0) {
                if let model, app.windowOf(model.id) != nil {
                    OwnWindowPage(model: model)
                } else if let model {
                    MachineStage(model: model).id(model.id)
                } else {
                    EmptyDetail()
                }
                if app.showsCpu, let model, app.windowOf(model.id) == nil, model.state == .running { CpuPanelHost(model: model) }
                // The bar's height is kept while a machine is stopped, so choosing one never resizes the picture.
                StatusBar(model: app.windowOf(model?.id ?? "") == nil ? model : nil, reserve: true)
            }
            .overlay(alignment: .bottom) { ToastView().padding(.bottom, 40) }
            .navigationTitle(model?.name ?? ui(.origami))
            .navigationSubtitle(model?.word ?? "")
            .toolbar { MachineToolbar(model: model, inLibrary: true) }
        }
        .frame(minWidth: 820, minHeight: 560)
        .background(ToolbarTooltips(console: app.selectedModel?.stage?.tooltip ?? "").frame(width: 0, height: 0))
        .background(WindowAccessor { app.registerLibraryWindow($0) }.frame(width: 0, height: 0))
        .onAppear {
            app.openWindow = { openWindow(id: $0) }
            app.openConsole = { openWindow(id: "console", value: $0) }
            app.openMachineWindow = { openWindow(id: "machine", value: $0) }
            // Windows of machines that were running when the app last quit.
            for key in app.pendingWindows { openWindow(id: "machine", value: key) }
            app.pendingWindows = []
        }
        .onChange(of: app.wantSettings) { _, want in
            if want, app.focus == origamiLibraryWindow() { settingsFor = app.current; app.wantSettings = false }
        }
        .sheet(item: $settingsFor, onDismiss: { app.settingsPane = .general }) { model in MachineSettings(model: model, pane: app.settingsPane) }
        .sheet(isPresented: $app.wantNewMachine, onDismiss: { app.droppedDisk = nil }) { NewMachineSheet(app: app) }
        .sheet(isPresented: Binding(get: { app.installSheet != nil }, set: { if !$0 { app.installSheet = nil } })) {
            if let key = app.installSheet, let install = app.installModel(for: key) { InstallSetupSheet(model: install) }
        }
    }
}

struct EmptyDetail: View {
    @EnvironmentObject var app: AppModel
    var body: some View {
        let e = origamiEmptyState(kind: app.models.isEmpty ? .noMachines : .noneSelected)
        VStack(spacing: 12) {
            // At rest it draws one frame and costs nothing more.
            CubeHost(look: .empty).frame(width: 140, height: 140).accessibilityHidden(true)
            Text(e.title).font(.title2.weight(.semibold))
            Text(e.sentence).foregroundStyle(.secondary).multilineTextAlignment(.center).frame(maxWidth: 420)
            if let button = e.button { Button(button) { app.invoke(.newMachine) } }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// A brief message over the window, with an action that shows a file.
struct ToastView: View {
    @EnvironmentObject var app: AppModel
    var body: some View {
        if let n = app.notice {
            HStack(spacing: 12) {
                Text(n.text).lineLimit(1)
                if let url = n.reveal, let action = n.action {
                    Button(action) { NSWorkspace.shared.activateFileViewerSelecting([url]) }.buttonStyle(.link)
                } else if let key = n.screenOf, let action = n.action {
                    Button(action) { app.showScreen(of: key) }.buttonStyle(.link)
                } else if let key = n.showMachine, let action = n.action {
                    Button(action) { app.show(key) }.buttonStyle(.link)
                }
            }
            .font(.callout)
            .padding(.horizontal, 14).padding(.vertical, 8)
            .background(.regularMaterial, in: Capsule())
            .shadow(color: .black.opacity(0.2), radius: 6, y: 2)
            .transition(.move(edge: .bottom).combined(with: .opacity))
            .accessibilityAddTraits(.updatesFrequently)
        }
    }
}

// MARK: library

struct LibrarySidebar: View {
    @EnvironmentObject var app: AppModel
    @FocusState private var focused: Bool

    var body: some View {
        // One selection: a click or an arrow selects, and the machine shows at once.
        List(selection: Binding(get: { app.selected }, set: { if let id = $0 { app.userSelect(id) } })) {
            Section(Labels.sidebarHeading) {
                // Rows are keyed by the machine's path, never by product or art.
                ForEach(app.models) { model in
                    LibraryRow(model: model).tag(model.id)
                }
            }
        }
        .listStyle(.sidebar)
        .focused($focused)
        .onAppear { focused = true }
        .onKeyPress(.return) { app.activateSelection(); return .handled }
        .contextMenu(forSelectionType: String.self) { ids in
            if let id = ids.first, let model = app.models.first(where: { $0.id == id }) {
                Button(ui(.openInNewWindow)) { app.openInNewWindow(id) }
                Divider()
                Button(origamiShowInLabel(platform: thisPlatform)) { NSWorkspace.shared.activateFileViewerSelecting([app.root.appendingPathComponent(model.name)]) }
                Button(ui(.diagnostics)) { app.select(id); app.invoke(.diagnostics) }
                Divider()
                Button(CommandID.remove.title) { app.remove(id) }.disabled(!model.canRemove)
            }
        }
        .dropDestination(for: URL.self) { urls, _ in app.dropOnLibrary(urls) }
        .safeAreaInset(edge: .bottom) {
            HStack {
                Button { app.invoke(.newMachine) } label: { Label(ui(.newMachine), systemImage: "plus") }
                    .buttonStyle(.borderless).disabled(!app.isEnabled(.newMachine))
                    .help(CommandID.newMachine.tooltip ?? "")
                Spacer()
                Button { app.invoke(.chooseLibrary) } label: { Label("Choose library folder", systemImage: "folder") }
                    .buttonStyle(.borderless).labelStyle(.iconOnly)
                    .help("Choose library folder…")
            }
            .padding(.horizontal, 12).padding(.vertical, 8)
            .background(.bar)
        }
        .onAppear { app.rescan() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in app.rescan() }
    }
}

/// Name, then the model or the state as a dot and a word: nothing trails the line.
struct LibraryRow: View {
    @ObservedObject var model: MachineModel
    @EnvironmentObject var app: AppModel
    var body: some View {
        let line = model.line
        HStack(spacing: 8) {
            MachineArt(product: model.record.product, pt: Int(Tokens.Size.artSidebar))
            VStack(alignment: .leading, spacing: 1) {
                Text(model.name).lineLimit(1).truncationMode(.middle)
                HStack(spacing: 4) {
                    if line.tone != .none { Circle().fill(line.tone.colour).frame(width: 6, height: 6).accessibilityHidden(true) }
                    Text(line.text).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer(minLength: 0)
            // The mark for a machine that has a window of its own.
            if app.windowOf(model.id) != nil {
                Image(systemName: "macwindow").foregroundStyle(.secondary).accessibilityHidden(true)
            }
        }
        .contentShape(Rectangle())
        .help(rowText)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(rowText)
    }

    private var rowText: String {
        app.windowOf(model.id) == nil ? model.rowDescription : origamiRowInOwnWindow(description: model.rowDescription)
    }
}

// MARK: a machine in a window of its own

/// The library window's page for a selected machine that has a window of its own.
struct OwnWindowPage: View {
    @ObservedObject var model: MachineModel
    @EnvironmentObject var app: AppModel

    var body: some View {
        let page = origamiInOwnWindow(name: model.name)
        VStack(spacing: 14) {
            MachineArt(product: model.record.product, pt: Int(Tokens.Size.artSidebar))
            Text(page.title).font(.title2.weight(.semibold)).multilineTextAlignment(.center)
            HStack {
                Button(page.show) { app.raiseMachineWindow(model.id) }.buttonStyle(.borderedProminent)
                Button(page.bringBack) { app.bringBack(model.id) }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
    }
}

/// Reports the window a view lives in, once it has one.
struct WindowAccessor: NSViewRepresentable {
    let found: (NSWindow) -> Void

    final class Probe: NSView {
        var found: (NSWindow) -> Void = { _ in }
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let window { DispatchQueue.main.async { [found] in found(window) } }
        }
    }
    func makeNSView(context: Context) -> Probe { let v = Probe(); v.found = found; return v }
    func updateNSView(_ view: Probe, context: Context) { view.found = found }
}

// MARK: toolbar and status bar

/// The toolbar buttons' tooltips are the core's command tooltips, ending with the shortcut.
enum ToolbarTip {
    private static func tip(_ id: String) -> String { origamiCommandTooltip(id: id, platform: thisPlatform) ?? "" }
    /// By the toolbar item's label.
    static var byLabel: [String: String] {
        [ui(.showOrHideTheLibrary): ui(.showOrHideTheLibrary), ui(.start): tip("machine.start"), ui(.powerOff): tip("machine.stop"),
         ui(.captureMouse): tip("machine.capture-mouse"), ui(.console): tip("view.console"), ui(.cpuLoad): tip("view.cpu-load"), ui(.cancelStart): tip("machine.cancel-start"),
         ui(.diagnostics): tip("window.diagnostics"), ui(.settings): tip("machine.settings"), ui(.installIrix): ui(.installIrix)]
    }
    static var all: [String] { Array(byLabel.values) }
}

/// SwiftUI's `.help` does not reach the NSToolbarItem, so the items get their tooltips here.
struct ToolbarTooltips: NSViewRepresentable {
    let console: String

    final class TipView: NSView {
        var console = ""
        override func viewDidMoveToWindow() { super.viewDidMoveToWindow(); apply() }
        func apply() {
            // The items may not exist yet at the first call, so look again shortly after.
            for delay in [0.0, 0.5, 1.5] {
                DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                    guard let self else { return }
                    for item in self.window?.toolbar?.items ?? [] {
                        let live = item.label == ui(.console) && !self.console.isEmpty
                        if let tip = live ? self.console : ToolbarTip.byLabel[item.label] { item.toolTip = tip }
                    }
                }
            }
        }
    }
    func makeNSView(context: Context) -> TipView { let v = TipView(); v.console = console; return v }
    // The toolbar rebuilds its items when the machine or its state changes.
    func updateNSView(_ view: TipView, context: Context) { view.console = console; view.apply() }
}

struct MachineToolbar: ToolbarContent {
    @EnvironmentObject var app: AppModel
    /// The machine this window shows; the buttons act on it, whichever window is key.
    let model: MachineModel?
    /// The library window has the sidebar's buttons; a machine window has none.
    var inLibrary = false

    // One item each: a tooltip on a button inside a shared group is not reliably shown.
    var body: some ToolbarContent {
        // The library button stays whether the library is open or closed.
        if inLibrary {
            ToolbarItem(placement: .navigation) {
                Button { app.invoke(.showLibrary) } label: { Label(ui(.showOrHideTheLibrary), systemImage: "sidebar.left") }
                    .help(ui(.showOrHideTheLibrary))
            }
        }
        // While an install guide runs, a second button swaps the sidebar between the guide and the library.
        if inLibrary, app.guideKey != nil {
            ToolbarItem(placement: .navigation) {
                Toggle(isOn: $app.sidebarGuide) { Label(ui(.installIrix), systemImage: "list.number") }
                    .toggleStyle(.button).help(ui(.installIrix))
            }
        }
        // Items that need a machine are left out with it, so no empty capsule shows.
        if let m = model {
            ToolbarItem(placement: .primaryAction) { PowerControl(model: m) }
            ToolbarItem(placement: .primaryAction) { PointerControl(model: m) }
        }
        ToolbarItem(placement: .primaryAction) {
            Toggle(isOn: Binding(get: { model?.stage?.surface == .console }, set: { _ in app.invoke(.console, on: model) })) {
                Label(ui(.console), systemImage: "terminal")
            }
            .toggleStyle(.button).disabled(!app.isEnabled(.console, on: model)).help(model?.stage?.tooltip ?? CommandID.console.tooltip ?? "")
        }
        ToolbarItem(placement: .primaryAction) {
            Toggle(isOn: $app.showsCpu) { Label(ui(.cpuLoad), systemImage: "cpu") }
                .toggleStyle(.button).disabled(!app.isEnabled(.cpuLoad, on: model)).help(CommandID.cpuLoad.tooltip ?? "")
        }
        ToolbarItem(placement: .primaryAction) {
            Button { app.invoke(.diagnostics, on: model) } label: { Label(ui(.diagnostics), systemImage: "waveform.path.ecg") }
                .disabled(!app.isEnabled(.diagnostics, on: model)).help(CommandID.diagnostics.tooltip ?? "")
        }
        ToolbarItem(placement: .primaryAction) {
            Button { app.invoke(.settings, on: model) } label: { Label(ui(.settings), systemImage: "gearshape") }
                .disabled(!app.isEnabled(.settings, on: model)).help(CommandID.settings.tooltip ?? "")
        }
    }
}

/// The panel for a running machine; it polls only while it is on screen.
struct CpuPanelHost: View {
    @ObservedObject var model: MachineModel
    @StateObject private var load = CpuLoadModel()
    var body: some View {
        CpuPanel(model: load)
            .onAppear { load.start(model) }
            .onDisappear { load.stop() }
    }
}

/// Start, which becomes the Power menu once the machine is up: Power off on the button, the rest in the menu.
struct PowerControl: View {
    @ObservedObject var model: MachineModel
    @EnvironmentObject var app: AppModel
    var body: some View {
        if model.canStart {
            Button { app.invoke(.start, on: model) } label: { Label(ui(.start), systemImage: "play.fill") }
                .help(CommandID.start.tooltip ?? "")
        } else if model.state == .starting {
            // A launch cannot be aborted, so Power off is not offered yet: the stop waits for it.
            Button { app.invoke(.cancelStart, on: model) } label: { Label(ui(.cancelStart), systemImage: "xmark.circle") }
                .help(CommandID.cancelStart.tooltip ?? "")
        } else {
            let paused = model.state == .paused
            Menu {
                Button(paused ? CommandID.resume.title : CommandID.pause.title) { app.invoke(paused ? .resume : .pause, on: model) }
                    .disabled(!app.isEnabled(paused ? .resume : .pause, on: model))
                Button(CommandID.reset.title) { app.invoke(.reset, on: model) }.disabled(!app.isEnabled(.reset, on: model))
                Divider()
                Button(CommandID.forceQuit.title) { app.invoke(.forceQuit, on: model) }.disabled(!app.isEnabled(.forceQuit, on: model))
            } label: { Label(ui(.powerOff), systemImage: "power") } primaryAction: { app.invoke(.powerOff, on: model) }
            .disabled(!app.isEnabled(.powerOff, on: model) && !app.isEnabled(.forceQuit, on: model))
            .help(CommandID.powerOff.tooltip ?? "")
        }
    }
}

/// One button: on, the mouse is captured on click; off, it follows the pointer.
struct PointerControl: View {
    @ObservedObject var model: MachineModel
    var body: some View {
        Toggle(isOn: Binding(get: { model.pointerMode == .capture }, set: { model.pointerMode = $0 ? .capture : .follow })) {
            Label(ui(.captureMouse), systemImage: "cursorarrow.click.2")
        }
        .toggleStyle(.button)
        .help(CommandID.captureInput.tooltip ?? "")
    }
}

/// The picture's size and the pointer's words, from the core, while the machine runs. Never a card's text.
/// `reserve` keeps the bar's height when there is nothing to say, so the picture above it never resizes.
struct StatusBar: View {
    var model: MachineModel?
    var reserve = false
    var body: some View {
        Group {
            if let model { StatusBarContent(model: model, reserve: reserve) } else if reserve { emptyBar }
        }
        .frame(height: reserve ? Tokens.Size.statusBarHeight : nil)
    }
}

private var emptyBar: some View { Color.clear.background(.bar).overlay(alignment: .top) { Divider() } }

struct StatusBarContent: View {
    @ObservedObject var model: MachineModel
    let reserve: Bool
    var body: some View {
        if let bar = model.statusBar, model.state == .running || model.state == .paused {
            HStack(spacing: 14) {
                if let picture = bar.picture { Text(picture) }
                Spacer()
                if let pointer = bar.pointer {
                    Label(pointer, systemImage: model.captured ? "cursorarrow.motionlines" : "cursorarrow")
                }
            }
            .font(.caption).foregroundStyle(.secondary)
            .padding(.horizontal, 12).frame(height: Tokens.Size.statusBarHeight).background(.bar)
            .overlay(alignment: .top) { Divider() }
        } else if reserve {
            emptyBar
        }
    }
}

/// Help > Keyboard shortcuts: the core's groups, the release keys first.
struct ShortcutsView: View {
    var body: some View {
        Form {
            ForEach(origamiShortcutGroups(platform: thisPlatform), id: \.title) { group in
                Section(group.title) {
                    ForEach(group.items, id: \.label) { item in
                        LabeledContent(item.label) { Text(item.keys).font(.body.monospaced()) }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .frame(width: 440, height: 520)
    }
}
