import AnulusCore
import SwiftUI

/// Per-field mutable draft kept in `SessionStore` (outside `LazyVStack` view state)
/// so answers survive scrolling while being wiped immediately on resolve or exit.
public struct UserInputFieldDraft: Equatable, Sendable {
    /// Selected index in `0..<field.options.count` for `.singleSelect` (safe against duplicate labels).
    public var selectedSingleIndex: Int?
    /// True when the user selects the synthetic "Other" option (`field.allowOther == true`).
    public var usingOther: Bool
    /// Text entered for the "Other" option.
    public var otherText: String
    /// Selected indices in `0..<field.options.count` for `.multiSelect`.
    public var selectedMultiIndices: Set<Int>
    /// Tri-state selection for `.boolean` (`nil` = unselected, `true` = Yes, `false` = No).
    public var boolValue: Bool?
    /// Text input for `.text`, `.integer`, and `.number`.
    public var textValue: String

    public init(
        selectedSingleIndex: Int? = nil,
        usingOther: Bool = false,
        otherText: String = "",
        selectedMultiIndices: Set<Int> = [],
        boolValue: Bool? = nil,
        textValue: String = ""
    ) {
        self.selectedSingleIndex = selectedSingleIndex
        self.usingOther = usingOther
        self.otherText = otherText
        self.selectedMultiIndices = selectedMultiIndices
        self.boolValue = boolValue
        self.textValue = textValue
    }

    public init(field: UserInputFieldInfo) {
        self.selectedSingleIndex = nil
        self.usingOther = false
        self.otherText = ""
        self.selectedMultiIndices = []
        self.boolValue = nil
        self.textValue = ""

        // Secret fields must never prefill defaults.
        guard !field.isSecret else { return }

        switch field.kind {
        case .singleSelect:
            if let initial = field.defaultValues.first {
                if let match = field.options.firstIndex(where: { $0.value == initial }) {
                    self.selectedSingleIndex = match
                } else if field.allowOther {
                    self.usingOther = true
                    self.otherText = initial
                }
            }
        case .multiSelect:
            var used: Set<Int> = []
            for value in field.defaultValues {
                if let match = field.options.indices.first(where: {
                    !used.contains($0) && field.options[$0].value == value
                }) {
                    used.insert(match)
                }
            }
            self.selectedMultiIndices = used
        case .boolean:
            self.boolValue = field.defaultBool
        case .text, .integer, .number:
            self.textValue = field.defaultValues.first ?? ""
        }
    }
}

/// Complete mutable draft for one pending `UserInputRequestInfo`.
/// Custom descriptions deliberately omit entered values so secrets never leak in logs or snapshots.
public struct UserInputFormDraft: Equatable, Sendable, CustomStringConvertible, CustomDebugStringConvertible {
    public var fields: [String: UserInputFieldDraft]

    public init(fields: [String: UserInputFieldDraft] = [:]) {
        self.fields = fields
    }

    public init(request: UserInputRequestInfo) {
        var map: [String: UserInputFieldDraft] = [:]
        map.reserveCapacity(request.fields.count)
        for field in request.fields {
            map[field.id] = UserInputFieldDraft(field: field)
        }
        self.fields = map
    }

    public var description: String {
        "UserInputFormDraft(fields: \(fields.count))"
    }

    public var debugDescription: String {
        description
    }
}

public enum UserInputValidationResult: Equatable, Sendable {
    case valid(answers: [UserInputAnswerInput])
    case invalid(fieldErrors: [String: String], formError: String?)
}

/// Pure form validator mirroring `anulus-agent`'s `user_input` protocol limits
/// plus client-side blank-"Other" guarding for required fields.
public enum UserInputFormValidator {
    public nonisolated static let maxTextBytes = 4096
    public nonisolated static let maxOptions = 64
    public nonisolated static let maxFormBytes = 128 * 1024

    private nonisolated static let decimalNumberRegex = try! NSRegularExpression(
        pattern: #"^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$"#
    )

