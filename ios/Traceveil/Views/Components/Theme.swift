import SwiftUI
import UIKit

enum TVTheme {
    static let emerald = Color(red: 0.06, green: 0.73, blue: 0.51)
    static let sky     = Color(red: 0.05, green: 0.65, blue: 0.91)
    static let amber   = Color(red: 0.96, green: 0.62, blue: 0.04)
    static let rose    = Color(red: 0.96, green: 0.25, blue: 0.37)
    static let indigo  = Color(red: 0.39, green: 0.40, blue: 0.95)

    static let surface = Color(.secondarySystemGroupedBackground)
    static let groupedBg = Color(.systemGroupedBackground)

    static func cn0Color(_ cn0: Int?) -> Color {
        guard let v = cn0, v > 0 else { return .secondary }
        if v >= 40 { return emerald }
        if v >= 30 { return amber }
        return rose
    }

    static func gpsStateColor(_ state: GpsStateKind) -> Color {
        switch state {
        case .trackingFixed: return emerald
        case .searching: return sky
        case .agnssProcessing: return indigo
        case .analyzingStillness: return amber
        case .idleOff: return .secondary
        case .initializing: return amber
        }
    }

    static func hapticLight() {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
    }

    static func hapticSuccess() {
        UINotificationFeedbackGenerator().notificationOccurred(.success)
    }

    static func hapticError() {
        UINotificationFeedbackGenerator().notificationOccurred(.error)
    }
}

struct TVCard<Content: View>: View {
    let content: Content

    init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    var body: some View {
        content
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .fill(TVTheme.surface)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .strokeBorder(Color.primary.opacity(0.06), lineWidth: 1)
            )
    }
}

enum Formatters {
    static func distance(_ meters: Double) -> String {
        if meters >= 1000 {
            return String(format: "%.2f km", meters / 1000.0)
        }
        return String(format: "%.0f m", meters)
    }

    static func duration(_ secs: UInt32) -> String {
        let h = secs / 3600
        let m = (secs % 3600) / 60
        let s = secs % 60
        if h > 0 { return String(format: "%dh %02dm", h, m) }
        if m > 0 { return String(format: "%dm %02ds", m, s) }
        return "\(s)s"
    }

    static func countdown(_ secs: UInt32) -> String {
        let h = secs / 3600
        let m = (secs % 3600) / 60
        let s = secs % 60
        if h > 0 { return String(format: "%d:%02d:%02d", h, m, s) }
        return String(format: "%02d:%02d", m, s)
    }

    static func bytes(_ count: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(count), countStyle: .file)
    }

    static func speedRate(_ bps: Double) -> String {
        if bps >= 1024 {
            return String(format: "%.1f KB/s", bps / 1024.0)
        }
        return String(format: "%.0f B/s", bps)
    }

    static func compassDirection(_ deg: Float) -> String {
        let dirs = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"]
        let idx = Int(((Double(deg) + 22.5).truncatingRemainder(dividingBy: 360)) / 45.0)
        return dirs[max(0, min(7, idx))]
    }
}
