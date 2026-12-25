import AnulusCore
import AppKit
import CoreGraphics
import Foundation
import ScreenCaptureKit
@testable import AnulusUI

/// Test-only support helpers extracted from `SnapshotRunner` so unit tests never depend on
/// production snapshot code or force `ScreenCaptureKit` into Release builds.
@MainActor
enum ShowcaseTestSupport {
    /// Captures a window composite at Retina 2x backing scale via `SCShareableContent.currentProcess`
    /// without activating the application or disturbing foreground windows.
    static func captureWindowComposite(window: NSWindow, to outputPath: String) async throws {
        let content = try await SCShareableContent.currentProcess
        let baseID = CGWindowID(window.windowNumber)
        guard let baseWindow = content.windows.first(where: { $0.windowID == baseID }) else {
            throw CocoaError(.fileWriteUnknown)
        }

        let filter = SCContentFilter(desktopIndependentWindow: baseWindow)
        let scale = max(2.0, CGFloat(filter.pointPixelScale))
        let config = SCStreamConfiguration()
        config.width = max(1, Int((baseWindow.frame.width * scale).rounded()))
        config.height = max(1, Int((baseWindow.frame.height * scale).rounded()))
        config.showsCursor = false
        config.ignoreGlobalClipSingleWindow = true
        let finalImage = try await SCScreenshotManager.captureImage(
            contentFilter: filter,
            configuration: config
        )

        let outputURL = URL(fileURLWithPath: outputPath)
        try FileManager.default.createDirectory(
            at: outputURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        let rep = NSBitmapImageRep(cgImage: finalImage)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            throw CocoaError(.fileWriteUnknown)
        }
        try png.write(to: outputURL, options: .atomic)
    }

