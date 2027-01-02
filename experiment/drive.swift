import AppKit
import ApplicationServices
setvbuf(stdout, nil, _IOLBF, 0)
typealias PostF = @convention(c) (pid_t, CGEvent) -> Void
typealias SetLoc = @convention(c) (CGEvent, CGPoint) -> Void
typealias Shot = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?
typealias PsnF = @convention(c) (pid_t, UnsafeMutablePointer<UInt64>) -> Int32
typealias RecF = @convention(c) (UnsafeMutablePointer<UInt64>, UnsafeMutablePointer<UInt8>) -> Int32
let sky = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
func sym<T>(_ n: String, _ t: T.Type) -> T? { guard let p = dlsym(sky, n) ?? dlsym(UnsafeMutableRawPointer(bitPattern: -2), n) else { print("missing \(n)"); return nil }; return unsafeBitCast(p, to: t) }
let slPost = sym("SLEventPostToPid", PostF.self), setLoc = sym("CGEventSetWindowLocation", SetLoc.self), shot = sym("CGWindowListCreateImage", Shot.self)
let psnOf = sym("GetProcessForPID", PsnF.self), record = sym("SLPSPostEventRecordTo", RecF.self)
struct Win { var id: UInt32; var pid: pid_t; var app: String; var title: String; var r: CGRect; var onscreen: Bool }
func windows(_ all: Bool = false) -> [Win] {
  (CGWindowListCopyWindowInfo(all ? [.optionAll, .excludeDesktopElements] : [.optionOnScreenOnly, .excludeDesktopElements], 0) as! [[String: Any]]).compactMap { d in
    guard d["kCGWindowLayer"] as? Int == 0 else { return nil }
    let b = d["kCGWindowBounds"] as! [String: Double]
    return Win(id: d["kCGWindowNumber"] as! UInt32, pid: d["kCGWindowOwnerPID"] as! pid_t, app: d["kCGWindowOwnerName"] as? String ?? "", title: d["kCGWindowName"] as? String ?? "", r: CGRect(x: b["X"]!, y: b["Y"]!, width: b["Width"]!, height: b["Height"]!), onscreen: d["kCGWindowIsOnscreen"] as? Bool ?? false) } }
func find(_ app: String) -> Win { for _ in 0..<60 { if let w = windows().first(where: { $0.app.lowercased().contains(app.lowercased()) && $0.r.width > 200 }) { return w }; usleep(500_000) }; print("NO WINDOW of \(app); there are \(windows().map { $0.app })"); return windows()[0] }
let logs = CommandLine.arguments[1]; var read: [String: Int] = [:]
func news() { for f in ["person", "target", "web"] { let t = (try? String(contentsOfFile: "\(logs)/\(f).log", encoding: .utf8)) ?? ""; let lines = t.split(separator: "\n").map(String.init); let from = read[f] ?? 0; if lines.count > from { for l in lines[from...].prefix(24) { print("      \(f == "web" ? "web: " : "")\(l)") } }; read[f] = lines.count } }
func front() -> String { let f = windows().first; return "\(f?.app ?? "-")" }
func step(_ s: String, _ f: () -> Void) { let p = CGEvent(source: nil)!.location, fr = front(); news(); print("  * \(s)"); f(); usleep(700_000); news()
  let q = CGEvent(source: nil)!.location; if p != q { print("      !! pointer moved \(p) -> \(q)") }; if front() != fr { print("      !! front window changed \(fr) -> \(front())") } }
let src = CGEventSource(stateID: .privateState)!
enum How { case pub, pubNS, sky, skyNS }
func event(_ t: NSEvent.EventType, _ w: Win, _ at: CGPoint, _ how: How, clicks: Int = 1) -> CGEvent {
  let g = CGPoint(x: w.r.minX + at.x, y: w.r.minY + at.y)
  var e: CGEvent
  if how == .pubNS || how == .skyNS {
    e = NSEvent.mouseEvent(with: t, location: NSPoint(x: at.x, y: w.r.height - at.y), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: Int(w.id), context: nil, eventNumber: 1, clickCount: clicks, pressure: 1)!.cgEvent!
    e.location = g
  } else { let ct: CGEventType = t == .leftMouseDown ? .leftMouseDown : t == .leftMouseUp ? .leftMouseUp : .mouseMoved; e = CGEvent(mouseEventSource: src, mouseType: ct, mouseCursorPosition: g, mouseButton: .left)! }
  e.setIntegerValueField(.mouseEventClickState, value: Int64(clicks)); e.setIntegerValueField(.mouseEventSubtype, value: 3)
  e.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(w.id)); e.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(w.id))
  if how == .sky || how == .skyNS { setLoc?(e, at) }
  return e }
