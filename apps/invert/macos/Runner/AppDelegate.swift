import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return true
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }
}

/// In-place updates with Sparkle, as open-pakon's Mac app has them. Only a release build carries
/// Sparkle.framework, with the feed and its key in Info.plist (tool/notarize.sh adds them), so it is loaded at
/// run time: a development build links nothing and has no updater. Started by MainFlutterWindow once the app
/// has finished launching (the app delegate's own didFinishLaunching is not called in this app).
enum Updater {
  /// Sparkle's SPUStandardUpdaterController, kept for the app's life.
  private static var controller: NSObject?

  static func start() {
    // a development build: no feed, no Sparkle
    guard controller == nil, Bundle.main.object(forInfoDictionaryKey: "SUFeedURL") != nil else { return }
    guard let frameworks = Bundle.main.privateFrameworksPath,
      let sparkle = Bundle(path: frameworks + "/Sparkle.framework"), sparkle.load(),
      let type: AnyClass = NSClassFromString("SPUStandardUpdaterController")
    else {
      NSLog("updates: Sparkle.framework did not load")
      return
    }
    // [[SPUStandardUpdaterController alloc] initWithUpdaterDelegate:nil userDriverDelegate:nil], through
    // objc_msgSend: it starts the updater, which checks on Sparkle's schedule (SUEnableAutomaticChecks) and
    // shows its own window. The reference alloc made is never given back: it lives as long as the app.
    guard let send = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "objc_msgSend") else { return }  // RTLD_DEFAULT
    typealias Alloc = @convention(c) (AnyClass, Selector) -> AnyObject?
    typealias Init = @convention(c) (AnyObject, Selector, AnyObject?, AnyObject?) -> AnyObject?
    let alloc = unsafeBitCast(send, to: Alloc.self)
    let initialise = unsafeBitCast(send, to: Init.self)
    guard let allocated = alloc(type, NSSelectorFromString("alloc")),
      let updater = initialise(
        allocated, NSSelectorFromString("initWithUpdaterDelegate:userDriverDelegate:"), nil, nil) as? NSObject
    else {
      NSLog("updates: Sparkle's updater did not start")
      return
    }
    controller = updater
    // "Check for Updates…" under About in the app menu
    if let appMenu = NSApp.mainMenu?.item(at: 0)?.submenu {
      let item = NSMenuItem(
        title: "Check for Updates…", action: NSSelectorFromString("checkForUpdates:"), keyEquivalent: "")
      item.target = updater
      appMenu.insertItem(item, at: min(1, appMenu.numberOfItems))
    }
  }
}
