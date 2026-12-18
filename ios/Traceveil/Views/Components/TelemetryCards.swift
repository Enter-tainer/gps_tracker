import SwiftUI

// MARK: - Connection Pill Button (Navigation Bar)

struct ConnectionPillButton: View {
    let phase: ConnectionPhase
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Circle()
                    .fill(dotColor)
                    .frame(width: 8, height: 8)
                Text(shortLabel)
                    .font(.footnote.weight(.semibold))
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
            }
            .foregroundStyle(dotColor)
        }
    }

    private var dotColor: Color {
        switch phase {
        case .connected: return TVTheme.emerald
        case .scanning, .connecting, .handshaking: return TVTheme.amber
        case .disconnected: return .secondary
        }
    }

    private var shortLabel: String {
        switch phase {
        case .connected(let name): return name
        case .scanning: return "扫描中"
        case .connecting: return "连接中"
        case .handshaking: return "握手中"
        case .disconnected: return "连接设备"
        }
    }
}

// MARK: - Metric Tile

struct MetricTile: View {
    let icon: String
    let iconColor: Color
    let title: String
    let value: String
    var detail: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 4) {
                Image(systemName: icon)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(iconColor)
                Text(title)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            Text(value)
                .font(.system(.title3, design: .rounded).weight(.semibold))
                .monospacedDigit()
                .lineLimit(1)
                .minimumScaleFactor(0.75)
            Text(detail ?? " ")
                .font(.caption2)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .opacity(detail == nil ? 0 : 1)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .fill(TVTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.06), lineWidth: 1)
        )
    }
}

// MARK: - RSSI Signal Bars

struct RssiBars: View {
    let rssi: Int

    private var level: Int {
        if rssi >= -60 { return 4 }
        if rssi >= -72 { return 3 }
        if rssi >= -85 { return 2 }
        return 1
    }

    var body: some View {
        HStack(alignment: .bottom, spacing: 2) {
            ForEach(0..<4, id: \.self) { idx in
                RoundedRectangle(cornerRadius: 1)
                    .fill(idx < level ? TVTheme.emerald : Color.secondary.opacity(0.25))
                    .frame(width: 3, height: CGFloat(5 + idx * 3))
            }
        }
    }
}

// MARK: - Active Transfer Progress Banner

struct TransferProgressBanner: View {
    let progress: TransferProgress
    var onAbort: (() -> Void)? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Image(systemName: "arrow.up.arrow.down.circle.fill")
                    .foregroundStyle(TVTheme.sky)
                Text(progress.label)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Spacer()
                Text(Formatters.speedRate(progress.bytesPerSec))
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                if let onAbort {
                    Button("中止", action: onAbort)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(TVTheme.rose)
                }
            }

            ProgressView(value: progress.fraction)
                .tint(TVTheme.sky)

            HStack {
                Text("\(Formatters.bytes(progress.bytesDone)) / \(Formatters.bytes(progress.bytesTotal))")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.secondary)
                Spacer()
                Text("\(Int((progress.fraction * 100).rounded()))%")
                    .font(.caption2.weight(.semibold).monospacedDigit())
                    .foregroundStyle(TVTheme.sky)
            }
        }
        .padding(14)
        .background(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .fill(TVTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(TVTheme.sky.opacity(0.3), lineWidth: 1)
        )
    }
}

// MARK: - Offline Mini Track Silhouette Canvas

struct TrackMiniCanvas: View {
    let coords: [PreviewCoord]

    var body: some View {
        Canvas { ctx, size in
            guard coords.count >= 2 else { return }
            let lats = coords.map(\.lat)
            let lons = coords.map(\.lon)
            guard let minLat = lats.min(), let maxLat = lats.max(),
                  let minLon = lons.min(), let maxLon = lons.max() else { return }

            let pad: CGFloat = 8
            let drawW = max(1, size.width - pad * 2)
            let drawH = max(1, size.height - pad * 2)
            let midLatRad = ((minLat + maxLat) * 0.5) * .pi / 180.0
            let lonScale = max(0.2, cos(midLatRad))

            let spanX = max(1e-6, (maxLon - minLon) * lonScale)
            let spanY = max(1e-6, maxLat - minLat)
            let scale = min(drawW / spanX, drawH / spanY)
            let offsetX = (size.width - spanX * scale) * 0.5
            let offsetY = (size.height - spanY * scale) * 0.5

            func point(_ c: PreviewCoord) -> CGPoint {
                let x = offsetX + CGFloat((c.lon - minLon) * lonScale) * scale
                let y = size.height - offsetY - CGFloat(c.lat - minLat) * scale
                return CGPoint(x: x, y: y)
            }

            var path = Path()
            for (idx, c) in coords.enumerated() {
                let p = point(c)
                if idx == 0 { path.move(to: p) } else { path.addLine(to: p) }
            }

            ctx.stroke(
                path,
                with: .linearGradient(
                    Gradient(colors: [TVTheme.sky, TVTheme.emerald]),
                    startPoint: .zero,
                    endPoint: CGPoint(x: size.width, y: size.height)
                ),
                style: StrokeStyle(lineWidth: 2.2, lineCap: .round, lineJoin: .round)
            )

            if let first = coords.first {
                let p = point(first)
                ctx.fill(Path(ellipseIn: CGRect(x: p.x - 3, y: p.y - 3, width: 6, height: 6)), with: .color(TVTheme.sky))
            }
            if let last = coords.last {
                let p = point(last)
                ctx.fill(Path(ellipseIn: CGRect(x: p.x - 3.5, y: p.y - 3.5, width: 7, height: 7)), with: .color(TVTheme.emerald))
            }
        }
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(Color.primary.opacity(0.04))
        )
    }
}
