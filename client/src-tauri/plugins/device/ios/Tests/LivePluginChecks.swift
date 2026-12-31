// SPDX-License-Identifier: Apache-2.0
// Simulator-only integration check using a synthetic, local WebKit page.
// It never asks to use the camera or microphone, or plays audio.

#if targetEnvironment(simulator)
import Tauri
import UIKit
import WebKit

@main
final class CheckApp: UIResponder, UIApplicationDelegate {
  func application(_ application: UIApplication, configurationForConnecting session: UISceneSession,
    options: UIScene.ConnectionOptions) -> UISceneConfiguration {
    let config = UISceneConfiguration(name: nil, sessionRole: session.role)
    config.delegateClass = CheckScene.self
    return config
  }
}

final class CheckScene: UIResponder, UIWindowSceneDelegate, WKNavigationDelegate {
  var window: UIWindow?
  private let live = LiveMedia(Microphone())
  private var unlocked = true
  private let id = UUID().uuidString

  func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
    let window = UIWindow(windowScene: scene as! UIWindowScene)
    let root = UIViewController()
    let web = WKWebView(frame: window.bounds)
    root.view = web
    window.rootViewController = root
    self.window = window
    window.makeKeyAndVisible()
    live.attach(web) { [weak self] in self?.unlocked == true }
    web.navigationDelegate = self
    web.loadHTMLString("<body style='background:#0c8'>Synthetic Live test</body>", baseURL: nil)
  }

  func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
    Task { @MainActor in
      while UIApplication.shared.applicationState != .active { try! await Task.sleep(nanoseconds: 100_000_000) }
      await check()
      print("Live plugin integration passed")
      exit(0)
    }
  }

  typealias JSON = [String: Any]

  private func call(_ action: String, _ extra: JSON = [:], reject: Bool = false) async -> JSON {
    let body = ["id": id, "action": action] as JSON
    let data = try! JSONSerialization.data(withJSONObject: body.merging(extra) { _, new in new })
    return await withCheckedContinuation { continuation in
      let invoke = Invoke(command: "liveMedia", callback: 1, error: 2, sendResponse: { code, result in
        precondition(code == (reject ? 2 : 1), "Unexpected Live response to \(action) \(extra): code \(code)")
        let json = try! JSONSerialization.jsonObject(with: Data(result!.utf8)) as! JSON
        continuation.resume(returning: json)
      }, sendChannelData: { _, _ in preconditionFailure() }, data: String(decoding: data, as: UTF8.self))
      live.run(invoke)
    }
  }

  private func check() async {
    let open = await call("open")
    precondition((open["active"] as? [String]) == [] && open["speaking"] as? Bool == false)
    precondition((open["unavailable"] as? [String: String])?["phone"] != nil)
    let phone = await call("set", ["source": "phone", "enabled": true])
    precondition(phone["warning"] != nil && phone["playback"] == nil)
    _ = await call("set", ["source": "mic"], reject: true)
    _ = await call("poll", ["id": UUID().uuidString], reject: true)
    _ = await call("close", ["id": UUID().uuidString])
    // The real client continues to poll during a switch. A cold simulator
    // sometimes takes longer than a lease to bring up WKWebView's renderer.
    let heartbeat = Task { @MainActor in
      while !Task.isCancelled {
        _ = await call("poll")
        try? await Task.sleep(nanoseconds: 300_000_000)
      }
    }
    let status = await call("set", ["source": "screen", "enabled": true])
    heartbeat.cancel()
    await heartbeat.value
    precondition(status["active"] as? [String] == ["screen"] && status["frames"] == nil,
      "Screen did not start: \(status["warning"] ?? "no warning")")
    let poll = await call("poll")
    precondition(poll["frames"] == nil && poll["utterance"] == nil && poll["playback"] == nil)
    let snapshot = await call("snapshot")
    let frame = (snapshot["frames"] as! [JSON]).last!
    let jpeg = Data(base64Encoded: frame["jpeg"] as! String)!
    let image = UIImage(data: jpeg)!.cgImage!
    precondition(frame["source"] as? String == "screen" && jpeg.count <= 180 * 1024)
    precondition(image.width == frame["width"] as? Int && image.height == frame["height"] as? Int)
    precondition(max(image.width, image.height) <= 960)
    // A valid JPEG of a blank page would not prove that WebKit was sampled.
    let pixel = CGContext(data: nil, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    pixel.draw(image, in: CGRect(x: 0, y: 0, width: 1, height: 1))
    let rgb = pixel.data!.assumingMemoryBound(to: UInt8.self)
    precondition(rgb[0] < 35 && rgb[1] > 160 && rgb[2] > 90)
    print("Screen sample: \(image.width) by \(image.height), \(jpeg.count) bytes, RGB \(rgb[0]) \(rgb[1]) \(rgb[2])")
    _ = await call("set", ["source": "screen", "enabled": false])
    let empty = await call("snapshot")
    precondition((empty["frames"] as? [JSON])?.isEmpty == true)
    unlocked = false
    _ = await call("snapshot", reject: true)
    unlocked = true
    _ = await call("poll", reject: true)
    _ = await call("open")
    live.lostFocus()
    _ = await call("poll", reject: true)
    _ = await call("open")
    try! await Task.sleep(nanoseconds: 4_500_000_000)
    _ = await call("poll", reject: true)
  }
}
#endif
