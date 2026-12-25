// WindowServer can show a system prompt over the dev app while Accessibility still reports the app as frontmost.
import AppKit
import ApplicationServices

func stop(_ reason: String) -> Never {
    FileHandle.standardError.write(Data(("Native input stopped: " + reason + "\n").utf8))
    exit(1)
}

guard CommandLine.arguments.count == 3, let pid = Int32(CommandLine.arguments[1]) else {
    stop("usage: swift check-native-input.swift <dev-pid> <exact-window-title>")
}

guard let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                kCGNullWindowID) as? [[String: Any]] else {
    stop("cannot read the on-screen windows")
}
let promptOwners = ["UserNotificationCenter", "SecurityAgent", "SecurityUIService", "CoreServicesUIAgent", "authorizationhost"]
for window in windows {
    if let owner = window[kCGWindowOwnerName as String] as? String, promptOwners.contains(owner) {
        stop("on-screen window from " + owner)
    }
}

guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
    stop("frontmost app changed")
}
func attribute(_ element: AXUIElement, _ key: CFString) -> CFTypeRef? {
    var result: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, key, &result) == .success else { return nil }
    return result
}

let app = AXUIElementCreateApplication(pid)
guard let focused = attribute(app, kAXFocusedWindowAttribute as CFString),
      CFGetTypeID(focused) == AXUIElementGetTypeID() else {
    stop("cannot identify the focused window")
}
let window = focused as! AXUIElement
guard attribute(window, kAXTitleAttribute as CFString) as? String == CommandLine.arguments[2],
      attribute(window, kAXSubroleAttribute as CFString) as? String == "AXStandardWindow" else {
    stop("unexpected window or dialog")
}
guard let children = attribute(window, kAXChildrenAttribute as CFString) as? [AXUIElement] else {
    stop("cannot inspect the focused window")
}
if children.contains(where: { attribute($0, kAXRoleAttribute as CFString) as? String == "AXSheet" }) {
    stop("the focused window has a sheet")
}
