// SPDX-License-Identifier: Apache-2.0

import AVFoundation
import Foundation

/// Only installed Apple voices, never a third-party speech provider, a
/// personal voice, a download request or a fallback to an online service.
final class LiveVoice {
  private let synth = AVSpeechSynthesizer()
  private lazy var events = VoiceEvents { [weak self] utterance, started in
    onMain {
      guard let self = self, self.current === utterance else { return }
      if started { self.started = true } else { self.finished(utterance) }
    }
  }
  private let mic: Microphone
  private let voice: AVSpeechSynthesisVoice?
  private var current: AVSpeechUtterance?
  private var input: LiveInput?
  private var started = false
  private var requested: TimeInterval = 0
  private(set) var ended: TimeInterval = 0

  static let unavailable = "No on-device voice is available. Install a voice in iPhone Settings."
  var available: Bool { voice != nil }
  var speaking: Bool { current != nil }

  init(_ mic: Microphone) {
    self.mic = mic
    let language = AVSpeechSynthesisVoice.currentLanguageCode()
    let installed = AVSpeechSynthesisVoice.speechVoices().filter { $0.identifier.hasPrefix("com.apple.") }
    voice = installed.first { $0.language == language }
      ?? installed.first { $0.language.prefix(2) == language.prefix(2) }
      ?? installed.first { $0.language == "en-US" }
    synth.delegate = events
  }

  func speak(_ text: String, input: LiveInput?, at now: TimeInterval) throws {
    guard let voice = voice else { throw Failure(Self.unavailable) }
    stop()
    try mic.beginReply()
    self.input = input
    input?.mute(true, at: now)
    let utterance = AVSpeechUtterance(string: text)
    utterance.voice = voice
    current = utterance
    started = false
    requested = now
    synth.speak(utterance)
  }

  func stop() {
    guard let utterance = current else { return }
    synth.stopSpeaking(at: .immediate)
    finished(utterance)
  }

  // A missing voice can leave the synthesizer idle without a delegate callback.
  func failed(at now: TimeInterval) -> Bool {
    guard speaking, now - requested > 3, !synth.isSpeaking else { return false }
    stop()
    return !started
  }

  private func finished(_ utterance: AVSpeechUtterance) {
    guard current === utterance else { return }
    current = nil
    ended = Double(monotonicNanos()) / 1e9
    input?.mute(false, at: ended)
    input = nil
    mic.endReply()
  }
}

// Only the immutable event adapter is shared with the synthesizer's threads.
private final class VoiceEvents: NSObject, AVSpeechSynthesizerDelegate {
  private let send: @Sendable (AVSpeechUtterance, Bool) -> Void

  init(_ send: @escaping @Sendable (AVSpeechUtterance, Bool) -> Void) { self.send = send }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didStart utterance: AVSpeechUtterance) {
    send(utterance, true)
  }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
    send(utterance, false)
  }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
    send(utterance, false)
  }
}
