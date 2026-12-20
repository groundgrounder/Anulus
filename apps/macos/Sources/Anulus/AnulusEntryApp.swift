import AnulusUI
import SwiftUI

@main
struct AnulusEntryApp: App {
    @NSApplicationDelegateAdaptor(AnulusAppDelegate.self) private var delegate
    @State private var store = AppStore()

    var body: some Scene {
        let _ = delegate.bindStore(store)
        Settings {
            EmptyView()
        }
        .commands {
            AnulusCommands(
                store: store,
                onRequestQuit: { delegate.requestQuit() },
                onShowAbout: { delegate.showAboutPanel() }
            )
        }
    }
}