    public static func validate(
        request: UserInputRequestInfo,
        draft: UserInputFormDraft
    ) -> UserInputValidationResult {
        var answers: [UserInputAnswerInput] = []
        var fieldErrors: [String: String] = [:]
        var totalBytes = 0

        for field in request.fields {
            let fieldDraft = draft.fields[field.id] ?? UserInputFieldDraft(field: field)
            switch field.kind {
            case .singleSelect:
                if fieldDraft.usingOther && field.allowOther {
                    let raw = fieldDraft.otherText
                    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                    if raw.utf8.count > maxTextBytes {
                        fieldErrors[field.id] = L10n.string("user_input.error.text_too_long")
                    } else if trimmed.isEmpty {
                        if field.required {
                            fieldErrors[field.id] = L10n.string("user_input.error.other_required")
                        }
                    } else {
                        let submitted = field.isSecret ? raw : trimmed
                        totalBytes += submitted.utf8.count
                        answers.append(UserInputAnswerInput(
                            fieldId: field.id,
                            values: [submitted],
                            boolValue: nil
                        ))
                    }
                } else if let idx = fieldDraft.selectedSingleIndex, field.options.indices.contains(idx) {
                    let value = field.options[idx].value
                    if value.utf8.count > maxTextBytes {
                        fieldErrors[field.id] = L10n.string("user_input.error.text_too_long")
                    } else {
                        totalBytes += value.utf8.count
                        answers.append(UserInputAnswerInput(
                            fieldId: field.id,
                            values: [value],
                            boolValue: nil
                        ))
                    }
                } else if field.required {
                    fieldErrors[field.id] = L10n.string("user_input.error.required")
                }

            case .multiSelect:
                let sortedIndices = fieldDraft.selectedMultiIndices
                    .filter { field.options.indices.contains($0) }
                    .sorted()
                let values = sortedIndices.map { field.options[$0].value }
                let minAllowed = Int(min(field.minItems ?? 0, UInt64(Int.max)))
                let maxAllowed = Int(min(field.maxItems ?? UInt64(maxOptions), UInt64(maxOptions)))

                if values.isEmpty {
                    if field.required {
                        if field.minItems == 0 {
                            answers.append(UserInputAnswerInput(
                                fieldId: field.id,
                                values: [],
                                boolValue: nil
                            ))
                        } else if let minItems = field.minItems, minItems > 0 {
                            fieldErrors[field.id] = L10n.format(
                                "user_input.error.min_items",
                                Int64(clamping: minItems)
                            )
                        } else {
                            fieldErrors[field.id] = L10n.string("user_input.error.required")
                        }
                    }
                } else if Set(values).count != values.count {
                    fieldErrors[field.id] = L10n.string("user_input.error.invalid_selection")
                } else if values.count < minAllowed {
                    fieldErrors[field.id] = L10n.format(
                        "user_input.error.min_items",
                        Int64(clamping: minAllowed)
                    )
                } else if values.count > maxAllowed {
                    fieldErrors[field.id] = L10n.format(
                        "user_input.error.max_items",
                        Int64(clamping: maxAllowed)
                    )
                } else if values.contains(where: { $0.utf8.count > maxTextBytes }) {
                    fieldErrors[field.id] = L10n.string("user_input.error.text_too_long")
                } else {
                    totalBytes += values.reduce(0) { $0 + $1.utf8.count }
                    answers.append(UserInputAnswerInput(
                        fieldId: field.id,
                        values: values,
                        boolValue: nil
                    ))
                }

            case .boolean:
                if let boolValue = fieldDraft.boolValue {
                    answers.append(UserInputAnswerInput(
                        fieldId: field.id,
                        values: [],
                        boolValue: boolValue
                    ))
                } else if field.required {
                    fieldErrors[field.id] = L10n.string("user_input.error.required")
                }

            case .text:
                let raw = fieldDraft.textValue
                if raw.utf8.count > maxTextBytes {
                    fieldErrors[field.id] = L10n.string("user_input.error.text_too_long")
                } else if raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    if field.required {
                        fieldErrors[field.id] = L10n.string("user_input.error.required")
                    }
                } else {
                    totalBytes += raw.utf8.count
                    answers.append(UserInputAnswerInput(
                        fieldId: field.id,
                        values: [raw],
                        boolValue: nil
                    ))
                }

            case .integer:
                let trimmed = fieldDraft.textValue.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.isEmpty {
                    if field.required {
                        fieldErrors[field.id] = L10n.string("user_input.error.required")
                    }
                } else if trimmed.utf8.count > maxTextBytes {
                    fieldErrors[field.id] = L10n.string("user_input.error.text_too_long")
                } else if Int64(trimmed) == nil {
                    fieldErrors[field.id] = L10n.string("user_input.error.invalid_integer")
                } else {
                    totalBytes += trimmed.utf8.count
                    answers.append(UserInputAnswerInput(
                        fieldId: field.id,
                        values: [trimmed],
                        boolValue: nil
                    ))
                }

            case .number:
                let trimmed = fieldDraft.textValue.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.isEmpty {
                    if field.required {
                        fieldErrors[field.id] = L10n.string("user_input.error.required")
                    }
                } else if trimmed.utf8.count > maxTextBytes {
                    fieldErrors[field.id] = L10n.string("user_input.error.text_too_long")
                } else if !isValidDecimalNumber(trimmed) {
                    fieldErrors[field.id] = L10n.string("user_input.error.invalid_number")
                } else {
                    totalBytes += trimmed.utf8.count
                    answers.append(UserInputAnswerInput(
                        fieldId: field.id,
                        values: [trimmed],
                        boolValue: nil
                    ))
                }
            }
        }

