import SwiftUI

struct GnssSignalView: View {
    @EnvironmentObject private var ble: BleManager
    @ObservedObject var sky: GnssSkyModel
    @Binding var showDevicePicker: Bool
    var embeddedInHub: Bool = false

    enum SatSortMode: String, CaseIterable {
        case cn0 = "C/N0"
        case constellation = "星座"
        case elevation = "仰角"
    }

    @State private var showRawNmea = false
    @State private var showSectorRadar = true
    @State private var selectedConstellation: ConstellationId?
    @State private var sortMode: SatSortMode = .cn0
    @State private var wakingGps = false
}

extension GnssSignalView {
    private var filteredSatellites: [SatRecord] {
        let base = selectedConstellation == nil
            ? sky.satellites
            : sky.satellites.filter { $0.constellation == selectedConstellation }
        return base.sorted { a, b in
            switch sortMode {
            case .cn0:
                let ac = a.cn0 ?? -1, bc = b.cn0 ?? -1
                if ac != bc { return ac > bc }
                return a.prn < b.prn
            case .constellation:
                if a.constellation.rawValue != b.constellation.rawValue {
                    return a.constellation.rawValue < b.constellation.rawValue
                }
                return (a.cn0 ?? -1) > (b.cn0 ?? -1)
            case .elevation:
                let ae = a.elevation ?? -1, be = b.elevation ?? -1
                if ae != be { return ae > be }
                return (a.cn0 ?? -1) > (b.cn0 ?? -1)
            }
        }
    }

    private var sectors: [SectorSignal] {
        NmeaParser.computeSectorSignals(filteredSatellites, sectorCount: 12)
    }

    private var driftStats: DriftStats? {
        NmeaParser.computeDriftStats(samples: sky.positionHistory, lockedOrigin: sky.lockedOrigin)
    }

    @ViewBuilder
    var body: some View {
        if embeddedInHub {
            signalScrollContent
        } else {
            NavigationStack {
                signalScrollContent
                    .navigationTitle("GNSS 信号")
                    .toolbar {
                        ToolbarItem(placement: .topBarTrailing) {
                            ConnectionPillButton(phase: ble.phase) {
                                showDevicePicker = true
                            }
                        }
                    }
            }
        }
    }

