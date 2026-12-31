// SPDX-License-Identifier: Apache-2.0
// A foreground-only Live session. All commands, lifecycle changes and final
// delivery run on the main thread. Capture workers cannot send to the client.

import AVFoundation
import Foundation
import Tauri
import UIKit
import WebKit

private struct LiveRequest: Decodable {
  enum Action: String, Decodable { case open, set, poll, snapshot, speak, silence, close }
  let id: String
  let action: Action
  let source: String?
  let enabled: Bool?
  let text: String?
}

private struct LiveStatus: Encodable {
  var active: [String] = []
  var speaking = false
  var hearing = false
  var unavailable: [String: String] = [:]
  var warning: String?
  var utterance: String?
  var frames: [LiveFrame]?
}

final class LiveMedia {
  private static let ended = "Live has ended. Open it again to continue."
  private let microphone: Microphone
  private weak var web: WKWebView?
  private var allowed: () -> Bool = { false }
  private var lease: LiveLease?
  private var timer: Timer?
  private var unavailable: [String: String] = [:]
  private var warning: String?
  private var voice: LiveVoice?
  private var input: LiveInput?
  private var micStarted: TimeInterval = 0
  private var history = LiveHistory()
  private var views: [String: LivePictures] = [:]
  private var starting: [String: Invoke] = [:]
  private var lastFrame: [String: TimeInterval] = [:]
  private var orientation: UIInterfaceOrientation = .unknown
  private struct Permission {
    let token = UUID()
    let source: String
    let invoke: Invoke
    var granted: Bool?
  }
  private var permission: Permission?

  init(_ microphone: Microphone) { self.microphone = microphone }

  func attach(_ web: WKWebView, allowed: @escaping () -> Bool) {
    close()
    self.web = web
    self.allowed = allowed
  }

  private var now: TimeInterval { Double(monotonicNanos()) / 1e9 }
  private var visible: Bool {
    guard allowed(), UIApplication.shared.applicationState == .active,
      let web = web, !web.isHidden, web.alpha > 0, let window = web.window,
      window.isKeyWindow, !window.isHidden, window.alpha > 0 else { return false }
    return window.windowScene?.activationState == .foregroundActive || window.windowScene == nil
  }

  private var usable: Bool { visible && lease?.valid(at: now) == true }

  func run(_ invoke: Invoke) {
    guard let request = try? invoke.parseArgs(LiveRequest.self), !request.id.isEmpty else {
      return invoke.reject("Invalid Live request.")
    }
    if request.action == .close {
      if lease?.id == request.id { close() }
      return invoke.resolve(LiveStatus())
    }
    if request.action == .open {
      guard visible else { return invoke.reject("Open and unlock the app before starting Live.") }
      close()
      open(request.id)
      return invoke.resolve(status())
    }
    guard lease?.id == request.id else { return invoke.reject(Self.ended) }
    // A system permission prompt can take focus and delay JavaScript. Keep
    // polling the empty session, not any previous camera, speaker or mic.
    if request.action == .poll, permission != nil && !usable {
      suspend()
      lease = LiveLease(id: request.id, now: now)
      return invoke.resolve(status())
    }
    if request.action == .set { warning = nil }
    if request.action == .set, let source = request.source, request.enabled == false {
      if !usable { lostFocus() }
      disable(source)
      return invoke.resolve(status())
    }
    guard usable else { close(); return invoke.reject(Self.ended) }
    switch request.action {
    case .poll:
      guard lease?.poll(request.id, at: now) == true else { close(); return invoke.reject(Self.ended) }
      var reply = status()
      reply.utterance = input?.take()?.base64EncodedString()
      invoke.resolve(reply)
    case .snapshot:
      var reply = status()
      reply.frames = history.snapshot(at: now)
      invoke.resolve(reply)
    case .set:
      guard let source = request.source, request.enabled == true,
        ["mic", "phone", "screen", "front", "back"].contains(source)
      else { return invoke.reject("Choose one Live source.") }
      enable(source, invoke)
    case .speak:
      warning = nil
      guard let text = request.text, !text.isEmpty, text.utf8.count <= 4096 else {
        return invoke.reject("This reply can’t be read aloud.")
      }
      do { try voice?.speak(text, input: input, at: now) }
      catch { warning = (error as? Failure)?.message ?? "The iPhone could not read this reply aloud." }
      invoke.resolve(status())
    case .silence:
      voice?.stop()
      invoke.resolve(status())
    case .open, .close: break // handled before checking the lease
    }
  }

  private func open(_ id: String) {
    // ReplayKit's in-app recording is not a tap on other apps' sound. Never
    // start a screen recording just because someone asks for audio.
    unavailable = ["phone": "iPhone doesn’t let Øphio listen to other apps’ sound."]
    for source in ["front", "back"] where LivePictures.device(source) == nil {
      unavailable[source] = "This iPhone has no \(source) camera available."
    }
    voice = LiveVoice(microphone)
    if voice?.available != true { unavailable["voice"] = LiveVoice.unavailable }
    lease = LiveLease(id: id, now: now)
    let timer = Timer(timeInterval: 0.25, repeats: true) { [weak self] _ in self?.tick() }
    self.timer = timer
    RunLoop.main.add(timer, forMode: .common)
  }

  private func status() -> LiveStatus {
    var result = LiveStatus()
    if input != nil { result.active.append("mic") }
    result.active += views.keys.filter { starting[$0] == nil }.sorted()
    result.speaking = voice?.speaking == true
    result.hearing = input?.hearing == true
    result.unavailable = unavailable
    // Keep the explanation visible across 300 ms polls until the next action.
    result.warning = warning
    return result
  }