        if !fieldErrors.isEmpty {
            return .invalid(fieldErrors: fieldErrors, formError: nil)
        }
        if totalBytes > maxFormBytes {
            return .invalid(
                fieldErrors: [:],
                formError: L10n.string("user_input.error.form_too_large")
            )
        }
        return .valid(answers: answers)
    }

    public static func hasUnansweredOptionalFields(
        request: UserInputRequestInfo,
        answers: [UserInputAnswerInput]
    ) -> Bool {
        guard request.fields.count > 1 else { return false }
        let answeredIds = Set(answers.map(\.fieldId))
        return request.fields.contains { !$0.required && !answeredIds.contains($0.id) }
    }

    public static func redactedSummary(
        for request: UserInputRequestInfo,
        answers: [UserInputAnswerInput]
    ) -> String {
        let answersByField = Dictionary(uniqueKeysWithValues: answers.map { ($0.fieldId, $0) })
        var parts: [String] = []
        for field in request.fields {
            guard let answer = answersByField[field.id] else { continue }
            if field.isSecret {
                parts.append(L10n.string("user_input.secret_masked"))
                continue
            }
            switch field.kind {
            case .boolean:
                if let boolValue = answer.boolValue {
                    parts.append(L10n.string(boolValue ? "user_input.boolean.yes" : "user_input.boolean.no"))
                }
            case .singleSelect:
                if let value = answer.values.first {
                    let label = field.options.first { $0.value == value }?.label ?? value
                    parts.append(truncate(label))
                }
            case .multiSelect:
                let labels = answer.values.map { value in
                    field.options.first { $0.value == value }?.label ?? value
                }
                if !labels.isEmpty {
                    parts.append(truncate(labels.joined(separator: ", ")))
                }
            case .text, .integer, .number:
                if let value = answer.values.first, !value.isEmpty {
                    parts.append(truncate(value))
                }
            }
        }
        return parts.joined(separator: " · ")
    }

    private static func isValidDecimalNumber(_ text: String) -> Bool {
        let range = NSRange(text.startIndex..<text.endIndex, in: text)
        guard decimalNumberRegex.firstMatch(in: text, range: range) != nil,
              let parsed = Double(text) else {
            return false
        }
        return parsed.isFinite
    }

    private static func truncate(_ value: String, limit: Int = 48) -> String {
        let singleLine = value
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        guard singleLine.count > limit else { return singleLine }
        return String(singleLine.prefix(limit - 1)) + "…"
    }

    /// Defensively strips `defaultValues` from any secret field so hidden defaults
    /// cannot remain attached to the timeline row model.
    public static func sanitizedRequest(_ request: UserInputRequestInfo) -> UserInputRequestInfo {
        let sanitizedFields = request.fields.map { field in
            guard field.isSecret, !field.defaultValues.isEmpty || field.defaultBool != nil else {
                return field
            }
            return UserInputFieldInfo(
                id: field.id,
                header: field.header,
                label: field.label,
                description: field.description,
                kind: field.kind,
                required: field.required,
                allowOther: field.allowOther,
                isSecret: field.isSecret,
                options: field.options,
                defaultValues: [],
                defaultBool: nil,
                minItems: field.minItems,
                maxItems: field.maxItems
            )
        }
        return UserInputRequestInfo(
            id: request.id,
            turnId: request.turnId,
            itemId: request.itemId,
            title: request.title,
            fields: sanitizedFields
        )
    }
}

