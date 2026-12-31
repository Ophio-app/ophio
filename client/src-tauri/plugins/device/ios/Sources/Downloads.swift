// SPDX-License-Identifier: Apache-2.0
//
// Files the app saves from the computer. Each is staged in the app's caches
// as it arrives and moves into the app's own folder in Files, which the
// person can open from On My iPhone › Øphio, only once all of it has.

import Foundation

final class Downloads {
  static let maxSize: Int64 = 1 << 30
  private static let maxChunk = 256 * 1024
  private static let maxActive = 4

  private final class Job {
    let name: String
    let size: Int64
    let file: URL
    let handle: FileHandle
    var written: Int64 = 0
    init(name: String, size: Int64, file: URL, handle: FileHandle) {
      self.name = name
      self.size = size
      self.file = file
      self.handle = handle
    }
  }

  private let lock = NSLock()
  private var jobs: [String: Job] = [:]
  private let staging: URL
  private let files = FileManager.default

  init() {
    staging = files.urls(for: .cachesDirectory, in: .userDomainMask)[0]
      .appendingPathComponent("downloads-staging", isDirectory: true)
    // Whatever was staged before the app last ended is incomplete.
    try? files.removeItem(at: staging)
  }

  static func valid(_ name: String) -> Bool {
    !name.trimmingCharacters(in: .whitespaces).isEmpty && name.utf16.count <= 255
      && name != "." && name != ".."
      && !name.unicodeScalars.contains { $0 == "/" || $0 == "\\" || $0.value < 32 || $0.value == 127 }
  }

  /// A name from a web page, made safe to save and to read: its last part only,
  /// without hidden characters or anything that would turn it round or hide it.
  static func clean(_ raw: String) -> String {
    let turning: Set<UInt32> = [0x061C, 0x200B, 0x200E, 0x200F, 0x2028, 0x2029, 0x2060, 0xFEFF]
    var kept = String.UnicodeScalarView()
    kept.append(contentsOf: raw.unicodeScalars.filter {
      $0.properties.generalCategory != .control && !turning.contains($0.value)
        && !(0x202A...0x202E).contains($0.value) && !(0x2066...0x2069).contains($0.value)
    })
    let last = String(kept).split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? ""
    var name = String(last.map { ":*?\"<>|".contains($0) ? "_" : $0 }.drop { $0 == "." || $0.isWhitespace })
    while let end = name.last, end == "." || end.isWhitespace { name.removeLast() }
    // Room for " (2)" within the 255 bytes a name can have.
    if name.utf8.count > 240 {
      let ext = (name as NSString).pathExtension
      let end = ext.isEmpty || ext.utf8.count > 20 ? "" : ".\(ext)"
      name = String(name.dropLast(end.count))
      while name.utf8.count + end.utf8.count > 240 { name.removeLast() }
      name += end
    }
    return name.isEmpty ? "download" : name
  }

  /// Where to stage a file something else writes; nothing is there yet.
  func stage() throws -> URL {
    try lock.sync {
      try files.createDirectory(at: staging, withIntermediateDirectories: true)
      return staging.appendingPathComponent(newId())
    }
  }

  /// Moves a complete staged file into the app's folder, and says where it is.
  func keep(_ file: URL, as name: String) throws -> URL {
    try lock.sync { try place(file, name) }
  }

  func discard(_ file: URL) {
    lock.sync { try? files.removeItem(at: file) }
  }

  func size(of file: URL) -> Int64? {
    ((try? files.attributesOfItem(atPath: file.path))?[.size] as? NSNumber)?.int64Value
  }

  /// Whether the phone has space for `size` more bytes, and a little over.
  func room(for size: Int64) -> Bool {
    let folder = files.urls(for: .documentDirectory, in: .userDomainMask)[0]
    let key = URLResourceKey.volumeAvailableCapacityForImportantUsageKey
    guard let free = try? folder.resourceValues(forKeys: [key]).volumeAvailableCapacityForImportantUsage,
      free > 0
    else { return true }
    return free - max(size, 0) > 8 << 20
  }

  func begin(name: String, mime: String, size: Int64) throws -> String {
    guard Downloads.valid(name), size >= 0, size <= Downloads.maxSize else {
      throw Failure("Invalid download.")
    }
    return try lock.sync {
      guard jobs.count < Downloads.maxActive else { throw Failure("Too many downloads.") }
      try files.createDirectory(at: staging, withIntermediateDirectories: true)
      let id = newId()
      let file = staging.appendingPathComponent(id)
      guard files.createFile(atPath: file.path, contents: nil) else {
        throw Failure("The download could not be staged.")
      }
      do {
        jobs[id] = Job(name: name, size: size, file: file, handle: try FileHandle(forWritingTo: file))
      } catch {
        try? files.removeItem(at: file)
        throw error
      }
      return id
    }
  }

  func write(_ id: String, _ bytes: Data) throws {
    try lock.sync {
      guard let job = jobs[id] else { throw Failure("No such download.") }
      guard bytes.count <= Downloads.maxChunk, job.written + Int64(bytes.count) <= job.size else {
        discard(id)
        throw Failure("The download is larger than it said.")
      }
      do {
        try job.handle.write(contentsOf: bytes)
      } catch {
        discard(id)
        throw error
      }
      job.written += Int64(bytes.count)
    }
  }

  /// Where the person finds it, as the app shows it.
  func finish(_ id: String) throws -> String {
    try lock.sync {
      guard let job = jobs.removeValue(forKey: id) else { throw Failure("No such download.") }
      do {
        guard job.written == job.size else { throw Failure("The download is incomplete.") }
        try job.handle.synchronize()
        try job.handle.close()
        let target = try place(job.file, job.name)
        return "On My iPhone/Øphio/\(target.lastPathComponent)"
      } catch {
        try? job.handle.close()
        try? files.removeItem(at: job.file)
        throw error
      }
    }
  }

  func cancel(_ id: String) throws {
    try lock.sync {
      guard let job = jobs.removeValue(forKey: id) else { return }
      try? job.handle.close()
      if files.fileExists(atPath: job.file.path) { try files.removeItem(at: job.file) }
    }
  }

  /// Called with the lock held.
  private func discard(_ id: String) {
    guard let job = jobs.removeValue(forKey: id) else { return }
    try? job.handle.close()
    try? files.removeItem(at: job.file)
  }

  /// Called with the lock held.
  private func place(_ file: URL, _ name: String) throws -> URL {
    let folder = files.urls(for: .documentDirectory, in: .userDomainMask)[0]
    try files.createDirectory(at: folder, withIntermediateDirectories: true)
    let target = unique(in: folder, name)
    try files.moveItem(at: file, to: target)
    return target
  }

  /// `name`, or "stem (2).ext" and so on when that's taken.
  private func unique(in folder: URL, _ name: String) -> URL {
    let stem = (name as NSString).deletingPathExtension
    let ext = (name as NSString).pathExtension
    var candidate = folder.appendingPathComponent(name)
    var n = 2
    while files.fileExists(atPath: candidate.path) {
      candidate = folder.appendingPathComponent(ext.isEmpty ? "\(stem) (\(n))" : "\(stem) (\(n)).\(ext)")
      n += 1
    }
    return candidate
  }
}
