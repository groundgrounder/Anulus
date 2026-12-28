import AnulusCore
import AppKit
import Foundation
import SwiftUI
import Testing
@testable import AnulusUI

@Suite("User Input Form Validation, State Machine & Privacy")
@MainActor
struct UserInputCardTests {
    private func makeSessionOverview(
        id: String = "s-input",
        permissionMode: PermissionModeInfo = .interactive,
        state: SessionStateInfo = .running
    ) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: nil,
            title: "Input test",
            briefVersion: nil,
            role: .l2Interactive,
            workspace: "app",
            cwd: "/tmp/ws",
            engine: "sample",
            model: "sample-v2",
            requestedModel: nil,
            jobId: nil,
            taskId: nil,
            governanceWorkspace: nil,
            parentSessionId: nil,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: state,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: permissionMode,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: SessionControlsInfo(
                    models: [],
                    thoughtLevels: [],
                    currentModelId: nil,
                    currentThoughtLevelId: nil,
                    modelConfigId: nil,
                    thoughtLevelConfigId: nil
                ),
                activeTurn: 1,
                capabilities: nil,
                engineSessionId: nil,
                exit: nil
            )
        )
    }

    private func makeField(
        id: String,
        kind: UserInputFieldKindInfo,
        label: String? = nil,
        required: Bool = true,
        allowOther: Bool = false,
        isSecret: Bool = false,
        options: [UserInputOptionInfo] = [],
        defaultValues: [String] = [],
        defaultBool: Bool? = nil,
        minItems: UInt64? = nil,
        maxItems: UInt64? = nil
    ) -> UserInputFieldInfo {
        UserInputFieldInfo(
            id: id,
            header: nil,
            label: label ?? id,
            description: nil,
            kind: kind,
            required: required,
            allowOther: allowOther,
            isSecret: isSecret,
            options: options,
            defaultValues: defaultValues,
            defaultBool: defaultBool,
            minItems: minItems,
            maxItems: maxItems
        )
    }

    @Test("Validator covers all 6 field kinds, duplicate labels by index, allowOther, and protocol limits")
    func validatorAllFieldKindsAndLimits() {
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }

        // 1. SingleSelect with duplicate labels distinguishes choices by index.
        let dupField = makeField(
            id: "dup",
            kind: .singleSelect,
            allowOther: true,
            options: [
                .init(value: "val-first", label: "Same Label", description: "First"),
                .init(value: "val-second", label: "Same Label", description: "Second"),
            ]
        )
        let dupReq = UserInputRequestInfo(id: 1, turnId: 1, itemId: nil, title: "Pick", fields: [dupField])
        var dupDraft = UserInputFormDraft(request: dupReq)
        dupDraft.fields["dup"]?.selectedSingleIndex = 1
        #expect(
            UserInputFormValidator.validate(request: dupReq, draft: dupDraft)
                == .valid(answers: [.init(fieldId: "dup", values: ["val-second"], boolValue: nil)])
        )

        // allowOther + required blocks blank/whitespace input.
        dupDraft.fields["dup"] = .init(usingOther: true, otherText: "   ")
        if case let .invalid(fieldErrors, _) = UserInputFormValidator.validate(request: dupReq, draft: dupDraft) {
            #expect(fieldErrors["dup"] == L10n.string("user_input.error.other_required"))
        } else {
            Issue.record("Expected blank Other error")
        }

        // allowOther + non-blank succeeds.
        dupDraft.fields["dup"] = .init(usingOther: true, otherText: "custom")
        #expect(
            UserInputFormValidator.validate(request: dupReq, draft: dupDraft)
                == .valid(answers: [.init(fieldId: "dup", values: ["custom"], boolValue: nil)])
        )

        // allowOther + optional + blank omits the field.
        let optOtherReq = UserInputRequestInfo(
            id: 2,
            turnId: 1,
            itemId: nil,
            title: nil,
            fields: [makeField(id: "opt", kind: .singleSelect, required: false, allowOther: true)]
        )
        let optOtherDraft = UserInputFormDraft(fields: ["opt": .init(usingOther: true, otherText: "  ")])
        #expect(UserInputFormValidator.validate(request: optOtherReq, draft: optOtherDraft) == .valid(answers: []))

        // 2. MultiSelect enforces minItems, maxItems, unique values, and required minItems == 0.
        let multiField = makeField(
            id: "multi",
            kind: .multiSelect,
            options: [
                .init(value: "a", label: "A", description: nil),
                .init(value: "b", label: "B", description: nil),
                .init(value: "c", label: "C", description: nil),
            ],
            minItems: 2,
            maxItems: 2
        )
        let multiReq = UserInputRequestInfo(id: 3, turnId: 1, itemId: nil, title: nil, fields: [multiField])
        var multiDraft = UserInputFormDraft(request: multiReq)
        multiDraft.fields["multi"]?.selectedMultiIndices = [0]
        if case let .invalid(fieldErrors, _) = UserInputFormValidator.validate(request: multiReq, draft: multiDraft) {
            #expect(fieldErrors["multi"]?.contains("2") == true)
        } else {
            Issue.record("Expected minItems error")
        }
        multiDraft.fields["multi"]?.selectedMultiIndices = [0, 1, 2]
        if case let .invalid(fieldErrors, _) = UserInputFormValidator.validate(request: multiReq, draft: multiDraft) {
            #expect(fieldErrors["multi"]?.contains("2") == true)
        } else {
            Issue.record("Expected maxItems error")
        }
        multiDraft.fields["multi"]?.selectedMultiIndices = [2, 0]
        #expect(
            UserInputFormValidator.validate(request: multiReq, draft: multiDraft)
                == .valid(answers: [.init(fieldId: "multi", values: ["a", "c"], boolValue: nil)])
        )

        let zeroMinReq = UserInputRequestInfo(
            id: 4,
            turnId: 1,
            itemId: nil,
            title: nil,
            fields: [makeField(id: "z", kind: .multiSelect, required: true, options: [.init(value: "a", label: "A", description: nil)], minItems: 0)]
        )
        #expect(
            UserInputFormValidator.validate(request: zeroMinReq, draft: UserInputFormDraft(request: zeroMinReq))
                == .valid(answers: [.init(fieldId: "z", values: [], boolValue: nil)])
        )

        let dupValueMultiReq = UserInputRequestInfo(
            id: 5,
            turnId: 1,
            itemId: nil,
            title: nil,
            fields: [makeField(id: "dm", kind: .multiSelect, options: [
                .init(value: "same", label: "One", description: nil),
                .init(value: "same", label: "Two", description: nil),
            ])]
        )
        let dupValueDraft = UserInputFormDraft(fields: ["dm": .init(selectedMultiIndices: [0, 1])])
        if case let .invalid(fieldErrors, _) = UserInputFormValidator.validate(request: dupValueMultiReq, draft: dupValueDraft) {
            #expect(fieldErrors["dm"] == L10n.string("user_input.error.invalid_selection"))
        } else {
            Issue.record("Expected duplicate option value error")
        }

        // 3. Boolean distinguishes unselected from false.
        let boolReq = UserInputRequestInfo(id: 6, turnId: 1, itemId: nil, title: nil, fields: [makeField(id: "ok", kind: .boolean)])
        if case let .invalid(fieldErrors, _) = UserInputFormValidator.validate(request: boolReq, draft: .init(request: boolReq)) {
            #expect(fieldErrors["ok"] == L10n.string("user_input.error.required"))
        } else {
            Issue.record("Expected required boolean error")
        }
        #expect(
            UserInputFormValidator.validate(request: boolReq, draft: .init(fields: ["ok": .init(boolValue: false)]))
                == .valid(answers: [.init(fieldId: "ok", values: [], boolValue: false)])
        )

        // 4. Text 4096 UTF-8 byte boundary (multi-byte CJK included).
        let textReq = UserInputRequestInfo(id: 7, turnId: 1, itemId: nil, title: nil, fields: [makeField(id: "txt", kind: .text)])
        let exact4096 = String(repeating: "a", count: 4096)
        #expect(
            UserInputFormValidator.validate(request: textReq, draft: .init(fields: ["txt": .init(textValue: exact4096)]))
                == .valid(answers: [.init(fieldId: "txt", values: [exact4096], boolValue: nil)])
        )
        let overUtf8 = String(repeating: "中", count: 1366) // 4098 bytes
        if case let .invalid(fieldErrors, _) = UserInputFormValidator.validate(request: textReq, draft: .init(fields: ["txt": .init(textValue: overUtf8)])) {
            #expect(fieldErrors["txt"] == L10n.string("user_input.error.text_too_long"))
        } else {
            Issue.record("Expected 4 KB UTF-8 limit error")
        }

        // 5. Integer & Number reject malformed inputs.
        let intReq = UserInputRequestInfo(id: 8, turnId: 1, itemId: nil, title: nil, fields: [makeField(id: "n", kind: .integer)])
        for bad in ["1.5", "abc", "1_000", "999999999999999999999"] {
            if case .invalid(let errors, _) = UserInputFormValidator.validate(request: intReq, draft: .init(fields: ["n": .init(textValue: bad)])) {
                #expect(errors["n"] == L10n.string("user_input.error.invalid_integer"))
            } else {
                Issue.record("Expected integer error for \(bad)")
            }
        }
        #expect(
            UserInputFormValidator.validate(request: intReq, draft: .init(fields: ["n": .init(textValue: " -42 ")]))
                == .valid(answers: [.init(fieldId: "n", values: ["-42"], boolValue: nil)])
        )

        let numReq = UserInputRequestInfo(id: 9, turnId: 1, itemId: nil, title: nil, fields: [makeField(id: "x", kind: .number)])
        for bad in ["NaN", "inf", "-Infinity", "0x10", "nope"] {
            if case .invalid(let errors, _) = UserInputFormValidator.validate(request: numReq, draft: .init(fields: ["x": .init(textValue: bad)])) {
                #expect(errors["x"] == L10n.string("user_input.error.invalid_number"))
            } else {
                Issue.record("Expected number error for \(bad)")
            }
        }
        #expect(
            UserInputFormValidator.validate(request: numReq, draft: .init(fields: ["x": .init(textValue: "3.14e2")]))
                == .valid(answers: [.init(fieldId: "x", values: ["3.14e2"], boolValue: nil)])
        )
    }

    @Test("Secret fields have zero default prefill, masked summaries, and redacted draft descriptions")
    func secretFieldPrivacyAndMasking() {
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }

        let secretDefault = "hidden-default-991"
        let secretInput = "typed-passphrase-442"
        let req = UserInputRequestInfo(
            id: 21,
            turnId: 1,
            itemId: nil,
            title: "Credentials",
            fields: [
                makeField(id: "env", kind: .singleSelect, options: [.init(value: "prod", label: "Production", description: nil)]),
                makeField(id: "secret", kind: .text, isSecret: true, defaultValues: [secretDefault]),
            ]
        )

        let row = UserInputRowModel(request: req)
        #expect(row.request.fields[1].defaultValues.isEmpty)
        let draft = UserInputFormDraft(request: req)
        #expect(draft.fields["secret"]?.textValue == "")

        var filled = draft
        filled.fields["env"]?.selectedSingleIndex = 0
        filled.fields["secret"]?.textValue = secretInput
        #expect(!String(describing: filled).contains(secretInput))
        #expect(!String(reflecting: filled).contains(secretInput))

        let summary = UserInputFormValidator.redactedSummary(
            for: row.request,
            answers: [
                .init(fieldId: "env", values: ["prod"], boolValue: nil),
                .init(fieldId: "secret", values: [secretInput], boolValue: nil),
            ]
        )
        #expect(summary == "Production · ••••••")
        #expect(!summary.contains(secretInput))
        #expect(!summary.contains(secretDefault))
    }

    @Test("AutoApprove immunity, dual-pending state guard, cold-attach recovery, retry after error, and exit cleanup")
    func sessionStoreStateMachine() async throws {
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }

        let host = UserInputStubHost()
        let session = SessionStore(
            overview: makeSessionOverview(permissionMode: .autoApprove, state: .running),
            host: host
        )
        var activityChanges = 0
        session.onActivityStateChanged = { activityChanges += 1 }

        // 1. AutoApprove must NEVER hide or auto-skip user input.
        let req = UserInputRequestInfo(
            id: 101,
            turnId: 1,
            itemId: nil,
            title: "Need details",
            fields: [makeField(id: "secret", kind: .text, isSecret: true, defaultValues: ["leaked-default"])]
        )
        session.applyEvent(.turnSubmitted(turnId: 1, text: "Run", origin: .user))
        let before = activityChanges
        session.applyEvent(.userInputRequested(request: req))
        #expect(session.sessionState == .awaitingApproval)
        #expect(activityChanges > before)
        #expect(session.userInputDrafts[101]?.fields["secret"]?.textValue == "")

        // Coexisting approval + user input: resolving approval keeps .awaitingApproval.
        session.applyEvent(.approvalRequested(request: ApprovalRequestInfo(
            id: 202,
            turnId: 1,
            itemId: nil,
            title: "Approve command",
            options: [.init(kind: .allowOnce, label: "Allow")]
        )))
        session.applyEvent(.approvalResolved(id: 202, disposition: .allowed))
        #expect(session.sessionState == .awaitingApproval)

        // 2. Invalid submit retains pending card and draft.
        session.submitUserInput(requestId: 101)
        let invalidRow = try #require(findRow(101, in: session))
        #expect(!invalidRow.isResolved)
        #expect(!invalidRow.isSubmitting)
        #expect(invalidRow.fieldErrors["secret"] == L10n.string("user_input.error.required"))

        // 3. FFI failure retains pending card, keeps draft, shows form error, and allows retry.
        let secretValue = "super-secret-token-77"
        session.updateUserInputDraft(requestId: 101, request: req, fieldId: "secret") {
            $0.textValue = secretValue
        }
        host.setNextResponseError(AnulusFfiError.Operation(message: "TransportClosed"))
        session.submitUserInput(requestId: 101)
        try await waitUntil {
            guard let row = findRow(101, in: session) else { return false }
            return !row.isSubmitting && row.formError != nil
        }
        #expect(session.userInputDrafts[101]?.fields["secret"]?.textValue == secretValue)
        #expect(findRow(101, in: session)?.isResolved == false)

        // Retry succeeds and resolution wipes draft and masks transcript/timeline.
        host.setNextResponseError(nil)
        session.submitUserInput(requestId: 101)
        // Double submit while in flight is ignored.
        session.submitUserInput(requestId: 101)
        try await waitUntil { host.respondCalls.count == 2 }
        session.applyEvent(.userInputResolved(id: 101, disposition: .submitted))
        #expect(session.sessionState == .running)
        #expect(session.userInputDrafts[101] == nil)
        let resolvedRow = try #require(findRow(101, in: session))
        #expect(resolvedRow.isResolved)
        #expect(resolvedRow.disposition == .submitted)
        #expect(resolvedRow.resolvedSummary == "••••••")
        #expect(!session.transcriptJSONSnapshot().contains(secretValue))
        #expect(!String(describing: session.timeline).contains(secretValue))
        #expect(!session.transcriptJSONSnapshot().contains("leaked-default"))

        // 4. Cold-attach merges pendingUserInputs idempotently & skips completed/resolved duplicates.
        let coldSession = SessionStore(overview: makeSessionOverview(id: "s-cold"), host: nil)
        let restoredJSON = encodeTranscriptJson(entries: [
            .user(text: "Old question"),
            .assistant(item: .init(text: "Old answer", thoughts: [], tools: [], approvals: [], status: .completed, model: nil, usage: nil)),
        ])
        #expect(coldSession.restoreFromTranscriptJSON(restoredJSON))
        let oldReq = UserInputRequestInfo(id: 1, turnId: 1, itemId: nil, title: "Old", fields: [makeField(id: "a", kind: .text)])
        let resolvedReq = UserInputRequestInfo(id: 2, turnId: 2, itemId: nil, title: "Done", fields: [makeField(id: "b", kind: .text)])
        let pendingReq = UserInputRequestInfo(id: 3, turnId: 2, itemId: nil, title: "Live", fields: [makeField(id: "c", kind: .text)])
        coldSession.applyInitialEvents(
            [
                .turnSubmitted(turnId: 1, text: "Old question", origin: .user),
                .turnFinished(turnId: 1, status: .completed, usage: nil, resolvedModel: nil),
                .userInputRequested(request: oldReq),
                .userInputResolved(id: 1, disposition: .submitted),
                .turnSubmitted(turnId: 2, text: "New question", origin: .user),
                .userInputRequested(request: resolvedReq),
                .userInputResolved(id: 2, disposition: .declined),
                .userInputRequested(request: pendingReq),
            ],
            pendingUserInputs: [resolvedReq, pendingReq]
        )
        #expect(findRow(1, in: coldSession) == nil)
        #expect(findRow(2, in: coldSession)?.disposition == .declined)
        let liveCount = coldSession.timeline.reduce(0) { count, item in
            guard case let .assistant(model) = item else { return count }
            return count + model.userInputs.count { $0.requestId == 3 }
        }
        #expect(liveCount == 1)

        // 5. Exiting cancels pending prompts and wipes drafts.
        coldSession.updateUserInputDraft(requestId: 3, request: pendingReq, fieldId: "c") {
            $0.textValue = "draft-to-wipe"
        }
        coldSession.applyEvent(.exited(code: 0, signal: nil, requested: true, groupReaped: true))
        #expect(coldSession.userInputDrafts.isEmpty)
        #expect(findRow(3, in: coldSession)?.disposition == .cancelled)
    }

    @Test("UserInputCardView mounts pending and resolved cards with masked secret input field")
    func userInputCardViewRenders() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let request = UserInputRequestInfo(
            id: 77,
            turnId: 1,
            itemId: nil,
            title: "Configure build",
            fields: [
                makeField(
                    id: "env",
                    kind: .singleSelect,
                    allowOther: true,
                    options: [
                        .init(value: "a", label: "Alpha", description: "Fast lane"),
                        .init(value: "b", label: "Beta", description: nil),
                    ]
                ),
                makeField(id: "flag", kind: .boolean),
                makeField(id: "key", kind: .text, isSecret: true),
            ]
        )
        let view = VStack(spacing: 12) {
            UserInputCardView(
                item: UserInputRowModel(request: request, disposition: .submitted, resolvedSummary: "Alpha · ••••••"),
                draft: .init(),
                dark: false,
                increasedContrast: false,
                onUpdateDraft: { _, _ in },
                onSubmit: {},
                onSkip: {}
            )
            UserInputCardView(
                item: UserInputRowModel(request: request),
                draft: .init(request: request),
                dark: false,
                increasedContrast: false,
                onUpdateDraft: { _, _ in },
                onSubmit: {},
                onSkip: {}
            )
        }
        .padding()
        let window = mountTestWindow(view, size: NSSize(width: 720, height: 640))
        defer { window.close() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        let secureField = findAppKitView(NSSecureTextField.self, in: window.contentView)
        #expect(secureField != nil)

        let contentView = try #require(window.contentView)
        #expect(contentView.fittingSize.width > 0)
        #expect(contentView.fittingSize.height > 0)
    }

    @Test("Multi-question optional blank confirmation intercepts once, resets on edit, and skips single-field or complete forms")
    func multiQuestionBlankOptionalConfirmation() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let noticeText = L10n.string("user_input.confirm_blank_optional")
        #expect(noticeText == "仍有选填项未作答，再次点击「提交」将留空发送。")

        let multiReq = UserInputRequestInfo(
            id: 301,
            turnId: 1,
            itemId: nil,
            title: "Choose options",
            fields: [
                makeField(
                    id: "mode",
                    kind: .singleSelect,
                    required: true,
                    options: [
                        .init(value: "fast", label: "Fast", description: nil),
                        .init(value: "full", label: "Full", description: nil),
                    ]
                ),
                makeField(id: "note", kind: .text, required: false),
            ]
        )

        #expect(UserInputFormValidator.hasUnansweredOptionalFields(
            request: multiReq,
            answers: [.init(fieldId: "mode", values: ["fast"], boolValue: nil)]
        ))
        #expect(!UserInputFormValidator.hasUnansweredOptionalFields(
            request: multiReq,
            answers: [
                .init(fieldId: "mode", values: ["fast"], boolValue: nil),
                .init(fieldId: "note", values: ["ok"], boolValue: nil),
            ]
        ))

        let host = UserInputStubHost()
        let session = SessionStore(overview: makeSessionOverview(id: "s-opt"), host: host)
        session.applyEvent(.turnSubmitted(turnId: 1, text: "Ask", origin: .user))
        session.applyEvent(.userInputRequested(request: multiReq))

        // 1. Only required field filled: first submit intercepts without FFI call and sets notice.
        session.updateUserInputDraft(requestId: 301, request: multiReq, fieldId: "mode") {
            $0.selectedSingleIndex = 0
        }
        session.submitUserInput(requestId: 301)
        let warnedRow = try #require(findRow(301, in: session))
        #expect(host.respondCalls.isEmpty)
        #expect(!warnedRow.isSubmitting)
        #expect(warnedRow.blankOptionalConfirmed)
        #expect(warnedRow.formError == nil)
        #expect(warnedRow.formNotice == noticeText)
        #expect(warnedRow.fieldErrors.isEmpty)

        // UserInputCardView mounts and exposes the inline notice text and accessibility identifier.
        let noticeWindow = mountTestWindow(
            UserInputCardView(
                item: warnedRow,
                draft: session.userInputDraft(for: multiReq),
                dark: false,
                increasedContrast: false,
                onUpdateDraft: { _, _ in },
                onSubmit: {},
                onSkip: {}
            )
            .padding(),
            size: NSSize(width: 680, height: 420)
        )
        defer { noticeWindow.close() }
        await pumpTestWindow(noticeWindow)
        await pumpTestWindow(noticeWindow)
        let app = NSApplication.shared
        let previousEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface") as? Bool
        if previousEnhanced != true {
            app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        }
        defer {
            if previousEnhanced != true {
                app.setValue(previousEnhanced ?? false, forKey: "accessibilityEnhancedUserInterface")
            }
        }
        let noticeIds = collectAccessibilityIdentifiers(in: noticeWindow.contentView)
        #expect(noticeIds.contains("user-input-form-notice-301"))
        #expect(!noticeIds.contains("user-input-form-error-301"))
        let noticeTexts = collectAccessibilityTextEntries(in: noticeWindow.contentView, window: noticeWindow)
        #expect(noticeTexts.contains { $0.text.contains(noticeText) })

        // 2. Editing any field clears confirmation and notice, so next submit intercepts again.
        session.updateUserInputDraft(requestId: 301, request: multiReq, fieldId: "mode") {
            $0.selectedSingleIndex = 1
        }
        let resetRow = try #require(findRow(301, in: session))
        #expect(!resetRow.blankOptionalConfirmed)
        #expect(resetRow.formNotice == nil)

        session.submitUserInput(requestId: 301)
        let rewarnedRow = try #require(findRow(301, in: session))
        #expect(host.respondCalls.isEmpty)
        #expect(rewarnedRow.blankOptionalConfirmed)
        #expect(rewarnedRow.formNotice == noticeText)

        // 3. Second consecutive submit sends the answered required field and clears notice.
        session.submitUserInput(requestId: 301)
        try await waitUntil { host.respondCalls.count == 1 }
        #expect(host.respondCalls[0].id == 301)
        #expect(host.respondCalls[0].answers == [.init(fieldId: "mode", values: ["full"], boolValue: nil)])
        let submittedRow = try #require(findRow(301, in: session))
        #expect(!submittedRow.blankOptionalConfirmed)
        #expect(submittedRow.formNotice == nil)
        session.applyEvent(.userInputResolved(id: 301, disposition: .submitted))

        // 4a. Answering all fields on a multi-question form submits on first click.
        let fullReq = UserInputRequestInfo(
            id: 302,
            turnId: 1,
            itemId: nil,
            title: "All filled",
            fields: multiReq.fields
        )
        session.applyEvent(.userInputRequested(request: fullReq))
        session.updateUserInputDraft(requestId: 302, request: fullReq, fieldId: "mode") {
            $0.selectedSingleIndex = 0
        }
        session.updateUserInputDraft(requestId: 302, request: fullReq, fieldId: "note") {
            $0.textValue = "details"
        }
        session.submitUserInput(requestId: 302)
        try await waitUntil { host.respondCalls.count == 2 }
        #expect(host.respondCalls[1].id == 302)
        #expect(host.respondCalls[1].answers?.count == 2)
        session.applyEvent(.userInputResolved(id: 302, disposition: .submitted))

        // 4b. Single optional question submits on first click without confirmation.
        let singleReq = UserInputRequestInfo(
            id: 303,
            turnId: 1,
            itemId: nil,
            title: "Single optional",
            fields: [makeField(id: "only", kind: .text, required: false)]
        )
        #expect(!UserInputFormValidator.hasUnansweredOptionalFields(request: singleReq, answers: []))
        session.applyEvent(.userInputRequested(request: singleReq))
        session.submitUserInput(requestId: 303)
        try await waitUntil { host.respondCalls.count == 3 }
        #expect(host.respondCalls[2].id == 303)
        #expect(host.respondCalls[2].answers == [])
    }

    private func findRow(_ id: UInt64, in session: SessionStore) -> UserInputRowModel? {
        for item in session.timeline {
            guard case let .assistant(model) = item,
                  let row = model.userInputs.first(where: { $0.requestId == id }) else {
                continue
            }
            return row
        }
        return nil
    }

    private func waitUntil(
        timeout: Duration = .seconds(3),
        condition: @MainActor () -> Bool
    ) async throws {
        let deadline = ContinuousClock.now + timeout
        while ContinuousClock.now < deadline {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(15))
        }
        Issue.record("Timed out waiting for condition")
        throw CancellationError()
    }
}

private final class UserInputStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var nextError: Error?
    private var calls: [(sessionId: String, id: UInt64, answers: [UserInputAnswerInput]?)] = []

    var respondCalls: [(sessionId: String, id: UInt64, answers: [UserInputAnswerInput]?)] {
        lock.withLock { calls }
    }

    func setNextResponseError(_ error: Error?) {
        lock.withLock { nextError = error }
    }

    override func respondUserInput(
        sessionId: String,
        id: UInt64,
        answers: [UserInputAnswerInput]?
    ) throws {
        let err = lock.withLock { () -> Error? in
            calls.append((sessionId, id, answers))
            return nextError
        }
        if let err { throw err }
    }
}