public struct UserInputRowModel: Identifiable, Equatable, Sendable {
    public var id: UInt64 { requestId }
    public let requestId: UInt64
    public let request: UserInputRequestInfo
    public var isSubmitting: Bool
    public var disposition: UserInputDispositionInfo?
    public var fieldErrors: [String: String]
    public var formError: String?
    public var blankOptionalConfirmed: Bool
    public var formNotice: String?
    public var pendingSubmittedSummary: String?
    public var resolvedSummary: String?

    public init(
        request: UserInputRequestInfo,
        isSubmitting: Bool = false,
        disposition: UserInputDispositionInfo? = nil,
        fieldErrors: [String: String] = [:],
        formError: String? = nil,
        blankOptionalConfirmed: Bool = false,
        formNotice: String? = nil,
        pendingSubmittedSummary: String? = nil,
        resolvedSummary: String? = nil
    ) {
        let sanitized = UserInputFormValidator.sanitizedRequest(request)
        self.requestId = sanitized.id
        self.request = sanitized
        self.isSubmitting = isSubmitting
        self.disposition = disposition
        self.fieldErrors = fieldErrors
        self.formError = formError
        self.blankOptionalConfirmed = blankOptionalConfirmed
        self.formNotice = formNotice
        self.pendingSubmittedSummary = pendingSubmittedSummary
        self.resolvedSummary = resolvedSummary
    }

    public var isResolved: Bool {
        disposition != nil
    }

    public var displayTitle: String {
        if let raw = request.title?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty {
            return raw
        }
        return L10n.string("user_input.default_title")
    }

    public var resolvedStatusText: String? {
        guard let disposition else { return nil }
        switch disposition {
        case .submitted:
            return L10n.string("user_input.submitted")
        case .declined:
            return L10n.string("user_input.declined")
        case .cancelled:
            return L10n.string("user_input.cancelled")
        }
    }
}

/// Native macOS 27 restrained hairline inline user-input card.
/// Collapses to a single calm summary line once submitted, skipped, or cancelled.
public struct UserInputCardView: View {
    let item: UserInputRowModel
    let draft: UserInputFormDraft
    let dark: Bool
    let increasedContrast: Bool
    let onUpdateDraft: (_ fieldId: String, _ mutate: (inout UserInputFieldDraft) -> Void) -> Void
    let onSubmit: () -> Void
    let onSkip: () -> Void

    public init(
        item: UserInputRowModel,
        draft: UserInputFormDraft,
        dark: Bool,
        increasedContrast: Bool,
        onUpdateDraft: @escaping (_ fieldId: String, _ mutate: (inout UserInputFieldDraft) -> Void) -> Void,
        onSubmit: @escaping () -> Void,
        onSkip: @escaping () -> Void
    ) {
        self.item = item
        self.draft = draft
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.onUpdateDraft = onUpdateDraft
        self.onSubmit = onSubmit
        self.onSkip = onSkip
    }

    public var body: some View {
        if item.isResolved {
            resolvedRow
        } else {
            pendingCard
        }
    }

    private var resolvedRow: some View {
        HStack(spacing: 8) {
            Text(item.displayTitle)
                .font(.system(size: 11.5))
                .foregroundStyle(.tertiary)
                .lineLimit(1)
                .truncationMode(.tail)
            if let summary = item.resolvedSummary, !summary.isEmpty {
                Text("·")
                    .font(.system(size: 11))
                    .foregroundStyle(.quaternary)
                Text(summary)
                    .font(.system(size: 11))
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 8)
            if let statusText = item.resolvedStatusText {
                Text(statusText)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .fixedSize()
            }
        }
        .padding(.leading, 4)
        .padding(.vertical, 1)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("user-input-resolved-\(item.requestId)")
    }

