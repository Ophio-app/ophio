// SPDX-License-Identifier: Apache-2.0
// From ios/ on a Mac: swiftc Sources/LiveBuffers.swift Tests/LiveMediaChecks.swift -o "$TMPDIR/live-checks" && "$TMPDIR/live-checks"
// Synthetic samples only. No simulator, microphone, camera or audio session.

import Foundation

@main
struct LiveMediaChecks {
  static func main() {
    checkVoice()
    checkHistory()
    checkLease()
    print("Live media: voice, snapshots and session expiry passed")
  }

  static func pcm(_ milliseconds: Int, level: Int16 = 0) -> Data {
    Array(repeating: level.littleEndian, count: 16 * milliseconds).withUnsafeBytes { Data($0) }
  }

  static func checkVoice() {
    let mic = LiveInput()
    mic.append(pcm(2000), at: 1)
    mic.append(pcm(800, level: 380), at: 1)
    mic.append(pcm(1000), at: 1)
    precondition(mic.take() == nil, "steady background noise must not submit a turn")
    mic.append(pcm(60, level: 12000), at: 1)
    mic.append(pcm(1000), at: 1)
    precondition(!mic.hearing && mic.take() == nil, "noise and clicks must not submit turns")
    let first = pcm(480, level: -12000)
    // The audio converter need not produce whole 20 ms blocks.
    mic.append(first.prefix(986), at: 2)
    mic.append(first.dropFirst(986), at: 2)
    precondition(mic.hearing && mic.take() == nil)
    mic.append(pcm(260), at: 2)
    mic.append(pcm(300, level: 5000), at: 2)
    mic.append(pcm(1000), at: 3)
    precondition(!mic.hearing)
    mic.append(pcm(600, level: 6000), at: 4)
    mic.append(pcm(1000), at: 4)
    let one = mic.take()!
    precondition(one.range(of: first) != nil && one.range(of: pcm(300, level: 5000)) != nil)
    precondition(one.range(of: pcm(600, level: 6000)) == nil)
    precondition(mic.take()?.range(of: pcm(600, level: 6000)) != nil && mic.take() == nil)

    mic.append(pcm(16000, level: 1400), at: 5)
    precondition(mic.take()?.count == 15 * 32000)
    mic.mute(true, at: 6)
    mic.append(pcm(1400, level: 12000), at: 7)
    mic.mute(false, at: 8)
    mic.append(pcm(400, level: 12000), at: 8.1)
    mic.append(pcm(1000), at: 9)
    precondition(!mic.hearing && mic.take() == nil, "synthesizer and its tail must not become a turn")
    mic.append(pcm(500, level: 1500), at: 10)
    mic.append(pcm(1000), at: 11)
    precondition(mic.take() != nil, "a new human turn after speech must still work")
    mic.append(pcm(500, level: 1500), at: 12)
    mic.append(pcm(1000), at: 13)
    mic.stop()
    mic.append(pcm(500, level: 1500), at: 14)
    mic.append(pcm(1000), at: 15)
    precondition(mic.take() == nil && !mic.hearing, "stop must drop queued and late audio")
  }

  static func checkHistory() {
    var history = LiveHistory()
    for second in 0...40 {
      for source in ["screen", "front"] {
        history.add(source, at: Double(second), width: 20, height: 30, jpeg: Data([UInt8(second)]))
      }
    }
    let both = history.snapshot(at: 40)
    precondition(both.count == 4 && Set(both.map { $0.source }) == ["screen", "front"])
    precondition(both.allSatisfy { $0.ageMs <= 30_000 && $0.width == 20 && $0.height == 30 })
    precondition(both.filter { $0.ageMs == 0 && $0.jpeg == Data([40]).base64EncodedString() }.count == 2)
    history.remove("front")
    history.add("screen", at: 41, width: 961, height: 30, jpeg: Data([0]))
    history.add("screen", at: 41, width: 20, height: 30, jpeg: Data(count: 180 * 1024 + 1))
    let one = history.snapshot(at: 41)
    precondition(one.count == 4 && one.allSatisfy { $0.source == "screen" && $0.ageMs >= 1000 })
    precondition(one.map { $0.ageMs } == one.map { $0.ageMs }.sorted(by: >))
    precondition(history.snapshot(at: 71).isEmpty)
    for second in 71...76 {
      history.add("screen", at: Double(second), width: 20, height: 30, jpeg: Data([1, 2]))
    }
    let same = history.snapshot(at: 76)
    precondition(same.count == 1 && same[0].ageMs == 0, "static views should send only the latest picture")
  }

  static func checkLease() {
    var lease = LiveLease(id: "first", now: 0)
    precondition(!lease.poll("other", at: 3))
    precondition(!lease.valid(at: 4))
    precondition(!lease.poll("first", at: 4.1), "a late poll cannot revive a dead session")
    lease = LiveLease(id: "second", now: 5)
    precondition(lease.poll("second", at: 8.9))
    precondition(lease.valid(at: 12.8) && !lease.valid(at: 13))
  }
}