    static func makeShowcaseStatsReport() -> (report: StatsReportInfo, workspaces: [String], hosts: [String]) {
        let workspaces = ["example-app", "example-docs", "example-sdk"]
        let hosts = ["workstation-a", "workstation-b", "build-node"]

        struct ModelProfile {
            let name: String
            let family: String
            let engine: String
            let cacheReadRatio: Double
            let inputRatio: Double
            let cacheWriteRatio: Double
            let reasoningOfOutput: Double
        }

        let catalog: [ModelProfile] = [
            .init(name: "alpha-pro", family: "Alpha", engine: "tool-a", cacheReadRatio: 0.905, inputRatio: 0.055, cacheWriteRatio: 0.025, reasoningOfOutput: 0.34),
            .init(name: "beta-sonnet", family: "Beta", engine: "tool-b", cacheReadRatio: 0.885, inputRatio: 0.068, cacheWriteRatio: 0.030, reasoningOfOutput: 0.30),
            .init(name: "gamma-fast", family: "Gamma", engine: "tool-c", cacheReadRatio: 0.820, inputRatio: 0.115, cacheWriteRatio: 0.040, reasoningOfOutput: 0.28),
            .init(name: "beta-opus", family: "Beta", engine: "tool-b", cacheReadRatio: 0.870, inputRatio: 0.075, cacheWriteRatio: 0.035, reasoningOfOutput: 0.42),
            .init(name: "alpha-mini", family: "Alpha", engine: "tool-a", cacheReadRatio: 0.845, inputRatio: 0.095, cacheWriteRatio: 0.035, reasoningOfOutput: 0.25),
        ]

        struct SeedSpec {
            let dayOffset: Int
            let hour: Int
            let minute: Int
            let workspaceIdx: Int
            let hostIdx: Int
            let taskId: String
            let briefVersion: String?
            let event: EventKindInfo
            let role: RoleInfo
            let reason: ReasonCodeInfo?
            let modelIdx: Int
            let profile: String?
            let duration: UInt64
            let tokensK: UInt64
            let costUsd: Double
            let estimated: Bool
            let summary: String?
        }

        let specs: [SeedSpec] = [
            // Day 0
            .init(dayOffset: 0, hour: 9, minute: 15, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-101", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 310, tokensK: 82_000, costUsd: 26.4, estimated: false, summary: "Implemented state synchronization and unit coverage for workspace routing."),
            .init(dayOffset: 0, hour: 10, minute: 40, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-101", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 195, tokensK: 48_000, costUsd: 14.2, estimated: false, summary: "Independent check passed across all 12 assertions."),
            .init(dayOffset: 0, hour: 14, minute: 20, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-204", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 142, tokensK: 28_000, costUsd: 4.8, estimated: true, summary: "Updated bilingual command reference tables."),
            .init(dayOffset: 0, hour: 15, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-204", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 130, tokensK: 26_000, costUsd: 7.4, estimated: false, summary: "Confirmed bilingual command shortcuts and markdown table alignment."),

            // Day 1
            .init(dayOffset: 1, hour: 11, minute: 10, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v1", event: .gapBlocked, role: .l3, reason: .specGap, modelIdx: 0, profile: "code", duration: 185, tokensK: 34_000, costUsd: 10.5, estimated: false, summary: "Requested clarification on empty-state fallback metrics."),
            .init(dayOffset: 1, hour: 15, minute: 35, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 360, tokensK: 96_000, costUsd: 31.2, estimated: false, summary: "Completed two-column layout and native sidebar metrics."),
            .init(dayOffset: 1, hour: 16, minute: 50, workspaceIdx: 0, hostIdx: 1, taskId: "UI-305", briefVersion: "v2", event: .verifyRework, role: .verify, reason: .techBug, modelIdx: 1, profile: "verify", duration: 215, tokensK: 52_000, costUsd: 15.8, estimated: false, summary: "Detected clipped label width at minimum window width."),
            .init(dayOffset: 1, hour: 21, minute: 25, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v3", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 295, tokensK: 74_000, costUsd: 24.1, estimated: false, summary: "Adjusted column proportions and added width regression tests."),
            .init(dayOffset: 1, hour: 22, minute: 45, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v3", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 180, tokensK: 42_000, costUsd: 12.6, estimated: false, summary: "Verified layout bounds and high-contrast borders."),

            // Day 2
            .init(dayOffset: 2, hour: 9, minute: 30, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-112", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 3, profile: "deep", duration: 540, tokensK: 135_000, costUsd: 54.0, estimated: false, summary: "Refactored transport framing with bounded retries."),
            .init(dayOffset: 2, hour: 13, minute: 15, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-112", briefVersion: "v1", event: .needsHuman, role: .verify, reason: .humanGate, modelIdx: 0, profile: "verify", duration: 260, tokensK: 61_000, costUsd: 19.4, estimated: false, summary: "Automated checks passed; device latency check pending sign-off."),
            .init(dayOffset: 2, hour: 22, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-209", briefVersion: "v1", event: .handoffDelivered, role: .l2Handoff, reason: .ok, modelIdx: 1, profile: "general", duration: 210, tokensK: 46_000, costUsd: 13.5, estimated: false, summary: "Synchronized changelog entries across release tracks."),

            // Day 3
            .init(dayOffset: 3, hour: 10, minute: 5, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-108", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 245, tokensK: 68_000, costUsd: 21.0, estimated: false, summary: "Added local timezone trend bucketing with DST safety."),
            .init(dayOffset: 3, hour: 11, minute: 40, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-108", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 190, tokensK: 49_000, costUsd: 15.1, estimated: false, summary: "All timezone and streak boundary tests passed."),
            .init(dayOffset: 3, hour: 19, minute: 40, workspaceIdx: 0, hostIdx: 1, taskId: "UI-310", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 4, profile: "fast", duration: 124, tokensK: 29_000, costUsd: 5.8, estimated: false, summary: "Added compact number formatting for token badge labels."),
            .init(dayOffset: 3, hour: 23, minute: 15, workspaceIdx: 0, hostIdx: 1, taskId: "UI-310", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 148, tokensK: 34_000, costUsd: 9.8, estimated: false, summary: "Confirmed formatting thresholds across thousand, million, and billion scales."),

            // Day 4
            .init(dayOffset: 4, hour: 1, minute: 20, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-115", briefVersion: "v1", event: .failed, role: .l3, reason: .envIssue, modelIdx: 2, profile: "fast", duration: 72, tokensK: 14_000, costUsd: 2.6, estimated: true, summary: "Transient sandbox timeout during integration harness startup."),
            .init(dayOffset: 4, hour: 11, minute: 30, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-115", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 220, tokensK: 64_000, costUsd: 19.2, estimated: false, summary: "Stabilized integration socket teardown and retry backoff."),
            .init(dayOffset: 4, hour: 15, minute: 5, workspaceIdx: 2, hostIdx: 1, taskId: "SDK-115", briefVersion: "v2", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 175, tokensK: 43_000, costUsd: 13.8, estimated: false, summary: "Clean pass with zero lingering child processes."),

            // Day 5
            .init(dayOffset: 5, hour: 10, minute: 25, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 4, profile: "fast", duration: 138, tokensK: 31_000, costUsd: 6.4, estimated: false, summary: "Polished dark-mode chart gridlines and capsule indicators."),
            .init(dayOffset: 5, hour: 14, minute: 50, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v1", event: .verifyRework, role: .verify, reason: .techBug, modelIdx: 1, profile: "verify", duration: 165, tokensK: 39_000, costUsd: 11.4, estimated: false, summary: "Detected missing minimum arc angle on sub-1% donut sectors."),
            .init(dayOffset: 5, hour: 18, minute: 20, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 4, profile: "fast", duration: 130, tokensK: 30_000, costUsd: 6.1, estimated: false, summary: "Enforced minimum visual sector arc while preserving exact legend shares."),
            .init(dayOffset: 5, hour: 20, minute: 15, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v2", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 152, tokensK: 36_000, costUsd: 10.6, estimated: false, summary: "All five donut sectors rendered cleanly in light and dark palettes."),

            // Day 6
            .init(dayOffset: 6, hour: 10, minute: 40, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 158, tokensK: 35_000, costUsd: 5.9, estimated: true, summary: "Documented export schema for JSON, CSV, and Markdown."),
            .init(dayOffset: 6, hour: 13, minute: 15, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v1", event: .verifyRework, role: .verify, reason: .techBug, modelIdx: 0, profile: "verify", duration: 188, tokensK: 44_000, costUsd: 14.0, estimated: false, summary: "Corrected column header ordering in CSV sample."),
            .init(dayOffset: 6, hour: 16, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 146, tokensK: 33_000, costUsd: 5.5, estimated: true, summary: "Aligned CSV header columns with exporter output order."),
            .init(dayOffset: 6, hour: 21, minute: 45, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v2", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 164, tokensK: 38_000, costUsd: 12.1, estimated: false, summary: "Verified CSV header parity across sample fixtures."),

            // Day 7
            .init(dayOffset: 7, hour: 9, minute: 30, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-119", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 380, tokensK: 108_000, costUsd: 35.4, estimated: false, summary: "Implemented four-quadrant efficiency aggregation over L3 receipts."),
            .init(dayOffset: 7, hour: 11, minute: 50, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-119", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 205, tokensK: 54_000, costUsd: 16.4, estimated: false, summary: "Confirmed deterministic median lines and quadrant labels."),
            .init(dayOffset: 7, hour: 14, minute: 15, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-219", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 148, tokensK: 32_000, costUsd: 5.3, estimated: true, summary: "Added workspace routing examples for multi-repo setups."),
            .init(dayOffset: 7, hour: 16, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-219", briefVersion: "v1", event: .verifyRework, role: .verify, reason: .specGap, modelIdx: 1, profile: "verify", duration: 156, tokensK: 37_000, costUsd: 10.9, estimated: false, summary: "Clarified optional fallback order for verify profiles."),
            .init(dayOffset: 7, hour: 17, minute: 20, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-121", briefVersion: "v1", event: .externalBlocked, role: .l3, reason: .externalDep, modelIdx: 2, profile: "general", duration: 96, tokensK: 19_000, costUsd: 3.4, estimated: true, summary: "Waiting on upstream package mirror update."),

            // Day 8
            .init(dayOffset: 8, hour: 10, minute: 15, workspaceIdx: 0, hostIdx: 0, taskId: "UI-318", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 232, tokensK: 72_000, costUsd: 22.8, estimated: false, summary: "Added menu bar Statistics command group with five module shortcuts."),
            .init(dayOffset: 8, hour: 13, minute: 40, workspaceIdx: 0, hostIdx: 1, taskId: "UI-318", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 178, tokensK: 47_000, costUsd: 14.9, estimated: false, summary: "Verified single-window reuse and shortcut bindings."),
            .init(dayOffset: 8, hour: 17, minute: 10, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-123", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 3, profile: "deep", duration: 505, tokensK: 124_000, costUsd: 49.5, estimated: false, summary: "Hardened incremental ledger deduplication across synced hosts."),
            .init(dayOffset: 8, hour: 19, minute: 25, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-123", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 212, tokensK: 53_000, costUsd: 16.8, estimated: false, summary: "Verified deterministic event ordering across multi-host shards."),
            .init(dayOffset: 8, hour: 22, minute: 35, workspaceIdx: 0, hostIdx: 0, taskId: "UI-319", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 3, profile: "deep", duration: 485, tokensK: 118_000, costUsd: 48.2, estimated: false, summary: "Built activity rhythm charts for hourly and weekday buckets."),

            // Day 9
            .init(dayOffset: 9, hour: 2, minute: 10, workspaceIdx: 0, hostIdx: 0, taskId: "UI-319", briefVersion: "v1", event: .needsHuman, role: .verify, reason: .humanGate, modelIdx: 0, profile: "verify", duration: 240, tokensK: 58_000, costUsd: 18.6, estimated: false, summary: "Automated checks green; visual inspection pending on Retina display."),
            .init(dayOffset: 9, hour: 11, minute: 20, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-221", briefVersion: "v1", event: .handoffDelivered, role: .l2Handoff, reason: .ok, modelIdx: 1, profile: "general", duration: 190, tokensK: 41_000, costUsd: 12.1, estimated: false, summary: "Synced localization catalog across desktop modules."),
            .init(dayOffset: 9, hour: 14, minute: 10, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-124", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 215, tokensK: 62_000, costUsd: 18.8, estimated: false, summary: "Isolated model efficiency metrics by family and L3 role."),
            .init(dayOffset: 9, hour: 16, minute: 25, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-124", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 2, profile: "verify", duration: 144, tokensK: 31_000, costUsd: 5.2, estimated: true, summary: "Confirmed cross-family isolation and verify-only omission."),
            .init(dayOffset: 9, hour: 19, minute: 55, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-125", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 335, tokensK: 89_000, costUsd: 29.1, estimated: false, summary: "Hardened export streaming and UTF-8 escaping."),

            // Day 10
            .init(dayOffset: 10, hour: 8, minute: 50, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-125", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 196, tokensK: 51_000, costUsd: 15.2, estimated: false, summary: "Verified JSON, CSV, and Markdown parity."),
            .init(dayOffset: 10, hour: 10, minute: 45, workspaceIdx: 0, hostIdx: 1, taskId: "CORE-128", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 228, tokensK: 66_000, costUsd: 20.4, estimated: false, summary: "Reconciled KPI rework totals with unlinked verification receipts."),
            .init(dayOffset: 10, hour: 12, minute: 30, workspaceIdx: 0, hostIdx: 1, taskId: "CORE-128", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 3, profile: "verify", duration: 230, tokensK: 56_000, costUsd: 23.6, estimated: false, summary: "Confirmed tech rework counts match rate across partial attribution."),
            .init(dayOffset: 10, hour: 14, minute: 15, workspaceIdx: 1, hostIdx: 0, taskId: "DOCS-226", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 325, tokensK: 84_000, costUsd: 27.6, estimated: false, summary: "Published bilingual copy lint checklist for desktop charts."),
            .init(dayOffset: 10, hour: 15, minute: 50, workspaceIdx: 1, hostIdx: 0, taskId: "DOCS-226", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 3, profile: "verify", duration: 248, tokensK: 60_000, costUsd: 25.2, estimated: false, summary: "Copy lint gate passed with zero dead keys and full parity."),
            .init(dayOffset: 10, hour: 17, minute: 30, workspaceIdx: 0, hostIdx: 0, taskId: "UI-322", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 348, tokensK: 94_000, costUsd: 30.8, estimated: false, summary: "Added status filters and keyword search to the runs table."),
            .init(dayOffset: 10, hour: 20, minute: 50, workspaceIdx: 0, hostIdx: 0, taskId: "UI-322", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 3, profile: "verify", duration: 265, tokensK: 66_000, costUsd: 28.4, estimated: false, summary: "Verified reverse chronological ordering and row expansion."),

            // Interactive turns
            .init(dayOffset: 2, hour: 10, minute: 8, workspaceIdx: 0, hostIdx: 0, taskId: "sess_71f8d4c9a6b0e2f583c1a7d94b2e650c", briefVersion: nil, event: .interactiveTurn, role: .l1, reason: nil, modelIdx: 0, profile: nil, duration: 41, tokensK: 218, costUsd: 0.17, estimated: false, summary: nil),
            .init(dayOffset: 7, hour: 15, minute: 40, workspaceIdx: 1, hostIdx: 1, taskId: "sess_d3a6ce20f7498b21503ea9847d6bc15f", briefVersion: nil, event: .interactiveTurn, role: .l2Interactive, reason: nil, modelIdx: 4, profile: nil, duration: 12, tokensK: 34, costUsd: 0.02, estimated: false, summary: nil),
            .init(dayOffset: 10, hour: 19, minute: 14, workspaceIdx: 1, hostIdx: 1, taskId: "sess_d3a6ce20f7498b21503ea9847d6bc15f", briefVersion: nil, event: .interactiveTurn, role: .l2Interactive, reason: nil, modelIdx: 4, profile: nil, duration: 23, tokensK: 84, costUsd: 0.05, estimated: false, summary: nil),
            .init(dayOffset: 10, hour: 21, minute: 5, workspaceIdx: 0, hostIdx: 0, taskId: "sess_71f8d4c9a6b0e2f583c1a7d94b2e650c", briefVersion: nil, event: .interactiveTurn, role: .l1, reason: nil, modelIdx: 0, profile: nil, duration: 62, tokensK: 305, costUsd: 0.22, estimated: false, summary: nil),
        ]

        var utcCal = Calendar(identifier: .gregorian)
        utcCal.timeZone = TimeZone(secondsFromGMT: 0) ?? .gmt
        let baseDate = utcCal.date(from: DateComponents(year: 2026, month: 12, day: 10, hour: 0, minute: 0)) ?? Date()

        let showcaseRuns: [StatsRunInfo] = specs.enumerated().map { idx, spec in
            let date = utcCal.date(byAdding: .day, value: spec.dayOffset, to: baseDate)
                .flatMap { utcCal.date(byAdding: .hour, value: spec.hour, to: $0) }
                .flatMap { utcCal.date(byAdding: .minute, value: spec.minute, to: $0) }
                ?? baseDate
            let profile = catalog[spec.modelIdx]
            let totalTok = spec.tokensK * 1_000
            let cacheRead = UInt64(Double(totalTok) * profile.cacheReadRatio)
            let input = UInt64(Double(totalTok) * profile.inputRatio)
            let cacheWrite = UInt64(Double(totalTok) * profile.cacheWriteRatio)
            let output = totalTok - cacheRead - input - cacheWrite
            let reasoning = UInt64(Double(output) * profile.reasoningOfOutput)
            return StatsRunInfo(
                workspace: workspaces[spec.workspaceIdx],
                host: hosts[spec.hostIdx],
                taskId: spec.taskId,
                jobId: spec.event == .interactiveTurn ? nil : "sample-job-\(idx + 1)",
                briefVersion: spec.briefVersion,
                eventId: "sample-event-\(idx + 1)",
                ts: date.ISO8601Format(),
                latestEvent: spec.event,
                role: spec.role,
                engine: profile.engine,
                model: profile.name,
                modelFamily: profile.family,
                profile: spec.profile,
                durationSec: spec.duration,
                reasonCode: spec.reason,
                usage: LedgerUsageInfo(
                    inputTokens: input,
                    outputTokens: output,
                    cacheReadTokens: cacheRead,
                    cacheWriteTokens: cacheWrite,
                    reasoningTokens: reasoning,
                    costUsd: spec.costUsd,
                    costEstimated: spec.estimated
                ),
                summary: spec.summary
            )
        }.sorted { ($0.ts, $0.eventId) < ($1.ts, $1.eventId) }

        func summarize(_ subset: [StatsRunInfo]) -> StatsMetricsInfo {
            var totalRuns: UInt64 = 0
            var deliveries: UInt64 = 0
            var verifyPassed: UInt64 = 0
            var verifyRework: UInt64 = 0
            var techReworks: UInt64 = 0
            var failures: UInt64 = 0
            var envIssues: UInt64 = 0
            var reasonCodes: [String: UInt64] = [:]
            func reasonWireName(_ code: ReasonCodeInfo) -> String {
                switch code {
                case .ok: return "ok"
                case .techBug: return "tech_bug"
                case .specGap: return "spec_gap"
                case .whitelistGap: return "whitelist_gap"
                case .envIssue: return "env_issue"
                case .humanGate: return "human_gate"
                case .externalDep: return "external_dep"
                case .scopeConflict: return "scope_conflict"
                }
            }
            var durations: [UInt64] = []
            var inputSum: UInt64 = 0
            var outputSum: UInt64 = 0
            var cacheReadSum: UInt64 = 0
            var cacheWriteSum: UInt64 = 0
            var reasoningSum: UInt64 = 0
            var reportedInputSum: UInt64 = 0
            var actualUsd = 0.0
            var estimatedUsd = 0.0
            var actualSamples: UInt64 = 0
            var estimatedSamples: UInt64 = 0

            for run in subset {
                if run.latestEvent != .interactiveTurn {
                    totalRuns += 1
                    switch run.latestEvent {
                    case .delivered, .handoffDelivered:
                        deliveries += 1
                    case .verifyPassed, .needsHuman:
                        verifyPassed += 1
                    case .verifyRework:
                        verifyRework += 1
                        if run.reasonCode == .techBug {
                            techReworks += 1
                        }
                    case .failed, .externalBlocked, .aborted, .handoffEscalated:
                        failures += 1
                    default:
                        break
                    }
                    if let reason = run.reasonCode {
                        reasonCodes[reasonWireName(reason), default: 0] += 1
                        if reason == .envIssue {
                            envIssues += 1
                        }
                    }
                }
                if let dur = run.durationSec {
                    durations.append(dur)
                }
                if let usage = run.usage {
                    let input = usage.inputTokens ?? 0
                    let cacheWrite = usage.cacheWriteTokens ?? 0
                    inputSum += input
                    outputSum += usage.outputTokens ?? 0
                    cacheWriteSum += cacheWrite
                    reasoningSum += usage.reasoningTokens ?? 0
                    if let cacheRead = usage.cacheReadTokens {
                        cacheReadSum += cacheRead
                        reportedInputSum += input + cacheRead + cacheWrite
                    }
                    if let cost = usage.costUsd, cost.isFinite, cost >= 0 {
                        if usage.costEstimated {
                            estimatedUsd += cost
                            estimatedSamples += 1
                        } else {
                            actualUsd += cost
                            actualSamples += 1
                        }
                    }
                }
            }

            let decided = verifyPassed + verifyRework
            let reworkRate = decided > 0 ? Double(verifyRework) / Double(decided) : nil
            let techBugRate = decided > 0 ? Double(techReworks) / Double(decided) : nil
            let cacheHitRate = reportedInputSum > 0 ? Double(cacheReadSum) / Double(reportedInputSum) : nil

            var meanDur: Double?
            var medianDur: Double?
            var p90Dur: UInt64?
            if !durations.isEmpty {
                durations.sort()
                let count = durations.count
                let totalDur = durations.reduce(UInt64(0), +)
                meanDur = Double(totalDur) / Double(count)
                medianDur = (Double(durations[(count - 1) / 2]) + Double(durations[count / 2])) / 2.0
                p90Dur = durations[count - count / 10 - 1]
            }

            return StatsMetricsInfo(
                totalRuns: totalRuns,
                deliveries: deliveries,
                verifyPassed: verifyPassed,
                verifyRework: verifyRework,
                reworkRate: reworkRate,
                techBugReworkRate: techBugRate,
                reasonCodes: reasonCodes,
                failures: failures,
                envIssues: envIssues,
                meanDurationSec: meanDur,
                medianDurationSec: medianDur,
                p90DurationSec: p90Dur,
                tokens: StatsTokenTotalsInfo(
                    input: String(inputSum),
                    output: String(outputSum),
                    cacheRead: String(cacheReadSum),
                    cacheWrite: String(cacheWriteSum),
                    reasoning: String(reasoningSum)
                ),
                cacheHitRate: cacheHitRate,
                cost: StatsCostTotalsInfo(
                    actualUsd: actualUsd,
                    estimatedUsd: estimatedUsd,
                    actualSamples: actualSamples,
                    estimatedSamples: estimatedSamples
                )
            )
        }

        let trialMinSamples = 5

        func buildModels(_ subset: [StatsRunInfo]) -> [StatsModelStatsInfo] {
            var grouped: [String?: [StatsRunInfo]] = [:]
            for run in subset {
                grouped[run.model, default: []].append(run)
            }
            return grouped.map { name, rows in
                let metrics = summarize(rows)
                return StatsModelStatsInfo(
                    name: name,
                    isTrial: name != nil && metrics.totalRuns < trialMinSamples,
                    metrics: metrics
                )
            }.sorted { lhs, rhs in
                if lhs.metrics.totalRuns != rhs.metrics.totalRuns {
                    return lhs.metrics.totalRuns > rhs.metrics.totalRuns
                }
                return (lhs.name ?? "") < (rhs.name ?? "")
            }
        }

        func buildGroups(_ subset: [StatsRunInfo], key: (StatsRunInfo) -> String?) -> [StatsGroupStatsInfo] {
            var grouped: [String?: [StatsRunInfo]] = [:]
            for run in subset {
                grouped[key(run), default: []].append(run)
            }
            return grouped.map { name, rows in
                StatsGroupStatsInfo(name: name, metrics: summarize(rows))
            }.sorted { lhs, rhs in
                if lhs.metrics.totalRuns != rhs.metrics.totalRuns {
                    return lhs.metrics.totalRuns > rhs.metrics.totalRuns
                }
                return (lhs.name ?? "") < (rhs.name ?? "")
            }
        }

        var familyBuckets: [String: [StatsRunInfo]] = [:]
        for run in showcaseRuns {
            familyBuckets[run.modelFamily ?? "unknown", default: []].append(run)
        }
        let byModelFamily: [StatsFamilyStatsInfo] = familyBuckets.map { name, rows in
            StatsFamilyStatsInfo(
                name: name,
                metrics: summarize(rows),
                models: buildModels(rows)
            )
        }.sorted { lhs, rhs in
            if lhs.metrics.totalRuns != rhs.metrics.totalRuns {
                return lhs.metrics.totalRuns > rhs.metrics.totalRuns
            }
            return lhs.name < rhs.name
        }

        struct DeliveryKey: Hashable {
            let workspace: String
            let taskId: String
            let briefVersion: String?
        }
        struct AttributionKey: Hashable {
            let family: String
            let model: String?
        }

        var deliveriesByTask: [DeliveryKey: StatsRunInfo] = [:]
        for run in showcaseRuns where run.latestEvent == .delivered {
            deliveriesByTask[DeliveryKey(workspace: run.workspace, taskId: run.taskId, briefVersion: run.briefVersion)] = run
        }

        var attributionCounts: [AttributionKey: (passed: UInt64, rework: UInt64, techBug: UInt64)] = [:]
        for run in showcaseRuns {
            guard run.latestEvent == .verifyPassed || run.latestEvent == .needsHuman || run.latestEvent == .verifyRework else {
                continue
            }
            let dKey = DeliveryKey(workspace: run.workspace, taskId: run.taskId, briefVersion: run.briefVersion)
            guard let parent = deliveriesByTask[dKey] else { continue }
            let aKey = AttributionKey(family: parent.modelFamily ?? "unknown", model: parent.model)
            var entry = attributionCounts[aKey] ?? (0, 0, 0)
            if run.latestEvent == .verifyPassed || run.latestEvent == .needsHuman {
                entry.passed += 1
            } else {
                entry.rework += 1
                if run.reasonCode == .techBug {
                    entry.techBug += 1
                }
            }
            attributionCounts[aKey] = entry
        }

        let l3AttributedQuality: [StatsAttributedQualityInfo] = attributionCounts.map { key, counts in
            let decided = Double(counts.passed + counts.rework)
            return StatsAttributedQualityInfo(
                modelFamily: key.family,
                model: key.model,
                verifyPassed: counts.passed,
                verifyRework: counts.rework,
                techBug: counts.techBug,
                reworkRate: decided > 0 ? Double(counts.rework) / decided : 0,
                techBugReworkRate: decided > 0 ? Double(counts.techBug) / decided : 0
            )
        }.sorted { lhs, rhs in
            let lhsSamples = lhs.verifyPassed + lhs.verifyRework
            let rhsSamples = rhs.verifyPassed + rhs.verifyRework
            if lhsSamples != rhsSamples {
                return lhsSamples > rhsSamples
            }
            return (lhs.model ?? lhs.modelFamily) < (rhs.model ?? rhs.modelFamily)
        }

        let report = StatsReportInfo(
            overall: summarize(showcaseRuns),
            byModelFamily: byModelFamily,
            byModel: buildModels(showcaseRuns),
            byEngine: buildGroups(showcaseRuns) { $0.engine },
            byProfile: buildGroups(showcaseRuns) { $0.profile },
            byWorkspace: buildGroups(showcaseRuns) { $0.workspace },
            runs: showcaseRuns,
            l3AttributedQuality: l3AttributedQuality
        )
        return (report, workspaces, hosts)
    }
}