    private var pendingCard: some View {
        let borderWidth = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        let borderColor = ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast)
        let dividerColor = ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast)

        return VStack(alignment: .leading, spacing: 9) {
            HStack(alignment: .center, spacing: 7) {
                Image(systemName: "questionmark.circle")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
                Text(item.displayTitle)
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            Rectangle()
                .fill(dividerColor)
                .frame(height: borderWidth)

            VStack(alignment: .leading, spacing: 10) {
                ForEach(Array(item.request.fields.enumerated()), id: \.offset) { index, field in
                    if index > 0 {
                        Rectangle()
                            .fill(dividerColor)
                            .frame(height: borderWidth)
                    }
                    UserInputFieldSectionView(
                        field: field,
                        draft: draft.fields[field.id] ?? UserInputFieldDraft(field: field),
                        errorText: item.fieldErrors[field.id],
                        disabled: item.isSubmitting,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onUpdate: { mutate in onUpdateDraft(field.id, mutate) }
                    )
                }
            }

            if let formError = item.formError, !formError.isEmpty {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: "exclamationmark.triangle")
                        .font(.system(size: 11, weight: .medium))
                    Text(formError)
                        .font(.system(size: 11.5))
                        .fixedSize(horizontal: false, vertical: true)
                }
                .foregroundStyle(ChromePalette.danger(dark: dark))
                .accessibilityIdentifier("user-input-form-error-\(item.requestId)")
            } else if item.formError == nil, let formNotice = item.formNotice, !formNotice.isEmpty {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: "exclamationmark.circle")
                        .font(.system(size: 11, weight: .medium))
                    Text(formNotice)
                        .font(.system(size: 11.5))
                        .fixedSize(horizontal: false, vertical: true)
                }
                .foregroundStyle(ChromePalette.amber(dark: dark))
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("user-input-form-notice-\(item.requestId)")
            }

            Rectangle()
                .fill(dividerColor)
                .frame(height: borderWidth)

            HStack(spacing: 10) {
                Button(L10n.string("user_input.skip")) {
                    onSkip()
                }
                .buttonStyle(CompactActionButtonStyle(
                    prominent: false,
                    disabled: item.isSubmitting,
                    horizontalPadding: 11,
                    height: 24,
                    dark: dark,
                    increasedContrast: increasedContrast
                ))
                .disabled(item.isSubmitting)
                .accessibilityIdentifier("user-input-skip-\(item.requestId)")

                Spacer(minLength: 8)

                Button {
                    onSubmit()
                } label: {
                    HStack(spacing: 6) {
                        if item.isSubmitting {
                            ProgressView()
                                .controlSize(.small)
                                .scaleEffect(0.7)
                            Text(L10n.string("user_input.submitting"))
                        } else {
                            Text(L10n.string("user_input.submit"))
                        }
                    }
                }
                .buttonStyle(CompactActionButtonStyle(
                    prominent: true,
                    disabled: item.isSubmitting,
                    horizontalPadding: 11,
                    height: 24,
                    dark: dark,
                    increasedContrast: increasedContrast
                ))
                .disabled(item.isSubmitting)
                .accessibilityIdentifier("user-input-submit-\(item.requestId)")
            }
        }
        .padding(.horizontal, 13)
        .padding(.vertical, 10)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .fill(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .strokeBorder(borderColor, lineWidth: borderWidth)
        )
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("user-input-card-\(item.requestId)")
    }
}