func post(_ e: CGEvent, _ w: Win, _ how: How) { if how == .sky || how == .skyNS { slPost?(w.pid, e) } else { e.postToPid(w.pid) } }
func click(_ w: Win, _ at: CGPoint, _ how: How, primer: Bool = false) {
  if primer { for t in [NSEvent.EventType.leftMouseDown, .leftMouseUp] { var z = w; z.r.origin = .zero; let e = event(t, z, CGPoint(x: -1, y: -1), how); post(e, w, how); usleep(10_000) } }
  post(event(.mouseMoved, w, at, how, clicks: 0), w, how); usleep(20_000); post(event(.leftMouseDown, w, at, how), w, how); usleep(40_000); post(event(.leftMouseUp, w, at, how), w, how) }
func type(_ w: Win, _ s: String) { for down in [true, false] { let e = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: down)!; let u = Array(s.utf16); e.keyboardSetUnicodeString(stringLength: u.count, unicodeString: u); e.flags = []; e.postToPid(w.pid) } }
func key(_ w: Win, _ k: CGKeyCode, _ f: CGEventFlags = []) { for down in [true, false] { let e = CGEvent(keyboardEventSource: src, virtualKey: k, keyDown: down)!; e.flags = f; e.postToPid(w.pid) } }
func scroll(_ w: Win, _ at: CGPoint) { let e = CGEvent(scrollWheelEvent2Source: src, units: .line, wheelCount: 1, wheel1: -5, wheel2: 0, wheel3: 0)!; e.location = CGPoint(x: w.r.minX + at.x, y: w.r.minY + at.y)
  e.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(w.id)); e.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(w.id)); e.postToPid(w.pid) }
func save(_ w: Win, _ n: String) { guard let i = shot?(.null, 8, w.id, 1 | 8)?.takeRetainedValue() else { print("      no picture of \(n)"); return }
  let r = NSBitmapImageRep(cgImage: i); try! r.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "\(logs)/\(n).png")); print("      picture \(n): \(i.width)x\(i.height)") }