  private func enable(_ source: String, _ invoke: Invoke) {
    if let reason = unavailable[source] {
      warning = reason
      return invoke.resolve(status())
    }
    guard permission == nil else {
      warning = "Finish the iPhone permission request first."
      return invoke.resolve(status())
    }
    if views[source] != nil || (source == "mic" && input != nil) { return invoke.resolve(status()) }
    let mic = source == "mic"
    let camera = source == "front" || source == "back"
    if (mic && Microphone.permission() == .undetermined) ||
      (camera && AVCaptureDevice.authorizationStatus(for: .video) == .notDetermined) {
      if input != nil || !views.isEmpty {
        suspend()
        warning = "Other inputs stopped for the permission request. Turn them on again if you need them."
      }
      let prompt = Permission(source: source, invoke: invoke)
      permission = prompt
      let token = prompt.token
      let finish: (Bool) -> Void = { [weak self] granted in
        onMain {
          guard let self = self, self.permission?.token == token else { return }
          self.permission?.granted = granted
          self.tick()
        }
      }
      if mic { Microphone.request(finish) }
      else { AVCaptureDevice.requestAccess(for: .video, completionHandler: finish) }
      return
    }
    if (mic && Microphone.permission() != .granted) ||
      (camera && AVCaptureDevice.authorizationStatus(for: .video) != .authorized) {
      return denied(source, invoke)
    }
    if mic {
      voice?.stop()
      let input = LiveInput()
      if let ended = voice?.ended { input.mute(false, at: ended) }
      do {
        try microphone.startLive(input)
        self.input = input
        micStarted = now
      } catch { warning = "The microphone couldn’t start. Finish any other recording and try again." }
      return invoke.resolve(status())
    }
    guard camera || source == "screen", let web = web else { return invoke.reject(Self.ended) }
    if camera { disable(source == "front" ? "back" : "front") }
    let view = LivePictures(source: source) { [weak self] view, picture in self?.received(view, picture) }
    views[source] = view
    starting[source] = invoke
    lastFrame[source] = now
    if camera {
      orientation = web.window?.windowScene?.interfaceOrientation ?? .portrait
      view.startCamera(orientation)
    } else { view.sampleScreen(web, at: now) }
  }

  private func denied(_ source: String, _ invoke: Invoke) {
    let name = source == "mic" ? "Microphone" : "Camera"
    warning = "\(name) access is off. Allow it for Øphio in iPhone Settings."
    unavailable[source] = warning
    invoke.resolve(status())
  }

  private func received(_ view: LivePictures, _ picture: LivePicture?) {
    let source = view.source
    guard views[source] === view else { return }
    guard usable else { return lostFocus() }
    guard let picture = picture else { return failed(source) }
    lastFrame[source] = picture.taken
    history.add(source, at: picture.taken, width: picture.width, height: picture.height, jpeg: picture.bytes)
    starting.removeValue(forKey: source)?.resolve(status())
  }

  private func failed(_ source: String) {
    warning = source == "screen" ? "Øphio couldn’t capture its screen. Sharing stopped."
      : "The \(source) camera stopped. Check whether another app is using it."
    disable(source)
  }

  private func disable(_ source: String) {
    if source == "mic", let input = input {
      voice?.stop()
      microphone.stopLive(input)
      self.input = nil
    }
    views.removeValue(forKey: source)?.stop()
    history.remove(source)
    lastFrame.removeValue(forKey: source)
    starting.removeValue(forKey: source)?.resolve(status())
    if permission?.source == source {
      let pending = permission
      permission = nil
      pending?.invoke.resolve(status())
    }
  }

  private func tick() {
    guard lease != nil else { return }
    if let permission = permission {
      if !usable { suspend() }
      guard let granted = permission.granted, visible else { return }
      self.permission = nil
      // A slow system prompt can outlast a poll. Allow the *empty* session
      // to receive a fresh request, never start recording on the late grant.
      if !usable, let id = lease?.id {
        lease = LiveLease(id: id, now: now)
        if !granted { return denied(permission.source, permission.invoke) }
        warning = "Access granted. Tap again to turn it on."
        return permission.invoke.resolve(status())
      }
      guard granted else { return denied(permission.source, permission.invoke) }
      return enable(permission.source, permission.invoke)
    }
    guard usable, let web = web else { return close() }
    if voice?.failed(at: now) == true { unavailable["voice"] = LiveVoice.unavailable }
    if let input = input, now - (input.lastSample() ?? micStarted) > 3 {
      disable("mic")
      warning = "The microphone stopped. Turn it on to try again."
    }
    history.expire(at: now)
    for (source, last) in lastFrame where now - last > 5 { failed(source) }
    views["screen"]?.sampleScreen(web, at: now)
    if let next = web.window?.windowScene?.interfaceOrientation, next != orientation {
      orientation = next
      (views["front"] ?? views["back"])?.reorient(next)
    }
  }

  func lostFocus() {
    if permission == nil { close() } else { suspend() }
  }

  private func suspend() {
    voice?.stop()
    if let input = input { microphone.stopLive(input) }
    input = nil
    for view in views.values { view.stop() }
    views.removeAll()
    history = LiveHistory()
    lastFrame.removeAll()
    for invoke in starting.values { invoke.reject(Self.ended) }
    starting.removeAll()
  }

  func close() {
    timer?.invalidate()
    timer = nil
    lease = nil
    permission?.invoke.reject(Self.ended)
    permission = nil
    suspend()
    voice = nil
    warning = nil
    unavailable.removeAll()
  }
}
