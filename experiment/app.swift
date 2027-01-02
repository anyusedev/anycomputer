// A small AppKit app that says on stdout what reaches it.
// app <name> <x> <y> <width> <height> <active 0|1>   (top left origin)
import AppKit
setvbuf(stdout, nil, _IOLBF, 0)
let a = CommandLine.arguments
let name = a[1]
func say(_ s: String) { print("\(name): \(s)") }
class D: NSObject, NSApplicationDelegate, NSTextFieldDelegate {
  var w: NSWindow!; var n = 0
  let field = NSTextField(frame: NSRect(x: 20, y: 20, width: 260, height: 24))
  func applicationDidFinishLaunching(_: Notification) {
    let sh = NSScreen.screens[0].frame.height
    let (x, y, wd, h) = (Double(a[2])!, Double(a[3])!, Double(a[4])!, Double(a[5])!)
    w = NSWindow(contentRect: NSRect(x: x, y: sh - y - h, width: wd, height: h), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
    w.title = name
    let b = NSButton(title: "Press", target: self, action: #selector(press)); b.frame = NSRect(x: 20, y: h - 50, width: 120, height: 30)
    let box = NSBox(frame: NSRect(x: 160, y: h - 60, width: 100, height: 50)); box.boxType = .custom; box.fillColor = name == "target" ? .systemRed : .systemBlue
    let scroll = NSScrollView(frame: NSRect(x: 20, y: 60, width: wd - 40, height: h - 130)); let t = NSTextView(frame: NSRect(x: 0, y: 0, width: wd - 60, height: 3000))
    t.string = (1...200).map { "line \($0)" }.joined(separator: "\n"); scroll.documentView = t; scroll.hasVerticalScroller = true
    scroll.contentView.postsBoundsChangedNotifications = true
    NotificationCenter.default.addObserver(forName: NSView.boundsDidChangeNotification, object: scroll.contentView, queue: nil) { _ in say("SCROLLED to \(Int(scroll.contentView.bounds.origin.y))") }
    field.delegate = self
    for v in [b, box, scroll, field] as [NSView] { w.contentView!.addSubview(v) }
    NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .rightMouseDown, .scrollWheel, .keyDown, .mouseMoved]) { e in
      var s = "event \(e.type.rawValue) window=\(e.window == nil ? "nil" : "ok") at=\(Int(e.locationInWindow.x)),\(Int(e.locationInWindow.y))"
      if e.type == .keyDown { s += " chars=\(e.characters ?? "") flags=\(e.modifierFlags.rawValue >> 16)" } else if e.type != .scrollWheel && e.type != .mouseMoved { s += " clicks=\(e.clickCount)" }
      say(s); return e }
    for (n, s) in [(NSApplication.didBecomeActiveNotification, "ACTIVE"), (NSApplication.didResignActiveNotification, "INACTIVE"), (NSWindow.didBecomeKeyNotification, "KEY"), (NSWindow.didResignKeyNotification, "NOTKEY")] {
      NotificationCenter.default.addObserver(forName: n, object: nil, queue: nil) { _ in say(s) } }
    w.orderFrontRegardless()
    if a[6] == "1" { NSApp.activate(ignoringOtherApps: true); w.makeKeyAndOrderFront(nil); w.makeFirstResponder(field) }
    say("READY window=\(w.windowNumber)")
  }
  @objc func press() { n += 1; say("PRESSED \(n)") }
  func controlTextDidChange(_: Notification) { say("TEXT \(field.stringValue)") }
}
let app = NSApplication.shared; app.setActivationPolicy(.regular); let d = D(); app.delegate = d; app.run()
