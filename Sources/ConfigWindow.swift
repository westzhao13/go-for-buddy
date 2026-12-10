import AppKit
import Foundation

final class KeyFieldView: NSView {
    private let secureField = NSSecureTextField()
    private let plainField = NSTextField()
    private let toggleButton = NSButton(title: "显示", target: nil, action: nil)

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)

        secureField.placeholderString = "API Key"
        plainField.placeholderString = "API Key"
        plainField.isHidden = true
        toggleButton.bezelStyle = .inline
        toggleButton.target = self
        toggleButton.action = #selector(toggleVisibility)

        let stack = NSStackView(views: [secureField, plainField, toggleButton])
        stack.orientation = .horizontal
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            secureField.widthAnchor.constraint(greaterThanOrEqualToConstant: 240),
            plainField.widthAnchor.constraint(greaterThanOrEqualToConstant: 240),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    var value: String {
        get { plainField.isHidden ? secureField.stringValue : plainField.stringValue }
        set {
            secureField.stringValue = newValue
            plainField.stringValue = newValue
        }
    }

    func clear() {
        value = ""
    }

    @objc private func toggleVisibility() {
        if plainField.isHidden {
            plainField.stringValue = secureField.stringValue
            secureField.isHidden = true
            plainField.isHidden = false
            toggleButton.title = "隐藏"
            window?.makeFirstResponder(plainField)
        } else {
            secureField.stringValue = plainField.stringValue
            plainField.isHidden = true
            secureField.isHidden = false
            toggleButton.title = "显示"
            window?.makeFirstResponder(secureField)
        }
    }
}

final class ConfigWindowController: NSWindowController, NSWindowDelegate {
    typealias ApplyResult = (ok: Bool, message: String)

    var onApply: ((ProviderProfile) -> ApplyResult)?

    private let segmented = NSSegmentedControl(
        labels: ["OpenCode Go 套餐", "自定义 API"],
        trackingMode: .selectOne,
        target: nil,
        action: nil
    )
    private let presetPanel = NSStackView()
    private let customPanel = NSStackView()
    private lazy var providerTypeLabel = fieldLabel("供应商类型")
    private let presetKey = KeyFieldView()
    private let customKey = KeyFieldView()
    private let nameField = NSTextField()
    private let baseURLField = NSTextField()
    private let modelsField = NSTextField()
    private let userAgentField = NSTextField()
    private let statusLabel = NSTextField(wrappingLabelWithString: "")
    private let testButton = NSButton(title: "测试连接", target: nil, action: nil)
    private let saveButton = NSButton(title: "保存并重启代理", target: nil, action: nil)

    private var loadedProviders: [ProviderProfile] = []
    private var activeProfile: ProviderProfile?

