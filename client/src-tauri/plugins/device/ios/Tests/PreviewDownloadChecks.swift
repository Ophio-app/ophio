// SPDX-License-Identifier: Apache-2.0
// Simulator-only check of the private preview's downloads, and of how it stays
// through a lost connection and stray taps, against the page and files
// preview_server.py serves. Run it with check-preview-downloads.sh.

#if targetEnvironment(simulator)
import CryptoKit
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

final class CheckScene: UIResponder, UIWindowSceneDelegate {
  var window: UIWindow?
  private let previews = PreviewBrowser(Downloads())
  private let environment = ProcessInfo.processInfo.environment
  private var port: String { environment["PREVIEW_PORT"]! }
  private var answer: [String: Any]?
  private var shown = ""
  private let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
  private let staging = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
    .appendingPathComponent("downloads-staging")

  func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
    let window = UIWindow(windowScene: scene as! UIWindowScene)
    window.rootViewController = UIViewController()
    self.window = window
    window.makeKeyAndVisible()
    Shell.dark = environment["PREVIEW_DARK"] == "1"
    Task { @MainActor in
      while UIApplication.shared.applicationState != .active { await self.pause(0.1) }
      // Left open for a person, or a UI test, to use.
      if self.environment["PREVIEW_STAY"] == "1" { return await self.show() }
      await self.check()
      print("Preview download checks passed")
      exit(0)
    }
  }

  // MARK: Reading and working the screen

  private func pause(_ seconds: Double) async {
    try! await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
  }

  private func within(_ view: UIView) -> [UIView] {
    view.isHidden ? [] : [view] + view.subviews.flatMap(within)
  }

  private var preview: PreviewController? {
    window?.rootViewController?.presentedViewController as? PreviewController
  }
  private var strip: DownloadStrip? {
    preview.flatMap { within($0.view).lazy.compactMap { $0 as? DownloadStrip }.first }
  }
  private var web: WKWebView { within(preview!.view).lazy.compactMap { $0 as? WKWebView }.first! }
  private var words: [String] {
    strip.map { within($0).compactMap { ($0 as? UILabel)?.text } } ?? []
  }
  private var screen: [String] {
    preview.map { within($0.view).compactMap { ($0 as? UILabel)?.text } } ?? []
  }

  private func press(_ label: String) {
    let buttons = within(preview!.view).compactMap { $0 as? UIButton }
    let button = buttons.first { $0.configuration?.title == label || $0.accessibilityLabel == label }
    precondition(button != nil, "No button \(label) among \(words)")
    button!.sendActions(for: .primaryActionTriggered)
  }

  private func until(_ what: String, limit: Double = 60, _ met: () -> Bool) async {
    let end = Date().addingTimeInterval(limit)
    while !met() {
      precondition(Date() < end, "\(what) never happened; the strip says \(words), the screen \(screen)")
      await pause(0.02)
    }
  }

  private func says(_ start: String, _ more: String? = nil, limit: Double = 60) async {
    await until("\(start) \(more ?? "")", limit: limit) {
      let now = words
      return now.first?.hasPrefix(start) == true
        && (more == nil || now.dropFirst().first?.contains(more!) == true)
    }
  }

  private func shot(_ name: String) async {
    print("SHOT \(name)")
    await pause(2.5)
  }

  private func js(_ script: String) {
    web.evaluateJavaScript(script) { _, error in
      if let error = error { print("script: \(error)") }
    }
  }

  /// A tap: the finger is stood in for, and the click is the page's own.
  private func tap(_ id: String) {
    preview!.touched()
    js("document.getElementById('\(id)').click()")
  }

  private func saved(_ name: String) -> Data? { try? Data(contentsOf: documents.appendingPathComponent(name)) }
  private var partials: [String] {
    (try? FileManager.default.contentsOfDirectory(atPath: staging.path)) ?? []
  }
  private var kept: [String] {
    ((try? FileManager.default.contentsOfDirectory(atPath: documents.path)) ?? []).sorted()
  }
  private func bytes(_ size: Int) -> Data { Data((0..<size).map { UInt8($0 & 255) }) }

  private func show() async {
    answer = nil
    shown = newId()
    let args: [String: Any] = [
      "url": "http://127.0.0.1:\(port)/opensesame/", "id": shown, "profileId": "p", "previewId": "v",
      "questions": [["question": "Does it install?", "options": [["label": "Yes"], ["label": "No"]]]],
      "answers": [["labels": ["Yes"], "own": ""]],
    ]
    let data = String(decoding: try! JSONSerialization.data(withJSONObject: args), as: UTF8.self)
    let invoke = Invoke(command: "previewShow", callback: 1, error: 2, sendResponse: { code, result in
      precondition(code == 1, "The preview was refused: \(result ?? "")")
      onMain {
        self.answer = try! JSONSerialization.jsonObject(with: Data(result!.utf8)) as? [String: Any]
      }
    }, sendChannelData: { _, _ in }, data: data)
    previews.show(invoke, try! Args(invoke), from: window!.rootViewController)
    await until("The preview", limit: 60) { preview != nil && screen.contains("Private preview") }
    await pause(0.5)
  }

  private func file(_ id: String, _ name: String, _ expected: Data) async {
    tap(id)
    await until("The strip below the page") {
      strip.map { $0.convert($0.bounds, to: nil).minY >= web.convert(web.bounds, to: nil).maxY - 1 } == true
    }
    await says("\(name) saved", "On My iPhone › Øphio")
    precondition(saved(name) == expected, "\(name) has the wrong bytes")
    precondition(partials.isEmpty, "\(name) left \(partials)")
    print("ok: \(id) saved as \(name), \(expected.count) bytes")
    press("Dismiss")
    precondition(strip == nil, "Dismiss left the strip")
  }

  private func fails(_ id: String, _ name: String, _ reason: String, again: Bool = true) async {
    let before = kept
    tap(id)
    await says("Couldn’t download \(name)", reason)
    await pause(0.3)
    precondition(partials.isEmpty && kept == before, "\(id) left \(partials) \(kept)")
    let retry = within(strip!).contains { ($0 as? UIButton)?.configuration?.title == "Try again" }
    precondition(retry == again)
    print("ok: \(id) failed: \(words)")
  }

  // MARK: The checks

  private func check() async {
    names()
    for name in kept { try! FileManager.default.removeItem(at: documents.appendingPathComponent(name)) }
    await show()

    await file("attached", "Report 1.bin", bytes(300_000))
    await file("attached", "Report 1 (2).bin", bytes(300_000))
    await file("named", "Notes from today.txt", Data("plain text\n".utf8))
    await file("both", "Report 1 (3).bin", bytes(300_000))
    await file("bare", "Right.csv", Data("a,b\n".utf8))
    await file("app", "app.apk", bytes(500_000))
    await file("utf8", "Øphio résumé.pdf", Data("x".utf8))
    await file("nasty", "_.._.hiddenfdp.apk", Data("x".utf8))
    await file("zipped", "zipped.json", Data(String(repeating: "[1]", count: 100_000).utf8))
    await file("here", "moved.apk", bytes(500_000))
    await file("popup", "Report 1 (4).bin", bytes(300_000))
    await file("data", "table.csv", Data("a,b\n1,2".utf8))
    await file("blob", "made.txt", Data(String(repeating: "made in the page\n", count: 1000).utf8))
    js("document.getElementById('form').requestSubmit()")
    preview!.touched()
    await until("The form") { saved("posted.txt") != nil }

    await fails("missing", "missing.apk", "The computer doesn’t have this file.")
    await shot("failed")
    press("Try again")
    await says("Couldn’t download missing.apk", "The computer doesn’t have this file.")
    press("Dismiss")
    await fails("gone", "gone.zip", "The computer doesn’t have this file.")
    await fails("cut", "cut.bin", "The connection to the computer was lost.")
    await fails("cutchunk", "cutchunk.bin", "The connection to the computer was lost.")
    await fails("away", "away", "It isn’t part of this preview, so it can’t be saved from here.")
    await fails("huge", "huge.bin", "larger than 1 GB")
    await fails("once", "once.bin", "The connection to the computer was lost.")
    press("Try again")
    await says("once.bin saved")
    precondition(saved("once.bin") == bytes(5000))
    print("ok: trying again saved it")

    // Unknown size, then a page load, which the strip outlasts.
    tap("unknown")
    await says("Downloading unknown.bin", "so far")
    await shot("unknown")
    await says("unknown.bin saved")
    precondition(saved("unknown.bin")?.count == 3_000_000)
    js("location.reload()")
    await pause(1)
    precondition(words.first == "unknown.bin saved", "A page load cleared the strip: \(words)")
    print("ok: the strip outlasts a page load")

    // Shown at once, one at a time, and cancelled without a trace.
    let before = kept
    tap("slow")
    await until("The strip, at once", limit: 1) { words.first == "Downloading slow.apk" }
    await says("Downloading slow.apk", " MB of 69 MB")
    precondition(partials.count == 1)
    tap("attached")
    await until("The notice") {
      screen.contains("One download at a time. slow.apk is still downloading.")
    }
    await pause(1)
    await shot("running")
    press("Cancel")
    precondition(strip == nil && screen.contains("Download canceled."))
    await pause(1)
    precondition(partials.isEmpty && kept == before, "Cancel left \(partials) \(kept)")
    print("ok: cancelled, nothing left")

    // Started by the page, so the person is asked.
    await pause(10.5)
    js("blob('own.txt', true)")
    await says("This page wants to download own.txt")
    await shot("asked")
    precondition(partials.isEmpty && !kept.contains("own.txt"))
    press("Don’t download")
    await pause(0.5)
    precondition(strip == nil && partials.isEmpty && !kept.contains("own.txt"))
    js("inside('/attached')")
    await says("This page wants to download Report 1.bin", "300 KB")
    press("Download")
    await says("Report 1 (5).bin saved")
    js("blob('own.txt', true)")
    await says("This page wants to download own.txt")
    press("Download")
    await says("own.txt saved")
    precondition(saved("own.txt")?.count == 17_000)
    print("ok: asked before the page's own downloads")

    // One touch starts one download, whatever its click does after.
    await pause(10.5)
    preview!.touched()
    js("blob('first.txt', true)")
    await says("first.txt saved")
    preview!.clicked()
    js("blob('second.txt', true)")
    await says("This page wants to download second.txt")
    press("Don’t download")
    await pause(10.5)
    preview!.clicked()
    js("blob('second.txt', true)")
    await says("second.txt saved")
    press("Dismiss")
    print("ok: one touch started one download, and a click without a touch counts")

    // Two files from one tap: the second waits, keeping its name and bytes.
    tap("two")
    await says("This page wants to download two.txt", "one.txt is saved in On My iPhone › Øphio.")
    await shot("another")
    press("Download")
    await says("two.txt saved")
    precondition(saved("one.txt") == Data(String(repeating: "one ", count: 4_000_000).utf8))
    precondition(saved("two.txt") == Data(String(repeating: "two ", count: 1000).utf8))
    press("Dismiss")
    precondition(strip == nil && partials.isEmpty)
    print("ok: two files from one tap, each with its own name and bytes")

    // WebKit hands over only the last of two started in one go.
    tap("burst")
    await says("last.txt saved")
    precondition(
      screen.contains("This page made several files at once. Only the last one could be downloaded."))
    press("Dismiss")
    await pause(10.5)
    js("blob('lost.txt', true); blob('last.txt', true)")
    await says("This page wants to download last.txt")
    press("Don’t download")
    preview!.touched()
    js("link('/here'); link('/app.apk')")
    await says("moved (2).apk saved")
    press("Dismiss")
    precondition(strip == nil && partials.isEmpty)
    precondition(!kept.contains("lost.txt") && !kept.contains("last (2).txt"), "Kept \(kept)")
    await pause(10.5)
    print("ok: what WebKit drops leaves nothing stuck, and the computer's file is asked for again")

    // Three wait at most, and a no is for all of them.
    js("blob('many1.txt', true)")
    await says("This page wants to download many1.txt")
    js("for (const n of [2, 3, 4, 5]) setTimeout(() => blob('many' + n + '.txt', true), n * 1500)")
    await until("The notice") {
      screen.contains("This page wants to download too many files at once. Some were skipped.")
    }
    press("Download")
    await says("This page wants to download many2.txt", "many1.txt is saved")
    press("Don’t download")
    await pause(1)
    precondition(strip == nil && partials.isEmpty)
    precondition(kept.filter { $0.hasPrefix("many") } == ["many1.txt"], "Kept \(kept)")
    print("ok: three wait, and a no drops them")

    // A failure doesn't lose what waits behind it.
    js("link('/missing.apk')")
    await says("This page wants to download missing.apk")
    js("blob('behind.txt', true)")
    await pause(1)
    press("Download")
    await says("Couldn’t download missing.apk", "The computer doesn’t have this file.")
    press("Dismiss")
    await says("This page wants to download behind.txt")
    press("Download")
    await says("behind.txt saved")
    print("ok: a dismissed failure moves on to the next")

    // Closing asks; keeping it finishes the file.
    tap("slow")
    await says("Downloading slow.apk", " MB of 69 MB")
    press("Close preview")
    await until("The question") { preview?.presentedViewController is UIAlertController }
    let alert = preview!.presentedViewController as! UIAlertController
    precondition(alert.title == "Stop this download?"
      && alert.message == "slow.apk is still downloading. Closing the preview stops it."
      && alert.actions.map(\.title) == ["Keep downloading", "Close and stop"])
    await shot("closing")
    // It ends while the question is up, which leaves nothing to ask.
    await says("slow.apk saved", limit: 60)
    await until("The question going away") { preview?.presentedViewController == nil }
    precondition(answer == nil)
    let digest = SHA256.hash(data: saved("slow.apk")!).map { String(format: "%02x", $0) }.joined()
    precondition(digest == environment["PREVIEW_SHA"], "slow.apk has the wrong bytes")
    print("ok: 69.3 MB saved, checksum matches")
    await shot("saved")

    press("Open")
    await until("The share sheet") { preview?.presentedViewController is UIActivityViewController }
    await shot("share")
    preview!.dismiss(animated: false)
    await pause(0.5)
    tap("named")
    await says("Notes from today (2).txt saved")
    press("Open")
    await until("Quick Look") { preview?.presentedViewController != nil }
    await shot("look")

    // Closed from outside with something over it, and with a download running.
    weak var closed: PreviewController?
    closed = preview
    previews.close()
    await until("Closing under Quick Look") { answer != nil && window?.rootViewController?.presentedViewController == nil }
    print("ok: closes with an opened file over it")
    for question in [false, true] {
      await show()
      tap("slow")
      await says("Downloading slow.apk", " MB of 69 MB")
      if question {
        press("Submit answers")
        await until("The question") { preview?.presentedViewController is UIAlertController }
        await pause(0.6)
      }
      previews.close()
      await until("Closing") { answer != nil && window?.rootViewController?.presentedViewController == nil }
      precondition(answer?["submitted"] as? Bool == false, "Answers were submitted without a yes")
      await pause(1)
      precondition(partials.isEmpty && !kept.contains("slow (2).apk"), "Closing left \(partials)")
    }
    await show()
    tap("slow")
    previews.close()
    await until("Closing at once") { answer != nil }
    await pause(1)
    precondition(partials.isEmpty)
    precondition(UIApplication.shared.isIdleTimerDisabled == false)
    print("ok: closing stops a download and removes what it had")

    await until("Letting go of a closed preview") { closed == nil }

    await connection()
    await strays()

    if let hold = environment["PREVIEW_HOLD"].flatMap(Double.init) {
      await show()
      await pause(10.5)
      js("inside('/attached')")
      await says("This page wants to download Report 1.bin")
      await pause(hold)
      press("Download")
      await says("Report 1 (6).bin saved")
      precondition(saved("Report 1 (6).bin") == bytes(300_000))
      print("ok: a question answered after \(hold) seconds still saves the file")
    }
  }

  private func read(_ script: String) async -> String {
    "\((try? await web.evaluateJavaScript(script)) ?? "nothing")"
  }

  private func shows(_ text: String) async {
    await until("“\(text)”") { screen.contains(text) }
  }

  private func server(_ up: Bool) async {
    _ = try! await URLSession.shared.data(from: URL(string: "http://127.0.0.1:\(port)/\(up ? "up" : "down")")!)
  }

  /// A page that loaded stays through anything; one that didn't loads again.
  private func connection() async {
    await show()
    js("window.turns = 0; setInterval(() => turns++, 50)")
    let place = web.convert(web.bounds, to: nil)
    previews.link(newId(), "server_stopped")
    previews.link(shown, "reconnecting")
    await pause(0.5)
    precondition(screen.contains("Private preview"), "A short break was announced")
    previews.link(shown, "open")
    await pause(1.6)
    precondition(screen.contains("Private preview"), "A break already over was announced")
    previews.link(shown, "reconnecting")
    await shows("Reconnecting…")
    precondition(web.convert(web.bounds, to: nil) == place, "The page moved")
    await shot("reconnecting")
    previews.link(shown, "server_stopped")
    precondition(screen.contains("Server stopped"))
    await shot("stopped")
    let before = Int(await read("turns")) ?? 0
    previews.link(shown, "open")
    precondition(screen.contains("Private preview"))
    await pause(1)
    let after = Int(await read("turns")) ?? 0
    precondition(before > 20 && after > before, "The page was loaded again: \(before), then \(after)")
    print("ok: a page keeps running through a lost connection and a stopped server")

    for (path, said) in [
      ("/later", "The computer could not open this preview."),
      ("/dropped", "The preview connection was lost. Close and open it again."),
    ] {
      await server(false)
      js("location = '\(path)'")
      await shows(said)
      previews.link(shown, "reconnecting")
      await shows("The phone lost the computer. This page loads when it’s back.")
      if path == "/later" { await shot("unloaded") }
      previews.link(shown, "server_stopped")
      await shows("This page’s server has stopped. Close the preview and tap Open to start it again.")
      await server(true)
      previews.link(shown, "open")
      await until("Loading \(path) again") { web.url?.path == path && !web.isLoading && screen.contains("Private preview") }
      let body = await read("document.body.innerText")
      precondition(body == "Back again", "\(path) shows \(body)")
      precondition(!screen.contains { $0.contains("server has stopped") })
    }
    // A form is never sent twice, so nothing promises that.
    previews.link(shown, "reconnecting")
    js("const f = document.createElement('form'); f.method = 'post'; f.action = '/later'; document.body.append(f); f.submit()")
    await shows("The phone lost the computer. Close the preview and open it again.")
    await until("The form's answer") { !web.isLoading }
    previews.link(shown, "open")
    await pause(1)
    js("fetch('/sent', { method: 'POST' }).then(r => r.text()).then(t => window.sent = t)")
    await pause(1)
    let sent = await read("window.sent")
    precondition(sent == "1", "The form was sent \(sent) times")
    js("location = '/broken'")
    await until("The page's own error") { web.url?.path == "/broken" && !web.isLoading }
    js("window.same = 'same'")
    previews.link(shown, "reconnecting")
    previews.link(shown, "open")
    await pause(1)
    let same = await read("window.same")
    precondition(same == "same", "The page's own error was loaded again")
    precondition(!screen.contains("The computer could not open this preview."))
    previews.close()
    await gone("Closing")
    print("ok: a page that didn't load loads once it can, and the page's own errors are left alone")
  }

  private func gone(_ what: String) async {
    await until(what) { answer != nil && window?.rootViewController?.presentedViewController == nil }
  }

  /// Close beside a game asks for a second tap.
  private func strays() async {
    let again = "Tap Close again to close the preview."
    await show()
    let place = web.convert(web.bounds, to: nil)
    preview!.played()
    press("Close preview")
    precondition(screen.contains(again) && web.convert(web.bounds, to: nil) == place)
    await shot("again")
    await pause(1)
    precondition(answer == nil && !screen.contains(again), "Close closed it, or its question stayed")
    preview!.played()
    press("Close preview")
    precondition(screen.contains(again), "A later stray Close wasn't caught")
    preview!.played()
    press("Close preview")
    await gone("The second Close")

    await show()
    preview!.played()
    await pause(0.8)
    press("Close preview")
    await gone("Close once play has paused")

    await show()
    tap("slow")
    await says("Downloading slow.apk", " MB of 69 MB")
    preview!.played()
    press("Close preview")
    await until("The question") { preview?.presentedViewController is UIAlertController }
    precondition(!screen.contains(again))
    previews.close()
    await gone("Closing")
    print("ok: a stray Close asks for a second tap, and a download has its own question")
  }

  private func names() {
    let long = String(repeating: "é", count: 300) + ".apk"
    for (raw, expected) in [
      ("a/b\\c.txt", "c.txt"), ("..", "download"), ("  .. .env ", "env"), ("\u{202E}cod.exe", "cod.exe"),
      ("tab\there\u{0}.txt", "tabhere.txt"), ("", "download"), ("👩‍👩‍👧.png", "👩‍👩‍👧.png"),
      ("../../etc/passwd", "passwd"), ("a:b?.txt. ", "a_b_.txt"),
    ] {
      precondition(Downloads.clean(raw) == expected, "\(raw) became \(Downloads.clean(raw))")
    }
    let short = Downloads.clean(long)
    precondition(short.hasSuffix("é.apk") && short.utf8.count <= 240 && Downloads.valid(short))
    precondition(PreviewDownload.amount(0) == "0 KB" && PreviewDownload.amount(999_999) == "1 MB"
      && PreviewDownload.amount(69_300_000) == "69 MB" && PreviewDownload.amount(1 << 30) == "1.1 GB")
  }
}
#endif
