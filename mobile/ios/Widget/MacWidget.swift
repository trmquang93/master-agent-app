import AppIntents
import SwiftUI
import WidgetKit

/// The home-screen widget: what the Mac's screen is, and one button. "Unlock Mac" opens the app, which asks for Face ID; "Lock Mac" and
/// "Check" ask the Mac from here.
@main
struct MacWidget: Widget {
    var body: some WidgetConfiguration {
        AppIntentConfiguration(kind: "MacWidget", intent: ChooseMacIntent.self, provider: Provider()) { entry in
            MacWidgetView(entry: entry)
                .containerBackground(.fill.tertiary, for: .widget)
        }
        .configurationDisplayName("Lock or unlock")
        .description("Unlock your Mac with Face ID, or lock it.")
        .supportedFamilies([.systemSmall])
    }
}

// MARK: - choosing the Mac

struct MacEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Mac"
    static let defaultQuery = MacQuery()
    let id: String
    let name: String
    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(name)") }
}

struct MacQuery: EntityQuery {
    private func all() -> [MacEntity] { (WidgetStore.macs() ?? []).map { MacEntity(id: $0.id, name: $0.name) } }
    func entities(for identifiers: [String]) async throws -> [MacEntity] { all().filter { identifiers.contains($0.id) } }
    func suggestedEntities() async throws -> [MacEntity] { all() }
    func defaultResult() async -> MacEntity? { all().first }
}

struct ChooseMacIntent: WidgetConfigurationIntent {
    static let title: LocalizedStringResource = "Mac"
    @Parameter(title: "Mac") var mac: MacEntity?
}

// MARK: - the buttons

struct LockMacIntent: AppIntent {
    static let title: LocalizedStringResource = "Lock Mac"
    static let isDiscoverable = false
    static let authenticationPolicy: IntentAuthenticationPolicy = .requiresAuthentication
    @Parameter(title: "Mac") var mac: String

    init() {}
    init(mac: String) { self.mac = mac }

    func perform() async throws -> some IntentResult {
        if let paired = WidgetStore.pick(mac), paired.id == mac { await WidgetStore.ask(paired, lock: true) }
        return .result()
    }
}

struct CheckMacIntent: AppIntent {
    static let title: LocalizedStringResource = "Check Mac"
    static let isDiscoverable = false
    @Parameter(title: "Mac") var mac: String

    init() {}
    init(mac: String) { self.mac = mac }

    func perform() async throws -> some IntentResult {
        if let paired = WidgetStore.pick(mac), paired.id == mac { await WidgetStore.ask(paired, lock: false) }
        return .result()
    }
}

// MARK: - the timeline

struct Entry: TimelineEntry {
    let date: Date
    let mac: PairedMac?
    let view: WidgetView
}

struct Provider: AppIntentTimelineProvider {
    /// How often the Mac is asked again, as far as WidgetKit's budget allows.
    private let again: TimeInterval = 15 * 60

    private func entry(_ mac: PairedMac?, paired: Bool, at date: Date) -> Entry {
        let record = mac.map { WidgetStore.record($0.id) } ?? ""
        return Entry(date: date, mac: mac, view: widgetView(paired: paired, record: record, nowMs: UInt64(date.timeIntervalSince1970 * 1000)))
    }

    /// An unreadable Keychain is not "no Mac".
    private func paired(_ mac: PairedMac?) -> Bool { mac != nil || WidgetStore.macs() == nil }

    func placeholder(in context: Context) -> Entry {
        Entry(date: Date(), mac: nil, view: widgetView(paired: true, record: "", nowMs: 0))
    }

    func snapshot(for configuration: ChooseMacIntent, in context: Context) async -> Entry {
        let mac = WidgetStore.pick(configuration.mac?.id)
        return entry(mac, paired: paired(mac), at: Date())
    }

    func timeline(for configuration: ChooseMacIntent, in context: Context) async -> Timeline<Entry> {
        let mac = WidgetStore.pick(configuration.mac?.id)
        if let mac { await WidgetStore.refresh(mac) }
        let now = Date()
        var entries = [entry(mac, paired: paired(mac), at: now)]
        // what is shown ages by itself: WidgetKit may be far later than asked
        let stale = entries[0].view.staleAtMs
        if stale > 0 { entries.append(entry(mac, paired: true, at: Date(timeIntervalSince1970: Double(stale) / 1000))) }
        return Timeline(entries: entries, policy: .after(now.addingTimeInterval(again)))
    }
}

// MARK: - the view

struct MacWidgetView: View {
    let entry: Entry

    private var view: WidgetView { entry.view }

    private var icon: String {
        switch view.button {
        case .unlock: "lock.fill"
        case .lock: "lock.open.fill"
        case .check, .open: "questionmark.circle"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Image(systemName: icon).font(.title2)
                Spacer()
                if let mac = entry.mac, view.button == .unlock || view.button == .lock {
                    Button(intent: CheckMacIntent(mac: mac.id)) { Image(systemName: "arrow.clockwise").font(.footnote) }
                        .buttonStyle(.plain)
                        .foregroundStyle(.secondary)
                        .accessibilityLabel("Check again")
                }
            }
            Spacer(minLength: 2)
            Text(entry.mac?.name ?? "Master Agent").font(.caption).foregroundStyle(.secondary).lineLimit(1)
            Text(view.headline).font(.headline).lineLimit(1).minimumScaleFactor(0.7)
            detail.font(.caption2).foregroundStyle(.secondary).lineLimit(2).minimumScaleFactor(0.8).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            button
        }
        // the whole widget for the button that opens the app: a small widget has no other kind of link
        .widgetURL(url)
    }

    private var detail: Text {
        if !view.hint.isEmpty { return Text(view.hint) }
        if view.atMs == 0 { return Text(" ") }
        return Text("as of \(Date(timeIntervalSince1970: Double(view.atMs) / 1000), style: .time)")
    }

    private var url: URL? {
        guard view.button == .unlock, let id = entry.mac?.id else { return nil }
        return URL(string: "masteragent://widget/unlock?mac=\(id)")
    }

    private var face: some View {
        Text(view.label)
            .font(.subheadline.weight(.semibold))
            .frame(maxWidth: .infinity, minHeight: 30)
            .foregroundStyle(.white)
            .background(Color.accentColor, in: Capsule())
    }

    @ViewBuilder private var button: some View {
        switch (view.button, entry.mac) {
        case (.lock, let mac?): Button(intent: LockMacIntent(mac: mac.id)) { face }.buttonStyle(.plain)
        case (.check, let mac?): Button(intent: CheckMacIntent(mac: mac.id)) { face }.buttonStyle(.plain)
        default: face
        }
    }
}