private struct UserInputFieldSectionView: View {
    let field: UserInputFieldInfo
    let draft: UserInputFieldDraft
    let errorText: String?
    let disabled: Bool
    let dark: Bool
    let increasedContrast: Bool
    let onUpdate: ((inout UserInputFieldDraft) -> Void) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    if let header = nonblank(field.header) {
                        Text(header)
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(
                                Capsule()
                                    .fill(ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast))
                            )
                    }
                    if field.required {
                        Text(L10n.string("user_input.required"))
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(ChromePalette.amber(dark: dark))
                    }
                    if let constraint = multiSelectConstraintText {
                        Text(constraint)
                            .font(.system(size: 10.5))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 0)
                }

                Text(field.label)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)

                if let description = nonblank(field.description) {
                    Text(description)
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            fieldControl

            if let errorText, !errorText.isEmpty {
                HStack(alignment: .firstTextBaseline, spacing: 5) {
                    Image(systemName: "exclamationmark.circle")
                        .font(.system(size: 10.5, weight: .medium))
                    Text(errorText)
                        .font(.system(size: 11))
                        .fixedSize(horizontal: false, vertical: true)
                }
                .foregroundStyle(ChromePalette.danger(dark: dark))
                .accessibilityIdentifier("user-input-error-\(field.id)")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("user-input-field-\(field.id)")
    }

    @ViewBuilder
    private var fieldControl: some View {
        switch field.kind {
        case .singleSelect:
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(field.options.enumerated()), id: \.offset) { index, option in
                    let selected = !draft.usingOther && draft.selectedSingleIndex == index
                    UserInputOptionRowView(
                        title: option.label,
                        description: nonblank(option.description),
                        selected: selected,
                        multi: false,
                        disabled: disabled,
                        dark: dark,
                        increasedContrast: increasedContrast
                    ) {
                        onUpdate { state in
                            state.usingOther = false
                            state.selectedSingleIndex = index
                        }
                    }
                    .accessibilityIdentifier("user-input-option-\(field.id)-\(index)")
                }
                if field.allowOther {
                    UserInputOptionRowView(
                        title: L10n.string("user_input.other"),
                        description: nil,
                        selected: draft.usingOther,
                        multi: false,
                        disabled: disabled,
                        dark: dark,
                        increasedContrast: increasedContrast
                    ) {
                        onUpdate { state in
                            state.usingOther = true
                            state.selectedSingleIndex = nil
                        }
                    }
                    .accessibilityIdentifier("user-input-other-\(field.id)")

                    if draft.usingOther {
                        inputBox(
                            placeholder: L10n.string("user_input.other_placeholder"),
                            isSecret: field.isSecret,
                            text: Binding(
                                get: { draft.otherText },
                                set: { next in onUpdate { $0.otherText = next } }
                            ),
                            identifier: "user-input-other-input-\(field.id)"
                        )
                        .padding(.leading, 22)
                    }
                }
            }

        case .multiSelect:
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(field.options.enumerated()), id: \.offset) { index, option in
                    let selected = draft.selectedMultiIndices.contains(index)
                    UserInputOptionRowView(
                        title: option.label,
                        description: nonblank(option.description),
                        selected: selected,
                        multi: true,
                        disabled: disabled,
                        dark: dark,
                        increasedContrast: increasedContrast
                    ) {
                        onUpdate { state in
                            if state.selectedMultiIndices.contains(index) {
                                state.selectedMultiIndices.remove(index)
                            } else {
                                state.selectedMultiIndices.insert(index)
                            }
                        }
                    }
                    .accessibilityIdentifier("user-input-option-\(field.id)-\(index)")
                }
            }

        case .boolean:
            HStack(spacing: 8) {
                booleanButton(
                    title: L10n.string("user_input.boolean.yes"),
                    selected: draft.boolValue == true,
                    identifier: "user-input-bool-yes-\(field.id)"
                ) {
                    onUpdate { state in
                        state.boolValue = (state.boolValue == true && !field.required) ? nil : true
                    }
                }
                booleanButton(
                    title: L10n.string("user_input.boolean.no"),
                    selected: draft.boolValue == false,
                    identifier: "user-input-bool-no-\(field.id)"
                ) {
                    onUpdate { state in
                        state.boolValue = (state.boolValue == false && !field.required) ? nil : false
                    }
                }
                Spacer(minLength: 0)
            }

        case .text:
            inputBox(
                placeholder: field.isSecret
                    ? L10n.string("user_input.secret_placeholder")
                    : L10n.string("user_input.text_placeholder"),
                isSecret: field.isSecret,
                text: Binding(
                    get: { draft.textValue },
                    set: { next in onUpdate { $0.textValue = next } }
                ),
                identifier: "user-input-text-\(field.id)"
            )

        case .integer:
            inputBox(
                placeholder: L10n.string("user_input.integer_placeholder"),
                isSecret: field.isSecret,
                text: Binding(
                    get: { draft.textValue },
                    set: { next in onUpdate { $0.textValue = next } }
                ),
                identifier: "user-input-text-\(field.id)"
            )

        case .number:
            inputBox(
                placeholder: L10n.string("user_input.number_placeholder"),
                isSecret: field.isSecret,
                text: Binding(
                    get: { draft.textValue },
                    set: { next in onUpdate { $0.textValue = next } }
                ),
                identifier: "user-input-text-\(field.id)"
            )
        }
    }

    private func booleanButton(
        title: String,
        selected: Bool,
        identifier: String,
        action: @escaping () -> Void
    ) -> some View {
        let borderWidth = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        return Button(action: action) {
            HStack(spacing: 5) {
                if selected {
                    Image(systemName: "checkmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(Color.accentColor)
                }
                Text(title)
                    .font(.system(size: 12, weight: selected ? .medium : .regular))
                    .foregroundStyle(.primary)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 5)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                    .fill(selected
                          ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast)
                          : ChromePalette.inputSlot(dark: dark, increasedContrast: increasedContrast))
            )
            .overlay(
                RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                    .strokeBorder(
                        selected
                            ? Color.accentColor.opacity(0.65)
                            : ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast),
                        lineWidth: borderWidth
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(identifier)
    }

    @ViewBuilder
    private func inputBox(
        placeholder: String,
        isSecret: Bool,
        text: Binding<String>,
        identifier: String
    ) -> some View {
        let borderWidth = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        let fieldView: AnyView = isSecret
            ? AnyView(SecureField(placeholder, text: text))
            : AnyView(TextField(placeholder, text: text))
        fieldView
            .textFieldStyle(.plain)
            .font(.system(size: 12))
            .disabled(disabled)
            .padding(.horizontal, 9)
            .padding(.vertical, 6)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                    .fill(ChromePalette.inputSlot(dark: dark, increasedContrast: increasedContrast))
            )
            .overlay(
                RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                    .strokeBorder(
                        ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast),
                        lineWidth: borderWidth
                    )
            )
            .accessibilityIdentifier(identifier)
    }

    private var multiSelectConstraintText: String? {
        guard field.kind == .multiSelect else { return nil }
        switch (field.minItems, field.maxItems) {
        case let (minVal?, maxVal?):
            return L10n.format("user_input.hint.range", Int64(clamping: minVal), Int64(clamping: maxVal))
        case let (minVal?, nil) where minVal > 0:
            return L10n.format("user_input.hint.min", Int64(clamping: minVal))
        case let (nil, maxVal?):
            return L10n.format("user_input.hint.max", Int64(clamping: maxVal))
        default:
            return nil
        }
    }

    private func nonblank(_ value: String?) -> String? {
        guard let trimmed = value?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else {
            return nil
        }
        return trimmed
    }
}

