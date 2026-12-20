import AnulusUI
import SwiftUI

@main
struct AnulusEntryApp: App {
    @NSApplicationDelegateAdaptor(AnulusAppDelegate.self) private var delegate
    @State private var store = AppStore()

    var body: some Scene {
        let _ = bindDelegate()
        Window(L10n.string("app.title"), id: "main") {
            MainShellView(store: store) { window in
                delegate.registerMainWindow(window)
            }
            .task {
                if store.launchOptions.inspectScene == nil {
                    await store.start()
                }
                delegate.triggerSnapshotIfRequested()
            }
        }
        .defaultSize(width: 1360, height: 840)
        .windowToolbarStyle(.unified(showsTitle: false))
        .commands {
            AnulusCommands(
                store: store,
                onRequestQuit: { delegate.requestQuit() },
                onShowAbout: { delegate.showAboutPanel() }
            )
        }
    }

    private func bindDelegate() {
        delegate.bindStore(store)
    }
}