/// Tell only the target that it is active, without raising it or telling the app in front.
func wake(_ w: Win, _ on: Bool) { var psn: UInt64 = 0; _ = psnOf?(w.pid, &psn); var b = [UInt8](repeating: 0, count: 0xf8); b[4] = 0xf8; b[8] = 0x0d; b[0x8a] = on ? 1 : 2; withUnsafeBytes(of: w.id) { for i in 0..<4 { b[0x3c + i] = $0[i] } }; print("      wake -> \(record?(&psn, &b) ?? -1)") }
func ax(_ e: AXUIElement, _ a: String) -> AnyObject? { var v: AnyObject?; let r = AXUIElementCopyAttributeValue(e, a as CFString, &v); return r == .success ? v : nil }
func walk(_ e: AXUIElement, _ depth: Int, _ f: (AXUIElement) -> Bool) -> AXUIElement? { if f(e) { return e }; if depth == 0 { return nil }; for c in (ax(e, "AXChildren") as? [AXUIElement]) ?? [] { if let r = walk(c, depth - 1, f) { return r } }; return nil }
func axTests(_ w: Win, button: String) {
  let app = AXUIElementCreateApplication(w.pid); AXUIElementSetMessagingTimeout(app, 2)
  print("      manual accessibility -> \(AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue).rawValue)")
  var win = (ax(app, "AXWindows") as? [AXUIElement])?.first
  var b: AXUIElement?
  for i in 0..<10 { b = win.flatMap { walk($0, 25) { ax($0, "AXRole") as? String == "AXButton" && ((ax($0, "AXTitle") as? String) == button || (ax($0, "AXDescription") as? String) == button) } }; if b != nil { print("      button found after \(i) waits"); break }; usleep(500_000); win = (ax(app, "AXWindows") as? [AXUIElement])?.first }
  if b == nil { print("      button not found") }
  if let b { step("AXPress") { print("      -> \(AXUIElementPerformAction(b, "AXPress" as CFString).rawValue)") } }
  if let f = win.flatMap({ walk($0, 25) { ["AXTextField", "AXTextArea"].contains(ax($0, "AXRole") as? String ?? "") && ax($0, "AXDescription") as? String != "Address and search bar" && (ax($0, "AXValue") as? String ?? "").count < 100 } }) {
    step("AX set value") { print("      -> \(AXUIElementSetAttributeValue(f, "AXValue" as CFString, "by AX" as CFString).rawValue), now \(ax(f, "AXValue") ?? "nil" as AnyObject)") }
    step("AX insert at the selection") { print("      -> \(AXUIElementSetAttributeValue(f, "AXSelectedText" as CFString, "+" as CFString).rawValue), now \(ax(f, "AXValue") ?? "nil" as AnyObject)") }
    step("AX focus, then type to the pid") { print("      -> \(AXUIElementSetAttributeValue(f, "AXFocused" as CFString, kCFBooleanTrue).rawValue)"); usleep(200_000); type(w, "typed"); usleep(300_000); print("      now \(ax(f, "AXValue") ?? "nil" as AnyObject)") }
    step("Return, cmd+A, delete to the pid") { key(w, 36); key(w, 0, .maskCommand); usleep(100_000); key(w, 51); usleep(300_000); print("      now \(ax(f, "AXValue") ?? "nil" as AnyObject)") }
  } else { print("      no text field") }
  var hit: AXUIElement?; let r = AXUIElementCopyElementAtPosition(app, Float(w.r.minX + 80), Float(w.r.minY + 70), &hit); print("      AX hit test -> \(r.rawValue) \(hit.flatMap { ax($0, "AXRole") } ?? "nil" as AnyObject)") }

print("trusted \(AXIsProcessTrusted()), capture \(CGPreflightScreenCaptureAccess())")
let person = find("person")
for (name, button, at) in [("target", "Press", CGPoint(x: 80, y: 63)), ("Chrome", "Press", CGPoint(x: 80, y: 130)), ("Safari", "Press", CGPoint(x: 80, y: 150)), ("TextEdit", "-", CGPoint(x: 80, y: 120))] {
  if CommandLine.arguments.count > 2 && !CommandLine.arguments[2].contains(name) { continue }
  var w = find(name); print("\n=== \(name): \(w)")
  if let p = windows().first(where: { $0.pid == w.pid && $0.r.width > 200 }) { w = p }
  step("nothing") {}
  save(w, "\(name)-before")
  for (h, n) in [(How.pub, "public"), (.pubNS, "public, made by NSEvent"), (.sky, "SkyLight"), (.skyNS, "SkyLight, made by NSEvent")] { step("click, \(n)") { click(w, at, h) } }
  step("click with a primer, SkyLight, made by NSEvent") { click(w, at, .skyNS, primer: true) }
  step("scroll, public") { scroll(w, CGPoint(x: 150, y: w.r.height - 120)) }
  step("type to the pid") { type(w, "abc") }
  step("wake the target only") { wake(w, true) }
  step("click, public, awake") { click(w, at, .pubNS) }
  step("click with a primer, SkyLight, awake") { click(w, at, .skyNS, primer: true) }
  step("type to the pid, awake") { type(w, "def") }
  step("let it sleep") { wake(w, false) }
  print("    accessibility"); axTests(w, button: button)
  save(w, "\(name)-after")
}
step("what the person types still goes to the person") { let e = CGEvent(keyboardEventSource: nil, virtualKey: 7, keyDown: true)!; e.post(tap: .cghidEventTap); let f = CGEvent(keyboardEventSource: nil, virtualKey: 7, keyDown: false)!; f.post(tap: .cghidEventTap) }