private struct UserInputOptionRowView: View {
    let title: String
    let description: String?
    let selected: Bool
    let multi: Bool
    let disabled: Bool
    let dark: Bool
    let increasedContrast: Bool
    let action: () -> Void

    @State private var hovered = false

    var body: some View {
        let borderWidth = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        let iconName: String = {
            if multi {
                return selected ? "checkmark.square.fill" : "square"
            }
            return selected ? "largecircle.fill.circle" : "circle"
        }()

        Button(action: action) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Image(systemName: iconName)
                    .font(.system(size: 13))
                    .foregroundStyle(selected ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.tertiary))
                    .frame(width: 14)

                VStack(alignment: .leading, spacing: 1.5) {
                    Text(title)
                        .font(.system(size: 12, weight: selected ? .medium : .regular))
                        .foregroundStyle(.primary)
                        .fixedSize(horizontal: false, vertical: true)
                    if let description {
                        Text(description)
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                    .fill(backgroundColor)
            )
            .overlay(
                RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                    .strokeBorder(
                        selected
                            ? Color.accentColor.opacity(increasedContrast ? 0.85 : 0.45)
                            : .clear,
                        lineWidth: borderWidth
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hovered = $0 }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var backgroundColor: Color {
        if selected {
            return ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast)
        }
        if hovered && !disabled {
            return ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast)
        }
        return .clear
    }
}