    init() {
        let window = NSWindow(
            contentRect: NSRect(
                x: 0,
                y: 0,
                width: 520,
                height: AppFeatures.customProvidersEnabled ? 440 : 260
            ),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.title = AppFeatures.customProvidersEnabled ? "配置 API" : "配置 OpenCode Go"
        window.isReleasedWhenClosed = false
        window.center()
        super.init(window: window)
        window.delegate = self
        buildUI()
        loadState()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func showWindow() {
        loadState()
        NSApp.activate(ignoringOtherApps: true)
        window?.center()
        window?.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) {
        presetKey.clear()
        customKey.clear()
    }

    private func buildUI() {
        guard let content = window?.contentView else { return }

        segmented.selectedSegment = 0
        segmented.target = self
        segmented.action = #selector(segmentChanged)

        presetPanel.orientation = .vertical
        presetPanel.alignment = .leading
        presetPanel.spacing = 12
        let presetHint = NSTextField(
            wrappingLabelWithString: "只需填写 OpenCode Go API Key。代理会自动使用固定上游、User-Agent 和会话头。"
        )
        presetHint.textColor = .secondaryLabelColor
        presetPanel.addArrangedSubview(row(label: "API Key", control: presetKey))
        presetPanel.addArrangedSubview(presetHint)
        presetPanel.addArrangedSubview(fieldLabel("客户端地址：http://127.0.0.1:\(Const.port)/v1"))

        customPanel.orientation = .vertical
        customPanel.alignment = .leading
        customPanel.spacing = 10
        nameField.placeholderString = "我的供应商"
        baseURLField.placeholderString = "https://api.example.com/v1"
        modelsField.placeholderString = "留空则自动发现；也可填 model-a, model-b"
        userAgentField.stringValue = "GoForBuddy/\(Const.version)"
        customPanel.addArrangedSubview(row(label: "名称", control: nameField))
        customPanel.addArrangedSubview(row(label: "Base URL", control: baseURLField))
        customPanel.addArrangedSubview(row(label: "API Key", control: customKey))
        customPanel.addArrangedSubview(row(label: "模型 ID", control: modelsField))
        customPanel.addArrangedSubview(row(label: "User-Agent", control: userAgentField))

        statusLabel.textColor = .secondaryLabelColor
        statusLabel.maximumNumberOfLines = 2

        testButton.target = self
        testButton.action = #selector(testConnection)
        saveButton.target = self
        saveButton.action = #selector(saveAndApply)
        saveButton.keyEquivalent = "\r"
        saveButton.bezelStyle = .rounded
        let cancelButton = NSButton(title: "取消", target: self, action: #selector(cancel))
        cancelButton.bezelStyle = .rounded
        let buttons = NSStackView(views: [testButton, NSView(), cancelButton, saveButton])
        buttons.orientation = .horizontal
        buttons.spacing = 8

        let stack = NSStackView(views: [
            providerTypeLabel,
            segmented,
            presetPanel,
            customPanel,
            statusLabel,
            buttons,
        ])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 14
        stack.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(stack)

        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 24),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -24),
            stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 22),
            stack.bottomAnchor.constraint(lessThanOrEqualTo: content.bottomAnchor, constant: -20),
            segmented.widthAnchor.constraint(equalTo: stack.widthAnchor),
            presetPanel.widthAnchor.constraint(equalTo: stack.widthAnchor),
            customPanel.widthAnchor.constraint(equalTo: stack.widthAnchor),
            statusLabel.widthAnchor.constraint(equalTo: stack.widthAnchor),
            buttons.widthAnchor.constraint(equalTo: stack.widthAnchor),
            nameField.widthAnchor.constraint(greaterThanOrEqualToConstant: 320),
            baseURLField.widthAnchor.constraint(greaterThanOrEqualToConstant: 320),
            modelsField.widthAnchor.constraint(greaterThanOrEqualToConstant: 320),
            userAgentField.widthAnchor.constraint(greaterThanOrEqualToConstant: 320),
        ])
        if !AppFeatures.customProvidersEnabled {
            providerTypeLabel.isHidden = true
            segmented.isHidden = true
            customPanel.isHidden = true
        }
    }

    private func row(label: String, control: NSView) -> NSView {
        let labelView = fieldLabel(label)
        labelView.alignment = .right
        labelView.widthAnchor.constraint(equalToConstant: 88).isActive = true
        let stack = NSStackView(views: [labelView, control])
        stack.orientation = .horizontal
        stack.spacing = 10
        stack.alignment = .centerY
        return stack
    }

    private func fieldLabel(_ text: String) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.textColor = .secondaryLabelColor
        return label
    }

    private func loadState() {
        var loadError: ConfigError?
        switch ConfigStore.load() {
        case .success(let providers):
            loadedProviders = providers
        case .failure(let error):
            loadedProviders = ConfigStore.lastGood
            loadError = error
        }
        switch ConfigStore.active() {
        case .success(let profile):
            activeProfile = profile
        case .failure(let error):
            activeProfile = loadedProviders.first
            if loadError == nil { loadError = error }
        }
        if let loadError = loadError {
            setStatus("配置读取失败：\(loadError)", ok: false)
        }

        let isPreset = !AppFeatures.customProvidersEnabled || activeProfile?.kind == .preset
        segmented.selectedSegment = isPreset ? 0 : 1
        if isPreset {
            presetKey.value = activeProfile.flatMap { CredentialStore.key(for: $0.id) } ?? ""
        }
        if AppFeatures.customProvidersEnabled {
            let custom = activeProfile?.kind == .custom
                ? activeProfile
                : loadedProviders.first { $0.kind == .custom }
            nameField.stringValue = custom?.name ?? ""
            baseURLField.stringValue = custom?.upstreamBaseURL ?? ""
            customKey.value = custom.flatMap { CredentialStore.key(for: $0.id) } ?? ""
            modelsField.stringValue = custom?.customModels?.map(\.id).joined(separator: ", ") ?? ""
            userAgentField.stringValue = custom?.userAgent ?? "GoForBuddy/\(Const.version)"
        } else {
            customKey.clear()
            nameField.stringValue = ""
            baseURLField.stringValue = ""
            modelsField.stringValue = ""
        }
        updatePanelVisibility()
    }

    @objc private func segmentChanged() {
        updatePanelVisibility()
        setStatus("", ok: true)
    }

    private func updatePanelVisibility() {
        let preset = !AppFeatures.customProvidersEnabled || segmented.selectedSegment == 0
        presetPanel.isHidden = !preset
        customPanel.isHidden = preset || !AppFeatures.customProvidersEnabled
    }

    @objc private func saveAndApply() {
        guard let profile = persist() else { return }
        if let result = onApply?(profile) {
            setStatus(result.message, ok: result.ok)
        } else {
            setStatus("已保存", ok: true)
        }
    }

    @objc private func testConnection() {
        guard let profile = persist() else { return }
        if let result = onApply?(profile), !result.ok {
            setStatus(result.message, ok: false)
            return
        }
        testButton.isEnabled = false
        setStatus("正在通过本地代理测试连接…", ok: true)
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let result: Result<Int, Error>
            do {
                let models = try Catalog(profile: profile).fetchModels(useExplicitModels: false)
                result = .success(models.count)
            } catch {
                result = .failure(error)
            }
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.testButton.isEnabled = true
                switch result {
                case .success(let count):
                    self.setStatus("✓ 连接成功：\(count) 个模型", ok: true)
                case .failure(let error):
                    self.setStatus("✕ 连接失败：\(error)", ok: false)
                }
            }
        }
    }

    private func persist() -> ProviderProfile? {
        var profiles: [ProviderProfile]
        switch ConfigStore.load() {
        case .success(let list): profiles = list
        case .failure(let error):
            setStatus("配置读取失败：\(error)", ok: false)
            return nil
        }

        let profile: ProviderProfile
        let key: String
        if !AppFeatures.customProvidersEnabled || segmented.selectedSegment == 0 {
            profile = .opencodeGo
            key = presetKey.value
            profiles.removeAll { $0.id == profile.id }
            profiles.insert(profile, at: 0)
        } else {
            let existing = activeProfile?.kind == .custom
                ? activeProfile
                : profiles.first { $0.kind == .custom }
            let id = existing?.id ?? uniqueCustomID(in: profiles)
            let name = nameField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
            let models = parseModelIDs(modelsField.stringValue, existing: existing)
            profile = ProviderProfile(
                id: id,
                kind: .custom,
                name: name.isEmpty ? "自定义 API" : name,
                vendor: name.isEmpty ? "自定义 API" : name,
                upstreamBaseURL: baseURLField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines),
                injectSessionHeader: false,
                userAgent: userAgentField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
                    .isEmpty ? "GoForBuddy/\(Const.version)" : userAgentField.stringValue,
                clientAPIKey: "bridge",
                customModels: models
            )
            key = customKey.value
            profiles.removeAll { $0.id == id }
            profiles.append(profile)
        }

        let errors = ProviderValidation.validate(profiles, port: UInt16(clamping: Const.port))
        guard errors.isEmpty else {
            setStatus("✕ \(errors.joined(separator: "；"))", ok: false)
            return nil
        }

        do {
            try ConfigStore.save(profiles)
            if key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                try CredentialStore.removeKey(for: profile.id)
            } else {
                try CredentialStore.setKey(key, for: profile.id)
            }
            try ConfigStore.setActive(id: profile.id)
            loadedProviders = profiles
            activeProfile = profile
            setStatus("已保存并切换供应商", ok: true)
            return profile
        } catch {
            setStatus("✕ 保存失败：\(error)", ok: false)
            return nil
        }
    }

    private func parseModelIDs(_ text: String, existing: ProviderProfile?) -> [CustomModelSpec]? {
        let ids = text.split(whereSeparator: { $0 == "," || $0 == "\n" })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        guard !ids.isEmpty else { return nil }
        let old = Dictionary(uniqueKeysWithValues: (existing?.customModels ?? []).map { ($0.id, $0) })
        return ids.map { id in
            old[id] ?? CustomModelSpec(
                id: id,
                name: id,
                context: nil,
                vision: nil,
                tools: true,
                recommendedAPI: "chat-completions"
            )
        }
    }

    private func uniqueCustomID(in profiles: [ProviderProfile]) -> String {
        let ids = Set(profiles.map(\.id))
        var index = 1
        while ids.contains("custom-\(index)") {
            index += 1
        }
        return "custom-\(index)"
    }

    private func setStatus(_ text: String, ok: Bool) {
        statusLabel.stringValue = text
        statusLabel.textColor = ok ? .secondaryLabelColor : .systemRed
    }

    @objc private func cancel() {
        close()
    }
}
