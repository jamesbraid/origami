// The About window: the cube on a band the scene colours, who made it and two buttons
// for the Acknowledgements and Licences sheets (Credits.swift).

import OrigamiFrame
import SwiftUI

/// The letters typed in About, matched against the egg's word. Any other key starts over.
struct EggBuffer {
    static let word = Array("hinv")
    private var seen: [Character] = []

    /// True when this key completes the word.
    mutating func feed(_ key: Character) -> Bool {
        seen.append(Character(key.lowercased()))
        if seen.count > Self.word.count { seen.removeFirst(seen.count - Self.word.count) }
        return seen == Self.word
    }
}

/// The versions of the parts under About's version line. A click, Space on it, Command-C or Help > Copy Version
/// Information copies them, and every route shows Copied here.
struct VersionsBlock: View {
    @ObservedObject var facts: Facts
    @EnvironmentObject var app: AppModel

    var body: some View {
        if let lines = facts.components?.trimmingCharacters(in: .whitespacesAndNewlines) {
            Button { app.copyVersionInformation() } label: {
                VStack(spacing: 1) {
                    Text(lines).font(.system(.caption, design: .monospaced)).multilineTextAlignment(.center)
                    Text(facts.copied ? ui(.copied) : " ").font(.caption2).foregroundStyle(.secondary)
                }
            }
            .buttonStyle(.plain)
            .help(ui(.copyVersionInformation))
            .accessibilityLabel(ui(.copyVersionInformation))
            .accessibilityValue(lines)
            .accessibilityIdentifier("about.versions")
        }
    }
}

struct AboutView: View {
    @EnvironmentObject var app: AppModel
    enum Sheet: String, Identifiable {
        case acknowledgements, licences
        var id: String { rawValue }
    }
    @State private var sheet: Sheet?
    private let about = CreditsDocument.load()

    /// Reflecting a running machine's screen is off for now; the code stays for when it returns.
    static let reflectsRunningMachine = false

    /// The machine whose screen the chrome reflects: the one on show if it runs, else any that does.
    private var running: MachineModel? {
        if let c = app.current, c.state == .running, c.view?.isPresenting == true { return c }
        return app.models.first { $0.state == .running && $0.view?.isPresenting == true }
    }

    static let bandHeight: CGFloat = 240
    /// What the versions add to the credits' height: four caption lines and the "Copied" line.
    static let versionsHeight: CGFloat = 76
    @State private var hinv: String?
    @State private var egg = EggBuffer()
    @State private var keys: Any?
    @State private var clicks: Any?
    @State private var cube = CubeRef()

    /// The About cube's view, so a Shift-click or the right arrow can step its scene.
    final class CubeRef { weak var view: CubeNSView? }

    private var version: String {
        origamiVersionLine(version: origamiAppVersion())
    }

    var body: some View {
        VStack(spacing: 0) {
            // The band: the cube draws its own gradient and floor shadow across the whole view.
            CubeHost(look: .about, machine: Self.reflectsRunningMachine ? running : nil, made: { [cube] in cube.view = $0 })
                .frame(width: 360, height: Self.bandHeight)
                .accessibilityLabel("The SGI cube")
            ZStack {
                if let hinv {
                    ScrollView {
                        Text(hinv).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(12)
                    }
                    .background(Color(nsColor: .textBackgroundColor))
                    .transition(.move(edge: .bottom))
                    .onTapGesture { withAnimation { self.hinv = nil } }
                    .accessibilityLabel("Host inventory. Press Escape to close.")
                } else {
                    credits
                }
            }
            .frame(height: 150 + Self.versionsHeight).clipped()
            HStack(spacing: 10) {
                Button(ui(.acknowledgements)) { sheet = .acknowledgements }
                Button(ui(.licences)) { sheet = .licences }
            }
            .padding(.bottom, 12)
        }
        .frame(width: 360)
        .sheet(item: $sheet) { which in
            switch which {
            case .acknowledgements: AcknowledgementsView()
            case .licences: LicencesView()
            }
        }
        .onAppear { startListening() }
        .onDisappear { stopListening() }
    }

    private var credits: some View {
        VStack(spacing: 4) {
            Text(ui(.origami)).font(.title.weight(.semibold))
            Text(version).font(.caption).foregroundStyle(.secondary)
            VersionsBlock(facts: app.facts)
            Text(about?.copyright ?? "").font(.caption).foregroundStyle(.secondary)
            Text(about?.licenceName ?? "").font(.caption).foregroundStyle(.secondary)
            if let site = about?.projectUrl, let url = URL(string: site) {
                Link(site.replacingOccurrences(of: "https://", with: ""), destination: url).font(.caption)
            }
        }
        .padding(16)
    }

    /// While About is up, typing h-i-n-v shows the host inventory over the credits; Escape closes it.
    private func startListening() {
        guard keys == nil else { return }
        // A Shift-click on the cube steps through the scenes.
        clicks = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { e in
            guard e.window?.title == "About Origami", e.modifierFlags.contains(.shift), let v = cube.view,
                  v.bounds.contains(v.convert(e.locationInWindow, from: nil)) else { return e }
            v.stepScene()
            return nil
        }
        keys = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { e in
            guard e.window?.title == "About Origami" else { return e }
            if e.keyCode == 53, hinv != nil { withAnimation { hinv = nil }; return nil }
            // The right arrow steps through the scenes, as in the GTK About window.
            if e.keyCode == 124, e.modifierFlags.intersection([.command, .control, .option]).isEmpty { cube.view?.stepScene(); return nil }
            // Command-C copies the versions, as the standard Copy would if they were text to select.
            if e.keyCode == 8, e.modifierFlags.intersection([.command, .control, .option, .shift]) == .command {
                app.copyVersionInformation(); return nil
            }
            if let c = e.charactersIgnoringModifiers?.first, e.modifierFlags.intersection([.command, .control]).isEmpty, egg.feed(c) {
                showHinv()
            }
            return e
        }
    }

    private func stopListening() {
        if let keys { NSEvent.removeMonitor(keys) }
        keys = nil
        if let clicks { NSEvent.removeMonitor(clicks) }
        clicks = nil
    }

    private func showHinv() {
        guard let core = app.host?.core else { return }
        Task {
            // The inventory reads the disk and may open the GPU: not on the main actor.
            let text = await Task.detached { core.hinv() }.value
            withAnimation { hinv = text }
        }
    }
}
