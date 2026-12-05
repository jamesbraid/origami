// A machine in a window of its own: one machine, no sidebar, and the library window's toolbar and status bar.

import SwiftUI

struct MachineWindow: View {
    @EnvironmentObject var app: AppModel
    let key: String
    @State private var settingsFor: MachineModel?

    var body: some View {
        if let model = app.models.first(where: { $0.id == key }) {
            content(model)
        } else {
            Text("This machine is no longer in the library.").foregroundStyle(.secondary).frame(width: 360, height: 120)
        }
    }

    private func content(_ model: MachineModel) -> some View {
        VStack(spacing: 0) {
            MachineStage(model: model).id(model.id)
            if app.showsCpu, model.state == .running { CpuPanelHost(model: model) }
            StatusBar(model: model)
        }
        .overlay(alignment: .bottom) { ToastView().padding(.bottom, 40) }
        .frame(minWidth: 480, minHeight: 360)
        .navigationTitle(model.name)
        .navigationSubtitle(model.word)
        .toolbar { MachineToolbar(model: model) }
        .background(ToolbarTooltips(console: model.stage?.tooltip ?? "").frame(width: 0, height: 0))
        .background(WindowAccessor { app.registerMachineWindow(key, $0) }.frame(width: 0, height: 0))
        .onDisappear { app.machineWindowGone(key) }
        .onChange(of: app.wantSettings) { _, want in
            if want, app.active == key { settingsFor = model; app.wantSettings = false }
        }
        .sheet(item: $settingsFor, onDismiss: { app.settingsPane = .general }) { MachineSettings(model: $0, pane: app.settingsPane) }
    }
}
