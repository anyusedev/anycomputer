import AppKit
import ApplicationServices
import ScreenCaptureKit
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
func find(_ app: String) -> Win { for _ in 0..<60 { if let w = windows().first(where: { ($0.app.lowercased() == app.lowercased() || $0.app.lowercased().contains(app.lowercased())) && $0.r.width > 200 }) { return w }; usleep(500_000) }; print("NO WINDOW of \(app); there are \(windows().map { $0.app })"); return windows()[0] }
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


func ns(_ t: NSEvent.EventType, _ w: Win, _ at: CGPoint, _ clicks: Int) -> CGEvent { NSEvent.mouseEvent(with: t, location: NSPoint(x: at.x, y: w.r.height - at.y), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: Int(w.id), context: nil, eventNumber: 1, clickCount: clicks, pressure: 1)!.cgEvent! }
func cg(_ t: NSEvent.EventType, _ w: Win, _ at: CGPoint, _ clicks: Int) -> CGEvent { let e = CGEvent(mouseEventSource: src, mouseType: t == .leftMouseDown ? .leftMouseDown : t == .leftMouseUp ? .leftMouseUp : .mouseMoved, mouseCursorPosition: CGPoint(x: w.r.minX + at.x, y: w.r.minY + at.y), mouseButton: .left)!; e.setIntegerValueField(.mouseEventClickState, value: Int64(clicks)); return e }
let f51 = CGEventField(rawValue: 51)!
func under(_ e: CGEvent, _ w: Win) { e.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(w.id)); e.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(w.id)) }
func stamp(_ e: CGEvent, _ w: Win) { under(e, w); e.setIntegerValueField(f51, value: Int64(w.id)); e.setIntegerValueField(.eventTargetUnixProcessID, value: Int64(w.pid)); e.setIntegerValueField(.mouseEventNumber, value: -32768) }
typealias Way = (String, Bool, Bool, (NSEvent.EventType, Win, CGPoint) -> CGEvent)
let ways: [Way] = [
  ("NSEvent as it is", false, false, { ns($0, $1, $2, 1) }),
  ("NSEvent, stamped", false, false, { let e = ns($0, $1, $2, 1); stamp(e, $1); return e }),
  ("CGEvent + field 51", false, false, { let e = cg($0, $1, $2, 1); under(e, $1); e.setIntegerValueField(f51, value: Int64($1.id)); return e }),
  ("CGEvent, stamped, decoy", true, false, { let e = cg($0, $1, $2, 1); stamp(e, $1); return e }),
  ("NSEvent, stamped, decoy", true, false, { let e = ns($0, $1, $2, 1); stamp(e, $1); return e }),
  ("NSEvent, stamped, decoy, private window location", true, false, { let e = ns($0, $1, $2, 1); stamp(e, $1); setLoc?(e, $2); return e }),
  ("NSEvent, stamped, decoy, private window location, private post", true, true, { let e = ns($0, $1, $2, 1); stamp(e, $1); setLoc?(e, $2); return e }),
]
func clickWay(_ w: Win, _ at: CGPoint, _ way: Way) { let go = { (e: CGEvent) in if way.2 { slPost?(w.pid, e) } else { e.postToPid(w.pid) } }
  if way.1 { go(way.3(.mouseMoved, w, at)); usleep(10_000); go(way.3(.leftMouseDown, w, CGPoint(x: -1, y: -1))); go(way.3(.leftMouseUp, w, CGPoint(x: -1, y: -1))); usleep(30_000) }
  go(way.3(.leftMouseDown, w, at)); usleep(40_000); go(way.3(.leftMouseUp, w, at)) }
func typeEach(_ w: Win, _ s: String) { for c in s { type(w, String(c)); usleep(10_000) } }
func scrollWay(_ w: Win, _ at: CGPoint, loc: Bool, f: Bool) { let e = CGEvent(scrollWheelEvent2Source: src, units: .line, wheelCount: 1, wheel1: -5, wheel2: 0, wheel3: 0)!; e.location = CGPoint(x: w.r.minX + at.x, y: w.r.minY + at.y); under(e, w); if f { e.setIntegerValueField(f51, value: Int64(w.id)) }; if loc { setLoc?(e, at) }; e.postToPid(w.pid) }
func hitPress(_ w: Win, _ at: CGPoint) { let app = AXUIElementCreateApplication(w.pid); AXUIElementSetMessagingTimeout(app, 2); var hit: AXUIElement?; let r = AXUIElementCopyElementAtPosition(app, Float(w.r.minX + at.x), Float(w.r.minY + at.y), &hit)
  guard let hit else { print("      hit test -> \(r.rawValue)"); return }; var n: CFArray?; AXUIElementCopyActionNames(hit, &n); print("      hit \(ax(hit, "AXRole") ?? "-" as AnyObject) \(ax(hit, "AXTitle") ?? "-" as AnyObject) actions \(n as? [String] ?? [])")
  if (n as? [String] ?? []).contains("AXPress") { print("      press -> \(AXUIElementPerformAction(hit, "AXPress" as CFString).rawValue)") } }