    private var signalScrollContent: some View {
        ScrollView {
            VStack(spacing: 14) {
                fixAndStreamCard
                summaryStrip
                skyPlotCard
                if sky.lastEpe != nil || sky.pdop != nil {
                    accuracyDetailCard
                }
                if let drift = driftStats {
                    driftScatterCard(drift)
                }
                if sky.trend.count >= 2 {
                    cn0TrendCard
                }
                cn0BarsCard
                rawNmeaDisclosure
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
        }
        .background(TVTheme.groupedBg)
    }

    // MARK: - Fix Quality (SPS / SBAS / 3D) + TTFF + Baseline + Wake Control

    private var fixAndStreamCard: some View {
        let fixQ = sky.lastGga?.fixQuality ?? 0
        let fixColor: Color = fixQ >= 2 ? TVTheme.emerald : (fixQ == 1 ? TVTheme.sky : .secondary)

        return TVCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 8) {
                    // SPS / DGPS-SBAS / 3D Fix Quality Pill
                    HStack(spacing: 5) {
                        Circle().fill(fixColor).frame(width: 8, height: 8)
                        Text(sky.fixDimensionAndQualityLabel)
                            .font(.caption.weight(.bold))
                            .foregroundStyle(fixColor)
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(Capsule().fill(fixColor.opacity(0.14)))

                    // TTFF stopwatch badge
                    if let done = sky.ttffCompletedS {
                        Text(String(format: "TTFF %.1fs ✓", done))
                            .font(.caption2.weight(.semibold).monospacedDigit())
                            .padding(.horizontal, 7)
                            .padding(.vertical, 4)
                            .background(Capsule().fill(TVTheme.emerald.opacity(0.14)))
                            .foregroundStyle(TVTheme.emerald)
                    } else if let start = sky.ttffStartAt {
                        TimelineView(.periodic(from: start, by: 0.5)) { ctx in
                            Text(String(format: "TTFF %.0fs…", max(0, ctx.date.timeIntervalSince(start))))
                                .font(.caption2.weight(.semibold).monospacedDigit())
                                .padding(.horizontal, 7)
                                .padding(.vertical, 4)
                                .background(Capsule().fill(TVTheme.amber.opacity(0.14)))
                                .foregroundStyle(TVTheme.amber)
                        }
                    }

                    Spacer()

                    // A/B Baseline button
                    Button {
                        TVTheme.hapticLight()
                        sky.toggleBaseline()
                    } label: {
                        Label(sky.baseline == nil ? "记基线" : "清基线", systemImage: sky.baseline == nil ? "bookmark" : "bookmark.fill")
                            .font(.caption2.weight(.semibold))
                            .fixedSize()
                    }
                    .buttonStyle(.bordered)
                    .tint(sky.baseline == nil ? .secondary : TVTheme.indigo)
                    .controlSize(.mini)
                    .disabled(sky.baseline == nil && sky.trackedCount == 0)
                }

                // Bottom row: Unified GPS state / one-tap wakeup + Pause
                HStack(spacing: 8) {
                    if let info = ble.sysInfo, ble.phase.isConnected {
                        let stColor = TVTheme.gpsStateColor(info.gpsState)
                        HStack(spacing: 5) {
                            Circle().fill(stColor).frame(width: 6, height: 6)
                            Text("GPS \(info.gpsState.label)")
                                .font(.caption.weight(.medium))
                                .foregroundStyle(.secondary)
                        }
                        if info.keepAliveRemainingS > 0 {
                            Label(Formatters.countdown(UInt32(info.keepAliveRemainingS)), systemImage: "timer")
                                .font(.caption2.weight(.semibold).monospacedDigit())
                                .foregroundStyle(TVTheme.amber)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 3)
                                .background(Capsule().fill(TVTheme.amber.opacity(0.14)))
                        }
                    } else {
                        Text(ble.phase.isConnected ? "实时监听 NMEA" : "未连接设备")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                    }

                    Spacer()

                    if ble.phase.isConnected,
                       let st = ble.sysInfo?.gpsState,
                       st == .idleOff || st == .initializing {
                        Button {
                            wakeGpsOnce()
                        } label: {
                            Label("唤醒 GPS", systemImage: "sun.max.fill")
                                .font(.caption.weight(.semibold))
                                .lineLimit(1)
                                .frame(height: 20)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(TVTheme.emerald)
                        .controlSize(.small)
                        .disabled(wakingGps)
                    }

                    Button {
                        TVTheme.hapticLight()
                        sky.isPaused.toggle()
                    } label: {
                        Image(systemName: sky.isPaused ? "play.fill" : "pause.fill")
                            .font(.caption.weight(.bold))
                            .frame(width: 18, height: 20)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }
        }
    }

    // MARK: - Summary Metrics (with optional A/B Baseline Delta)

    private var summaryStrip: some View {
        let top4Delta = deltaText(current: sky.top4MeanCn0, baseline: sky.baseline?.highCn0, unit: "dB")
        let epeDelta = deltaText(current: sky.lastEpe?.epe2dM, baseline: sky.baseline?.epe2dM, unit: "m")

        return LazyVGrid(columns: [
            GridItem(.flexible(), spacing: 10),
            GridItem(.flexible(), spacing: 10),
            GridItem(.flexible(), spacing: 10)
        ], spacing: 10) {
            MetricTile(
                icon: "sparkles",
                iconColor: TVTheme.cn0Color(sky.maxCn0),
                title: "Top4 均值",
                value: sky.top4MeanCn0.map { String(format: "%.1f dB", $0) } ?? "--",
                detail: top4Delta ?? (sky.maxCn0.map { "峰值 \($0) dB" } ?? "峰值 --")
            )
            MetricTile(
                icon: "scope",
                iconColor: TVTheme.sky,
                title: "追踪/可见",
                value: "\(sky.trackedCount)/\(sky.satellites.count)",
                detail: sky.lastGga.map { "解算 \($0.usedSats) 颗" } ?? "等待 GGA"
            )
            MetricTile(
                icon: "target",
                iconColor: epeColor(sky.lastEpe?.epe2dM),
                title: "2D 误差",
                value: sky.lastEpe.map { formatEpe($0.epe2dM) } ?? "--",
                detail: epeDelta ?? (sky.hdop.map { String(format: "HDOP %.1f", $0) } ?? "HDOP --")
            )
        }
    }

    private func deltaText(current: Double?, baseline: Double?, unit: String) -> String? {
        guard let c = current, let b = baseline else { return nil }
        let d = c - b
        return String(format: "Δ %@%.1f %@", d >= 0 ? "+" : "", d, unit)
    }

    private func epeColor(_ epeM: Double?) -> Color {
        guard let v = epeM else { return .secondary }
        if v <= 5.0 { return TVTheme.emerald }
        if v <= 20.0 { return TVTheme.amber }
        return TVTheme.rose
    }

    private func formatEpe(_ meters: Double) -> String {
        if meters >= 100 { return String(format: "%.0f m", meters) }
        return String(format: "%.1f m", meters)
    }

    private func epeQualityLabel(_ epeM: Double) -> String {
        if epeM <= 3.0 { return "极佳" }
        if epeM <= 8.0 { return "良好" }
        if epeM <= 20.0 { return "一般" }
        return "漂移较大"
    }

    // MARK: - Sky Plot Canvas (Constellation Shapes + 12-Sector Azimuth Radar)

    private var skyPlotCard: some View {
        TVCard {
            VStack(spacing: 12) {
                HStack {
                    Label("实时天空图", systemImage: "globe.asia.australia.fill")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    Toggle("方位扇区", isOn: $showSectorRadar)
                        .toggleStyle(.button)
                        .controlSize(.mini)
                        .font(.caption2.weight(.semibold))
                        .tint(TVTheme.sky)
                }

                SkyPlotCanvas(
                    satellites: filteredSatellites,
                    sectors: showSectorRadar ? sectors : []
                )
                .frame(height: 256)

                // C/N0 fill strength + in-use halo legend (matches Web AntennaPanel)
                HStack(spacing: 8) {
                    cn0LegendDot(color: TVTheme.emerald, label: "≥40")
                    cn0LegendDot(color: TVTheme.amber, label: "30-39")
                    cn0LegendDot(color: TVTheme.rose, label: "<30dB")
                    HStack(spacing: 3) {
                        Circle()
                            .strokeBorder(.secondary.opacity(0.7), style: StrokeStyle(lineWidth: 1.1, dash: [2, 1.5]))
                            .frame(width: 8, height: 8)
                        Text("未锁定").font(.system(size: 10)).foregroundStyle(.secondary).lineLimit(1)
                    }
                    HStack(spacing: 3) {
                        ZStack {
                            Circle()
                                .strokeBorder(TVTheme.sky.opacity(0.8), lineWidth: 1.1)
                                .frame(width: 10, height: 10)
                            Circle()
                                .fill(TVTheme.emerald)
                                .frame(width: 5, height: 5)
                        }
                        Text("解算中").font(.system(size: 10)).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer(minLength: 0)
                }
                .minimumScaleFactor(0.85)

                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        legendChip(title: "全部 (\(sky.satellites.count))", constellation: nil, color: .primary, selected: selectedConstellation == nil) {
                            selectedConstellation = nil
                        }
                        ForEach(ConstellationId.allCases) { cid in
                            let count = sky.satellites.filter { $0.constellation == cid }.count
                            if count > 0 {
                                legendChip(
                                    title: "\(cid.displayName) \(count)",
                                    constellation: cid,
                                    color: cid.color,
                                    selected: selectedConstellation == cid
                                ) {
                                    selectedConstellation = selectedConstellation == cid ? nil : cid
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func legendChip(title: String, constellation: ConstellationId?, color: Color, selected: Bool, action: @escaping () -> Void) -> some View {
        Button {
            TVTheme.hapticLight()
            action()
        } label: {
            HStack(spacing: 5) {
                if let cid = constellation {
                    ConstellationGlyphView(constellation: cid, size: 8)
                } else {
                    Circle().fill(color).frame(width: 7, height: 7)
                }
                Text(title).font(.caption.weight(.medium))
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(Capsule().fill(selected ? color.opacity(0.18) : Color.primary.opacity(0.06)))
            .overlay(Capsule().strokeBorder(selected ? color.opacity(0.6) : .clear, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }

    private func cn0LegendDot(color: Color, label: String) -> some View {
        HStack(spacing: 4) {
            Circle().fill(color).frame(width: 7.5, height: 7.5)
            Text(label)
                .font(.system(size: 10).monospacedDigit())
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Dedicated EPE & DOP Card

    private var accuracyDetailCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("定位精度 (EPE & DOP)", systemImage: "scope")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    if let epe = sky.lastEpe {
                        let col = epeColor(epe.epe2dM)
                        Text(epeQualityLabel(epe.epe2dM))
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Capsule().fill(col.opacity(0.16)))
                            .foregroundStyle(col)
                    }
                }

                if let epe = sky.lastEpe {
                    HStack(spacing: 10) {
                        epeMiniBox(label: "2D 水平", value: formatEpe(epe.epe2dM), color: epeColor(epe.epe2dM))
                        epeMiniBox(label: "3D 空间", value: formatEpe(epe.epe3dM), color: epeColor(epe.epe3dM * 0.65))
                        epeMiniBox(label: "高程 D", value: formatEpe(epe.downM), color: .primary)
                    }
                    Text(String(format: "N: %.2fm · E: %.2fm · D: %.2fm", epe.northM, epe.eastM, epe.downM))
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                }

                if sky.pdop != nil || sky.hdop != nil || sky.vdop != nil {
                    HStack(spacing: 14) {
                        Text("PDOP \(sky.pdop.map { String(format: "%.1f", $0) } ?? "--")")
                        Text("HDOP \(sky.hdop.map { String(format: "%.1f", $0) } ?? "--")")
                        Text("VDOP \(sky.vdop.map { String(format: "%.1f", $0) } ?? "--")")
                        Spacer()
                    }
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                }
            }
        }
    }

    private func epeMiniBox(label: String, value: String, color: Color) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label).font(.caption2).foregroundStyle(.secondary)
            Text(value)
                .font(.system(.callout, design: .rounded).weight(.bold))
                .monospacedDigit()
                .foregroundStyle(color)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Color.primary.opacity(0.04)))
    }

    // MARK: - Position Drift Scatter Plot (CEP50 / CEP95 / EPE)

    private func driftScatterCard(_ drift: DriftStats) -> some View {
        TVCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("静止漂移散点 (\(drift.points.count))", systemImage: "viewfinder")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    Button(sky.lockedOrigin == nil ? "锁原点" : "解锁") {
                        TVTheme.hapticLight()
                        sky.toggleLockOrigin()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)

                    Button("清零") {
                        TVTheme.hapticLight()
                        sky.resetDrift()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                }

                HStack(spacing: 14) {
                    Canvas { ctx, size in
                        let r = min(size.width, size.height) * 0.43
                        let c = CGPoint(x: size.width / 2, y: size.height / 2)

                        // Outer & mid reference rings
                        ctx.stroke(
                            Path(ellipseIn: CGRect(x: c.x - r, y: c.y - r, width: r * 2, height: r * 2)),
                            with: .color(.secondary.opacity(0.28)),
                            lineWidth: 1
                        )
                        ctx.stroke(
                            Path(ellipseIn: CGRect(x: c.x - r / 2, y: c.y - r / 2, width: r, height: r)),
                            with: .color(.secondary.opacity(0.16)),
                            style: StrokeStyle(lineWidth: 1, dash: [3, 3])
                        )

                        var cross = Path()
                        cross.move(to: CGPoint(x: c.x - r, y: c.y)); cross.addLine(to: CGPoint(x: c.x + r, y: c.y))
                        cross.move(to: CGPoint(x: c.x, y: c.y - r)); cross.addLine(to: CGPoint(x: c.x, y: c.y + r))
                        ctx.stroke(cross, with: .color(.secondary.opacity(0.16)), lineWidth: 1)

                        // CEP95 & CEP50 circles
                        if drift.points.count >= 5 {
                            let r95 = min(r, CGFloat(drift.cep95M / drift.scaleM) * r)
                            ctx.stroke(
                                Path(ellipseIn: CGRect(x: c.x - r95, y: c.y - r95, width: r95 * 2, height: r95 * 2)),
                                with: .color(TVTheme.amber.opacity(0.8)),
                                style: StrokeStyle(lineWidth: 1.2, dash: [3, 2])
                            )
                            let r50 = min(r, CGFloat(drift.cep50M / drift.scaleM) * r)
                            ctx.stroke(
                                Path(ellipseIn: CGRect(x: c.x - r50, y: c.y - r50, width: r50 * 2, height: r50 * 2)),
                                with: .color(TVTheme.emerald.opacity(0.9)),
                                lineWidth: 1.3
                            )
                        }

                        // Drift points (fading from old to new)
                        for (idx, pt) in drift.points.enumerated() {
                            let dx = max(-r, min(r, CGFloat(pt.eastM / drift.scaleM) * r))
                            let dy = max(-r, min(r, CGFloat(pt.northM / drift.scaleM) * r))
                            let isLast = idx == drift.points.count - 1
                            let pr: CGFloat = isLast ? 4.0 : 2.2
                            let rect = CGRect(x: c.x + dx - pr, y: c.y - dy - pr, width: pr * 2, height: pr * 2)
                            let col = isLast ? TVTheme.rose : TVTheme.sky.opacity(0.25 + 0.65 * pt.ageRatio)
                            ctx.fill(Path(ellipseIn: rect), with: .color(col))
                        }
                    }
                    .frame(width: 140, height: 140)

                    VStack(alignment: .leading, spacing: 8) {
                        driftStatRow(label: "量程半径", value: String(format: "±%.1f m", drift.scaleM), color: .secondary)
                        driftStatRow(label: "CEP50", value: String(format: "%.2f m", drift.cep50M), color: TVTheme.emerald)
                        driftStatRow(label: "CEP95", value: String(format: "%.2f m", drift.cep95M), color: TVTheme.amber)
                        driftStatRow(label: "最大偏移", value: String(format: "%.2f m", drift.maxM), color: .primary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private func driftStatRow(label: String, value: String, color: Color) -> some View {
        HStack {
            Text(label).font(.caption2).foregroundStyle(.secondary)
            Spacer()
            Text(value).font(.caption.weight(.semibold).monospacedDigit()).foregroundStyle(color)
        }
    }

    // MARK: - C/N0 Trend Sparkline (with Baseline Reference Line)

    private var cn0TrendCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Label("信噪比趋势 (近 90 秒)", systemImage: "waveform.path.ecg")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    Text(sky.baseline != nil ? "绿=Top4 · 蓝=均值 · 紫虚=基线" : "绿=Top4 · 蓝=均值")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }

                Canvas { ctx, size in
                    let samples = sky.trend
                    guard samples.count >= 2 else { return }

                    func yFor(_ val: Double) -> CGFloat {
                        let clamped = max(0, min(55, val))
                        return size.height - CGFloat(clamped / 55.0) * (size.height - 8) - 4
                    }

                    for ref in [30.0, 40.0] {
                        var line = Path()
                        let y = yFor(ref)
                        line.move(to: CGPoint(x: 0, y: y))
                        line.addLine(to: CGPoint(x: size.width, y: y))
                        ctx.stroke(line, with: .color(.secondary.opacity(0.2)), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                    }

                    if let base = sky.baseline {
                        var bLine = Path()
                        let y = yFor(base.highCn0)
                        bLine.move(to: CGPoint(x: 0, y: y))
                        bLine.addLine(to: CGPoint(x: size.width, y: y))
                        ctx.stroke(bLine, with: .color(TVTheme.indigo.opacity(0.8)), style: StrokeStyle(lineWidth: 1.4, dash: [5, 3]))
                    }

                    var top4Path = Path()
                    var meanPath = Path()
                    let step = size.width / CGFloat(max(1, samples.count - 1))
                    for (idx, s) in samples.enumerated() {
                        let x = CGFloat(idx) * step
                        let pTop = CGPoint(x: x, y: yFor(s.top4MeanCn0))
                        let pMean = CGPoint(x: x, y: yFor(s.meanCn0))
                        if idx == 0 {
                            top4Path.move(to: pTop)
                            meanPath.move(to: pMean)
                        } else {
                            top4Path.addLine(to: pTop)
                            meanPath.addLine(to: pMean)
                        }
                    }
                    ctx.stroke(top4Path, with: .color(TVTheme.emerald), style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
                    ctx.stroke(meanPath, with: .color(TVTheme.sky), style: StrokeStyle(lineWidth: 1.6, lineCap: .round, lineJoin: .round))
                }
                .frame(height: 86)
            }
        }
    }

    // MARK: - Satellite List (Sort Modes + NMEA 4.10 RF Signal Band)

    private var cn0BarsCard: some View {
        TVCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("卫星列表 (C/N0 dB-Hz)", systemImage: "chart.bar.fill")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    Picker("排序", selection: $sortMode) {
                        ForEach(SatSortMode.allCases, id: \.self) { m in
                            Text(m.rawValue).tag(m)
                        }
                    }
                    .pickerStyle(.segmented)
                    .frame(width: 146)
                }

                if filteredSatellites.isEmpty {
                    Text("暂无卫星数据——请确认设备在室外或点击上方「唤醒测天线」")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.vertical, 12)
                } else {
                    VStack(spacing: 7) {
                        ForEach(filteredSatellites.prefix(20)) { sat in
                            HStack(spacing: 7) {
                                HStack(spacing: 5) {
                                    ConstellationGlyphView(constellation: sat.constellation, size: 8)
                                    Text("\(sat.constellation.shortName)\(String(format: "%02d", sat.prn))")
                                        .font(.caption.weight(.semibold).monospaced())
                                        .frame(width: 48, alignment: .leading)
                                }

                                if let sig = sat.signalLabel {
                                    Text(sig)
                                        .font(.system(size: 9, weight: .semibold, design: .monospaced))
                                        .padding(.horizontal, 4)
                                        .padding(.vertical, 1.5)
                                        .background(RoundedRectangle(cornerRadius: 4).fill(Color.primary.opacity(0.06)))
                                        .foregroundStyle(.secondary)
                                }

                                GeometryReader { geo in
                                    let ratio = min(1.0, Double(sat.cn0 ?? 0) / 55.0)
                                    ZStack(alignment: .leading) {
                                        Capsule().fill(Color.primary.opacity(0.07))
                                        Capsule()
                                            .fill(TVTheme.cn0Color(sat.cn0))
                                            .frame(width: max(ratio > 0 ? 4 : 0, geo.size.width * ratio))
                                    }
                                }
                                .frame(height: 8)

                                Text(sat.cn0.map { "\($0)" } ?? "--")
                                    .font(.caption.weight(.semibold).monospacedDigit())
                                    .foregroundStyle(TVTheme.cn0Color(sat.cn0))
                                    .frame(width: 22, alignment: .trailing)

                                if let el = sat.elevation {
                                    Text("\(Int(el))°")
                                        .font(.caption2.monospacedDigit())
                                        .foregroundStyle(.secondary)
                                        .frame(width: 24, alignment: .trailing)
                                }

                                Image(systemName: sat.inUse ? "checkmark.circle.fill" : "circle")
                                    .font(.caption2)
                                    .foregroundStyle(sat.inUse ? TVTheme.emerald : .secondary.opacity(0.35))
                            }
                        }
                    }
                }
            }
        }
    }

    // MARK: - Raw NMEA Drawer

    private var rawNmeaDisclosure: some View {
        TVCard {
            DisclosureGroup("原始 NMEA 报文 (\(sky.rawNmeaLines.count))", isExpanded: $showRawNmea) {
                if sky.rawNmeaLines.isEmpty {
                    Text("尚无 NMEA 数据")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.top, 8)
                } else {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(Array(sky.rawNmeaLines.suffix(25).enumerated()), id: \.offset) { _, line in
                            Text(line)
                                .font(.system(size: 10, design: .monospaced))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 8)
                }
            }
            .font(.subheadline.weight(.semibold))
        }
    }

    private func wakeGpsOnce() {
        TVTheme.hapticLight()
        wakingGps = true
        Task {
            do {
                try await ble.triggerGpsWakeup()
                sky.startTtffIfUnfixed()
                TVTheme.hapticSuccess()
            } catch {
                TVTheme.hapticError()
                ble.log("唤醒 GPS 失败: \(error.localizedDescription)", level: .error)
            }
            wakingGps = false
        }
    }
}

// MARK: - Native SwiftUI Sky Plot Canvas (12-Sector Radar + Per-Constellation Shapes)

struct SkyPlotCanvas: View {
    let satellites: [SatRecord]
    var sectors: [SectorSignal] = []

    var body: some View {
        Canvas { ctx, size in
            let side = min(size.width, size.height)
            let radius = side * 0.42
            let center = CGPoint(x: size.width / 2, y: size.height / 2)

            // 12 × 30° Azimuth Sector C/N0 Radar Overlay
            for sec in sectors {
                guard let avg = sec.avgCn0, avg > 0 else { continue }
                let normR = radius * CGFloat(min(1.0, avg / 50.0))
                let startRad = Angle.degrees(sec.startDeg - 90.0)
                let endRad = Angle.degrees(sec.endDeg - 90.0)
                var wedge = Path()
                wedge.move(to: center)
                wedge.addArc(center: center, radius: normR, startAngle: startRad, endAngle: endRad, clockwise: false)
                wedge.closeSubpath()
                let fillCol = TVTheme.cn0Color(Int(avg.rounded())).opacity(0.14)
                ctx.fill(wedge, with: .color(fillCol))
            }

            // Concentric elevation rings: 0°, 30°, 60°
            for frac in [1.0, 2.0 / 3.0, 1.0 / 3.0] {
                let r = radius * frac
                let rect = CGRect(x: center.x - r, y: center.y - r, width: r * 2, height: r * 2)
                ctx.stroke(
                    Path(ellipseIn: rect),
                    with: .color(.secondary.opacity(frac == 1.0 ? 0.35 : 0.18)),
                    style: StrokeStyle(lineWidth: frac == 1.0 ? 1.2 : 1, dash: frac == 1.0 ? [] : [4, 4])
                )
            }

            var cross = Path()
            cross.move(to: CGPoint(x: center.x, y: center.y - radius))
            cross.addLine(to: CGPoint(x: center.x, y: center.y + radius))
            cross.move(to: CGPoint(x: center.x - radius, y: center.y))
            cross.addLine(to: CGPoint(x: center.x + radius, y: center.y))
            ctx.stroke(cross, with: .color(.secondary.opacity(0.16)), lineWidth: 1)

            let cardinals: [(String, CGPoint)] = [
                ("N", CGPoint(x: center.x, y: center.y - radius - 11)),
                ("S", CGPoint(x: center.x, y: center.y + radius + 11)),
                ("E", CGPoint(x: center.x + radius + 11, y: center.y)),
                ("W", CGPoint(x: center.x - radius - 11, y: center.y))
            ]
            for (text, pt) in cardinals {
                ctx.draw(
                    Text(text).font(.caption2.weight(.bold)).foregroundStyle(text == "N" ? TVTheme.rose : .secondary),
                    at: pt
                )
            }

            for sat in satellites {
                guard let el = sat.elevation, let az = sat.azimuth else { continue }
                let dist = ((90.0 - el) / 90.0) * Double(radius)
                let rad = (az - 90.0) * .pi / 180.0
                let cx = center.x + CGFloat(cos(rad) * dist)
                let cy = center.y + CGFloat(sin(rad) * dist)
                let tracked = (sat.cn0 ?? 0) > 0
                let dotR = CGFloat(tracked ? (4.4 + min(3.2, Double(sat.cn0 ?? 0) / 16.0)) : 4.6)
                let pt = CGPoint(x: cx, y: cy)
                let constColor = sat.constellation.color
                let fillCol = TVTheme.cn0Color(sat.cn0)

                // Outer halo ring for satellites actively used in the fix (matches Web AntennaPanel)
                if sat.inUse, tracked {
                    let haloR = dotR + 3.2
                    let haloRect = CGRect(x: cx - haloR, y: cy - haloR, width: haloR * 2, height: haloR * 2)
                    ctx.stroke(Path(ellipseIn: haloRect), with: .color(constColor.opacity(0.8)), lineWidth: 1.3)
                }

                // Shape + stroke = Constellation; Fill = C/N0 signal strength
                if sat.constellation == .sb {
                    let circleR = dotR * 0.9
                    let circlePath = Path(ellipseIn: CGRect(x: cx - circleR, y: cy - circleR, width: circleR * 2, height: circleR * 2))
                    let crossPath = ConstellationShapes.path(for: .sb, center: pt, radius: dotR)
                    if tracked {
                        ctx.fill(circlePath, with: .color(fillCol.opacity(0.92)))
                        ctx.stroke(circlePath, with: .color(constColor), lineWidth: 1.3)
                        ctx.stroke(crossPath, with: .color(constColor), style: StrokeStyle(lineWidth: 1.2, lineCap: .round))
                    } else {
                        ctx.stroke(circlePath, with: .color(constColor.opacity(0.65)), style: StrokeStyle(lineWidth: 1.2, dash: [2.2, 1.8]))
                        ctx.stroke(crossPath, with: .color(constColor.opacity(0.65)), style: StrokeStyle(lineWidth: 1.1, lineCap: .round))
                    }
                } else {
                    let shapePath = ConstellationShapes.path(for: sat.constellation, center: pt, radius: dotR)
                    if tracked {
                        ctx.fill(shapePath, with: .color(fillCol.opacity(0.92)))
                        ctx.stroke(shapePath, with: .color(constColor), lineWidth: 1.4)
                    } else {
                        ctx.stroke(shapePath, with: .color(constColor.opacity(0.65)), style: StrokeStyle(lineWidth: 1.3, dash: [2.2, 1.8]))
                    }
                }

                if sat.inUse || (sat.cn0 ?? 0) >= 30 {
                    ctx.draw(
                        Text("\(sat.prn)")
                            .font(.system(size: 8.5, weight: .semibold, design: .monospaced))
                            .foregroundStyle(.primary.opacity(0.85)),
                        at: CGPoint(x: cx, y: cy - dotR - (sat.inUse && tracked ? 8.5 : 6))
                    )
                }
            }
        }
    }
}

enum ConstellationShapes {
    static func path(for constellation: ConstellationId, center c: CGPoint, radius r: CGFloat) -> Path {
        var p = Path()
        switch constellation {
        case .gp:
            p.addEllipse(in: CGRect(x: c.x - r, y: c.y - r, width: r * 2, height: r * 2))
        case .gb:
            let d = r * 1.22
            p.move(to: CGPoint(x: c.x, y: c.y - d))
            p.addLine(to: CGPoint(x: c.x + d, y: c.y))
            p.addLine(to: CGPoint(x: c.x, y: c.y + d))
            p.addLine(to: CGPoint(x: c.x - d, y: c.y))
            p.closeSubpath()
        case .ga:
            let s = r * 1.7
            p.addRoundedRect(in: CGRect(x: c.x - s / 2, y: c.y - s / 2, width: s, height: s), cornerSize: CGSize(width: 1.5, height: 1.5))
        case .gl:
            let h = r * 1.25
            p.move(to: CGPoint(x: c.x, y: c.y - h))
            p.addLine(to: CGPoint(x: c.x + h * 0.95, y: c.y + h * 0.78))
            p.addLine(to: CGPoint(x: c.x - h * 0.95, y: c.y + h * 0.78))
            p.closeSubpath()
        case .gq:
            let hr = r * 1.15
            for i in 0 ..< 6 {
                let angle = (Double(i) * 60.0 - 30.0) * .pi / 180.0
                let pt = CGPoint(x: c.x + CGFloat(cos(angle)) * hr, y: c.y + CGFloat(sin(angle)) * hr)
                if i == 0 { p.move(to: pt) } else { p.addLine(to: pt) }
            }
            p.closeSubpath()
        case .sb:
            let arm = r * 1.05
            p.move(to: CGPoint(x: c.x - arm, y: c.y))
            p.addLine(to: CGPoint(x: c.x + arm, y: c.y))
            p.move(to: CGPoint(x: c.x, y: c.y - arm))
            p.addLine(to: CGPoint(x: c.x, y: c.y + arm))
        }
        return p
    }
}

struct ConstellationGlyphView: View {
    let constellation: ConstellationId
    let size: CGFloat

    var body: some View {
        Canvas { ctx, sz in
            let center = CGPoint(x: sz.width / 2, y: sz.height / 2)
            let r = sz.width * 0.42
            if constellation == .sb {
                let circleR = r * 0.85
                let circlePath = Path(ellipseIn: CGRect(x: center.x - circleR, y: center.y - circleR, width: circleR * 2, height: circleR * 2))
                let crossPath = ConstellationShapes.path(for: .sb, center: center, radius: r)
                ctx.stroke(circlePath, with: .color(constellation.color), lineWidth: 1.3)
                ctx.stroke(crossPath, with: .color(constellation.color), style: StrokeStyle(lineWidth: 1.3, lineCap: .round))
            } else {
                let p = ConstellationShapes.path(for: constellation, center: center, radius: r)
                ctx.fill(p, with: .color(constellation.color.opacity(0.22)))
                ctx.stroke(p, with: .color(constellation.color), lineWidth: 1.5)
            }
        }
        .frame(width: size, height: size)
    }
}
