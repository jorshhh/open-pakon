import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    self.contentViewController = flutterViewController
    // room for the picture, its side panel and the roll: 1440 x 900, at least 1100 x 720
    self.contentMinSize = NSSize(width: 1100, height: 720)
    self.setContentSize(NSSize(width: 1440, height: 900))
    self.center()

    RegisterGeneratedPlugins(registry: flutterViewController)

    // in-place updates (Sparkle, AppDelegate.swift), once the app menu is there
    NotificationCenter.default.addObserver(
      forName: NSApplication.didFinishLaunchingNotification, object: nil, queue: .main
    ) { _ in Updater.start() }

    super.awakeFromNib()
  }
}