func tree(_ e: AXUIElement, _ d: Int, _ left: inout Int) { if left <= 0 { return }; left -= 1; print("      \(String(repeating: " ", count: d))\(ax(e, "AXRole") as? String ?? "?") \(ax(e, "AXTitle") as? String ?? "") \(ax(e, "AXDescription") as? String ?? "")"); for c in (ax(e, "AXChildren") as? [AXUIElement]) ?? [] { tree(c, d + 1, &left) } }
func wait(_ f: @escaping () async -> Void) { let s = DispatchSemaphore(value: 0); Task.detached { await f(); s.signal() }; if s.wait(timeout: .now() + 8) == .timedOut { print("      timed out") } }
func savePNG(_ i: CGImage, _ n: String) { try! NSBitmapImageRep(cgImage: i).representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "\(logs)/\(n).png")); print("      picture \(n): \(i.width)x\(i.height)") }
func sck(_ w: Win, _ n: String) { wait { do { let c = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false); guard let sw = c.windows.first(where: { $0.windowID == w.id }) else { print("      SCK: no window"); return }
  let conf = SCStreamConfiguration(); conf.width = Int(w.r.width); conf.height = Int(w.r.height); conf.showsCursor = false
  savePNG(try await SCScreenshotManager.captureImage(contentFilter: SCContentFilter(desktopIndependentWindow: sw), configuration: conf), n) } catch { print("      SCK: \(error)") } } }
var stream: SCStream?
func startStream(_ w: Win) { wait { do { let c = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false); let sw = c.windows.first { $0.windowID == w.id }!; let conf = SCStreamConfiguration(); conf.width = 200; conf.height = 200
  let s = SCStream(filter: SCContentFilter(desktopIndependentWindow: sw), configuration: conf, delegate: nil); try await s.startCapture(); stream = s; print("      stream runs") } catch { print("      SCK: \(error)") } } }
print("trusted \(AXIsProcessTrusted()), capture \(CGPreflightScreenCaptureAccess())")
_ = find("person")
var dumped = false
for (name, at, input) in [("target", CGPoint(x: 80, y: 63), CGPoint(x: 100, y: 300)), ("Chrome", CGPoint(x: 80, y: 130), CGPoint(x: 80, y: 192)), ("Safari", CGPoint(x: 80, y: 150), CGPoint(x: 80, y: 213)), ("TextEdit", CGPoint(x: 80, y: 120), CGPoint(x: 30, y: 45))] {
  let w = find(name); print("\n=== \(name): \(w)")
  if !dumped { dumped = true; let e = ns(.leftMouseDown, w, at, 1); under(e, w); print("      fields " + (0..<200).compactMap { i in CGEventField(rawValue: i).flatMap { f in let v = e.getIntegerValueField(f); return v == 0 ? nil : "\(i)=\(v)" } }.joined(separator: " ") + " location \(e.location)") }
  step("nothing") {}
  for way in ways { step("click, \(way.0)") { clickWay(w, at, way) } }
  step("hit test, then press") { hitPress(w, at) }
  step("scroll, field 51") { scrollWay(w, CGPoint(x: 150, y: w.r.height - 120), loc: false, f: true) }
  step("scroll, field 51 and private window location") { scrollWay(w, CGPoint(x: 150, y: w.r.height - 120), loc: true, f: true) }
  step("click the text field, CGEvent + field 51") { clickWay(w, input, ways[2]) }
  step("type") { typeEach(w, "abc") }
  step("click the text field, NSEvent") { clickWay(w, input, ways[4]) }
  step("type") { typeEach(w, "def") }
  step("page down key") { key(w, 121) }
  if name == "Chrome" || name == "Safari" {
    save(w, "\(name)-covered"); step("ScreenCaptureKit picture") { sck(w, "\(name)-covered-sck") }
    step("stream") { startStream(w); sleep(1) }
    save(w, "\(name)-stream"); step("press again") { hitPress(w, at) }; save(w, "\(name)-stream-pressed"); sck(w, "\(name)-stream-pressed-sck")
    let app = AXUIElementCreateApplication(w.pid)
    if name == "Chrome" { step("enhanced user interface") { print("      -> \(AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue).rawValue)"); sleep(2) }
      var left = 40; for x in (ax(app, "AXWindows") as? [AXUIElement]) ?? [] { tree(x, 0, &left) }
      step("hit test, then press") { hitPress(w, at) }; save(w, "Chrome-enhanced") }
    let s = stream; wait { try? await s?.stopCapture() }; stream = nil; news()
  }
  if name == "TextEdit" { let app = AXUIElementCreateApplication(w.pid); print("      text: \(((ax(app, "AXWindows") as? [AXUIElement])?.first).flatMap { walk($0, 9) { ax($0, "AXRole") as? String == "AXTextArea" } }.flatMap { ax($0, "AXValue") } ?? "-" as AnyObject)") }
}
step("what the person types still goes to the person") { for d in [true, false] { CGEvent(keyboardEventSource: nil, virtualKey: 7, keyDown: d)!.post(tap: .cghidEventTap) } }
exit(0)
// on macOS 26
