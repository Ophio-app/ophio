// SPDX-License-Identifier: Apache-2.0
// Monotonic seconds throughout. No files, wall clock timestamps or account data.

import Foundation

struct LiveLease {
  let id: String
  private var deadline: TimeInterval

  init(id: String, now: TimeInterval) {
    self.id = id
    deadline = now + 4
  }

  func valid(at now: TimeInterval) -> Bool { now < deadline }

  mutating func poll(_ id: String, at now: TimeInterval) -> Bool {
    guard id == self.id, valid(at: now) else { return false }
    deadline = now + 4
    return true
  }
}

/// Feed from the existing mono 16 kHz, little-endian microphone tap, not a
/// second recorder. The audio thread and main-thread poll share this buffer.
final class LiveInput {
  private let lock = NSLock()
  private static let block = 320 * 2 // 20 ms
  private var pending = Data()
  private var segment = Data()
  private var noise = 100.0
  private var onset = 0
  private var voiced = 0
  private var quiet = 0
  private var ready: [Data] = []
  private var mutedUntil: TimeInterval = 0
  private var stopped = false
  private var lastInput: TimeInterval?

  var hearing: Bool {
    lock.lock()
    defer { lock.unlock() }
    return voiced >= 3 && quiet < 12
  }

  func lastSample() -> TimeInterval? {
    lock.lock()
    defer { lock.unlock() }
    return lastInput
  }

  func take() -> Data? {
    lock.lock()
    defer { lock.unlock() }
    return ready.isEmpty ? nil : ready.removeFirst()
  }

  func stop() {
    lock.lock()
    stopped = true
    ready.removeAll()
    reset()
    lock.unlock()
  }

  func mute(_ on: Bool, at now: TimeInterval) {
    lock.lock()
    // Never let an in-progress turn span a spoken reply. Include one tap's
    // latency and room echo after the synthesizer has finished or been cut off.
    mutedUntil = on ? .infinity : now + 0.45
    reset()
    lock.unlock()
  }

  private func reset() {
    pending = Data()
    segment = Data()
    onset = 0
    voiced = 0
    quiet = 0
  }

  func append(_ bytes: Data, at now: TimeInterval) {
    lock.lock()
    defer { lock.unlock() }
    guard !stopped else { return }
    lastInput = now
    guard now >= mutedUntil else { return }
    pending.append(bytes)
    while pending.count >= Self.block {
      let block = pending.prefix(Self.block)
      let level = block.withUnsafeBytes { raw -> Double in
        var energy = 0.0
        for offset in stride(from: 0, to: raw.count, by: 2) {
          let sample = Double(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: offset, as: Int16.self)))
          energy += sample * sample
        }
        return (energy / 320).squareRoot()
      }
      segment.append(block)
      pending.removeFirst(Self.block)
      // Match Android: adapt to the room before speech starts. Require an
      // 80 ms onset, then use a lower threshold to avoid cutting soft words.
      let start = max(440, noise * 3)
      if voiced == 0 {
        if segment.count > 12 * Self.block { segment = Data(segment.suffix(12 * Self.block)) }
        if level < start {
          noise = min(600, max(50, noise * 0.96 + level * 0.04))
          onset = 0
        } else {
          onset += 1
          if onset >= 4 { voiced = onset }
        }
      } else if level >= start * 0.6 {
        voiced += 1
        quiet = 0
      } else {
        quiet += 1
      }
      if quiet >= 32 || segment.count >= 15 * 32_000 {
        if voiced >= 10 {
          if ready.count == 2 { ready.removeFirst() }
          ready.append(segment)
        }
        segment = Data()
        onset = 0
        voiced = 0
        quiet = 0
      }
    }
    // Compact a slice after every tap so it cannot retain old audio.
    pending = Data(pending)
  }
}

struct LiveFrame: Encodable {
  let source: String
  let ageMs: Int
  let width: Int
  let height: Int
  let jpeg: String
}

struct LiveHistory {
  private struct Sample {
    let source: String
    let taken: TimeInterval
    let width: Int
    let height: Int
    let jpeg: Data
  }

  private var samples: [String: [Sample]] = [:]

  mutating func add(_ source: String, at now: TimeInterval, width: Int, height: Int, jpeg: Data) {
    guard (1...960).contains(width), (1...960).contains(height),
      !jpeg.isEmpty, jpeg.count <= 180 * 1024 else { return }
    let sample = Sample(source: source, taken: now, width: width, height: height, jpeg: jpeg)
    // Don't store or send four copies of a static page. Keep its actual
    // newest capture time, not the first time this picture was seen.
    samples[source]?.removeAll { $0.jpeg == jpeg }
    samples[source, default: []].append(sample)
    if samples[source, default: []].count > 16 { samples[source]?.removeFirst() }
  }

  mutating func remove(_ source: String) { samples.removeValue(forKey: source) }

  mutating func expire(at now: TimeInterval) {
    for source in samples.keys {
      samples[source]?.removeAll { now - $0.taken > 30 }
    }
  }

  mutating func snapshot(at now: TimeInterval) -> [LiveFrame] {
    expire(at: now)
    // Always include each current view. Spend the other slots across the
    // history, in chronological order, rather than four adjacent frames.
    let views = samples.values.filter { !$0.isEmpty }
    var chosen: [Sample] = []
    for view in views {
      let count = min(view.count, 4 / views.count)
      for i in 0..<count {
        let index = count == 1 ? view.count - 1 : i * (view.count - 1) / (count - 1)
        chosen.append(view[index])
      }
    }
    return chosen.sorted { $0.taken < $1.taken }.map {
      LiveFrame(source: $0.source, ageMs: max(0, Int((now - $0.taken) * 1000)), width: $0.width,
        height: $0.height, jpeg: $0.jpeg.base64EncodedString())
    }
  }
}
