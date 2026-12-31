// SPDX-License-Identifier: Apache-2.0
//
// A file saved from a private preview. WebKit fetches it with the page's own
// cookies, and hands over files the page made itself, into the app's download
// staging; it reaches the app's folder in Files only once all of it is there.
// One runs at a time, shown in a strip below the page that a page load
// doesn't clear; what else the page made waits, and is asked about. The
// preview's address is never logged or shown.

import QuickLook
import UIKit
import WebKit

final class PreviewDownload: NSObject, WKDownloadDelegate, QLPreviewControllerDataSource {
  private final class Job {
    /// What to call it until the computer has said.
    var name: String?
    /// Where the page has it, which tells WebKit's downloads apart.
    let url: URL?
    /// Fetches the same file again; nil when only the page can.
    let again: URLRequest?
    /// The page made it itself, so no computer sends it.
    let made: Bool
    /// The person started it, or has said yes to it.
    var wanted: Bool
    var download: WKDownload?
    var file: URL?
    /// Where to write it, held back while the person is asked.
    var answer: ((URL?) -> Void)?
    var expected: Int64 = -1
    var size: Int64 = -1
    var broken = false
    /// Why it can't be had, for when the person asks for it.
    var trouble: String?
    /// It waited for another, which ended like this.
    var queued = false
    var after: String?

    init(_ name: String?, _ url: URL?, again: URLRequest?, made: Bool = false, wanted: Bool) {
      self.name = name
      self.url = url
      self.again = again
      self.made = made
      self.wanted = wanted
    }
  }

  let strip: DownloadStrip
  /// Shows a brief notice in the preview.
  var tell: (String) -> Void = { _ in }
  /// A download the person was waiting for ended, whichever way.
  var ended: () -> Void = {}

  private let store: Downloads
  private weak var host: UIViewController?
  private weak var web: WKWebView?
  private let mine: (URL) -> Bool
  private var job: Job?
  /// Files the page offered meanwhile, each to be asked about in turn.
  private var waiting: [Job] = []
  private static let maxWaiting = 3
  /// Agreed to, until WebKit hands over the download itself.
  private var agreed: [Job] = []
  private var saved: URL?
  /// What the strip says was saved, for a question that takes its place.
  private var news: String?
  private var timer: Timer?
  private var wasAwake = false
  private var background = UIBackgroundTaskIdentifier.invalid

  /// `mine` says whether an address is the preview's own.
  init(
    _ store: Downloads, palette: Palette, web: WKWebView, host: UIViewController,
    mine: @escaping (URL) -> Bool
  ) {
    self.store = store
    self.web = web
    self.host = host
    self.mine = mine
    strip = DownloadStrip(palette)
    super.init()
  }

  /// The name of the file being saved, while one is.
  var running: String? {
    guard let job = job, job.wanted else { return nil }
    return job.name ?? "The file"
  }

  // MARK: From the page

  /// Whether to take the file at `request`; true when WebKit should hand it over.
  func take(_ request: URLRequest, named: String? = nil, byPerson: Bool) -> Bool {
    // One tap can make two files, and the page may not make them again. So the
    // next one waits its turn, and is asked about.
    let queued = job.map { $0.wanted ? $0.made : !byPerson } ?? false
    // WebKit hands over only the last of the files a page starts in one go.
    if let earlier = agreed.last {
      DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in self?.missed(earlier) }
    }
    if !queued, let name = running {
      tell("One download at a time. \(name) is still downloading.")
      return false
    }
    let url = request.url
    let web = url?.scheme == "http"
    let name = named ?? (web ? url?.lastPathComponent : nil)
    let job = Job(
      name.flatMap { $0 == "/" || $0.isEmpty ? nil : Downloads.clean($0) }, url,
      // Sending a form a second time is the page's to do, and so is making a
      // file the page may since have let go of.
      again: web && request.httpMethod ?? "GET" == "GET" ? url.map { URLRequest(url: $0) } : nil,
      made: !web, wanted: byPerson && !queued)
    job.after = news
    job.queued = queued || news != nil
    news = nil
    agreed.append(job)
    if queued {
      waiting.append(job)
      return true
    }
    // What the person asks for replaces a question they haven't answered.
    let asked = self.job
    self.job = job
    if let asked = asked { release(asked) }
    if byPerson { start(job) }
    return true
  }

  /// The computer answered the person's download with an error page.
  func refused(_ request: URLRequest, _ response: HTTPURLResponse) {
    guard take(request, named: Self.given(response), byPerson: true), let job = agreed.popLast() else { return }
    job.trouble = Self.reason(status: response.statusCode)
    if job === self.job { go(job) }
  }

  func began(_ download: WKDownload, from url: URL?) {
    guard let index = agreed.lastIndex(where: { $0.url == url }) else { return download.cancel(nil) }
    let job = agreed.remove(at: index)
    // Counted only now, as those before the last may never come.
    if job !== self.job, waiting.filter({ $0.download != nil }).count >= Self.maxWaiting {
      waiting.removeAll { $0 === job }
      tell("This page wants to download too many files at once. Some were skipped.")
    }
    attach(download, to: job)
  }

  /// WebKit dropped `job` for one the page started right after it.
  private func missed(_ job: Job) {
    guard let index = agreed.firstIndex(where: { $0 === job }) else { return }
    agreed.remove(at: index)
    guard job === self.job || waiting.contains(where: { $0 === job }) else { return }
    if let request = job.again, let web = web { return fetch(request, web, job) }
    // Only the page had it, under a name only WebKit knew.
    tell("This page made several files at once. Only the last one could be downloaded.")
    waiting.removeAll { $0 === job }
    guard job === self.job else { return }
    self.job = nil
    settle()
    guard job.wanted, !waiting.isEmpty else {
      next(job.after)
      return ended()
    }
    // The person's tap is for the one that came instead.
    let instead = waiting.removeFirst()
    self.job = instead
    agree(instead)
  }

  private func attach(_ download: WKDownload, to job: Job) {
    // Cancelled before WebKit had started it.
    guard job === self.job || waiting.contains(where: { $0 === job }) else { return download.cancel(nil) }
    job.download = download
    download.delegate = self
  }

  private func job(for download: WKDownload) -> Job? {
    if let job = job, job.download === download { return job }
    return waiting.first { $0.download === download }
  }

  // MARK: The strip

  private func start(_ job: Job) {
    wasAwake = UIApplication.shared.isIdleTimerDisabled
    // Switching away for a moment, or the screen locking, would stop it.
    background = UIApplication.shared.beginBackgroundTask { [weak self] in self?.rest() }
    show(job)
    UIAccessibility.post(
      notification: .announcement, argument: "Downloading \(job.name ?? "the file")")
    let timer = Timer(timeInterval: 0.25, repeats: true) { [weak self] _ in self?.tick() }
    RunLoop.main.add(timer, forMode: .common)
    self.timer = timer
  }

  private func show(_ job: Job) {
    let done = max(job.download?.progress.completedUnitCount ?? 0, 0)
    let detail: String
    if job.file == nil {
      detail = "Starting…"
    } else if job.expected > 0 {
      detail = "\(Self.amount(min(done, job.expected))) of \(Self.amount(job.expected))"
    } else {
      detail = "\(Self.amount(done)) so far"
    }
    strip.show(
      "Downloading \(job.name ?? "the file")", detail,
      progress: job.file != nil && job.expected > 0 ? .part(Double(done) / Double(job.expected)) : .unknown,
      action: ("Cancel", { [weak self] in self?.cancel() }))
  }

  private func tick() {
    guard let job = job, job.wanted else { return }
    UIApplication.shared.isIdleTimerDisabled = true
    if (job.download?.progress.completedUnitCount ?? 0) > Downloads.maxSize {
      return fail(job, Self.tooLarge)
    }
    show(job)
  }

  private func cancel() {
    drop()
    strip.isHidden = true
    ended()
    tell("Download canceled.")
  }

  /// Stops whatever is under way or waiting and leaves nothing of it behind.
  func drop() {
    let dropped = [job].compactMap { $0 } + waiting
    job = nil
    waiting = []
    settle()
    strip.isHidden = true
    dropped.forEach(release)
  }

  /// What the strip shows is done with: on to the next file waiting, or nothing.
  private func next(_ after: String? = nil) {
    guard job == nil, !waiting.isEmpty else { return strip.isHidden = true }
    let job = waiting.removeFirst()
    job.after = after ?? job.after
    self.job = job
    // One WebKit hasn't handed over may never come.
    if job.download == nil { strip.isHidden = true } else { ask(job) }
  }

  private func release(_ job: Job) {
    if let answer = job.answer {
      job.answer = nil
      answer(nil)
    }
    let discard = { [store] in
      if let file = job.file { store.discard(file) }
    }
    discard()
    // WebKit may still be writing until it says it has stopped.
    job.download?.cancel { _ in discard() }
  }

  private func settle() {
    guard let timer = timer else { return }
    timer.invalidate()
    self.timer = nil
    UIApplication.shared.isIdleTimerDisabled = wasAwake
    rest()
  }

  private func rest() {
    guard background != .invalid else { return }
    UIApplication.shared.endBackgroundTask(background)
    background = .invalid
  }

  private func fail(_ job: Job, _ reason: String) {
    self.job = nil
    settle()
    release(job)
    let title = "Couldn’t download \(job.name ?? "the file")"
    var detail = reason
    var action: (String, () -> Void)?
    if let request = job.again {
      action = ("Try again", { [weak self] in self?.retry(request, job.name) })
    } else if reason != Self.gone {
      detail += " The page’s own button starts it again."
    }
    strip.show(title, detail, action: action, close: ("Dismiss", { [weak self] in self?.next() }))
    UIAccessibility.post(notification: .announcement, argument: "\(title). \(detail)")
    ended()
  }

  private func retry(_ request: URLRequest, _ name: String?) {
    guard job == nil, let web = web else { return }
    let job = Job(name, request.url, again: request, wanted: true)
    self.job = job
    start(job)
    fetch(request, web, job)
  }

  private func fetch(_ request: URLRequest, _ web: WKWebView, _ job: Job) {
    // Kept until it starts: one closed in the meantime still has to be stopped.
    web.startDownload(using: request) { download in self.attach(download, to: job) }
  }

  // MARK: WebKit's side

  func download(
    _ download: WKDownload, decideDestinationUsing response: URLResponse, suggestedFilename: String,
    completionHandler: @escaping (URL?) -> Void
  ) {
    guard let job = job(for: download) else { return completionHandler(nil) }
    let http = response as? HTTPURLResponse
    job.name = Self.given(response) ?? Downloads.clean(suggestedFilename)
    // An address that answered with an error has no file, whatever it sent.
    if let status = http?.statusCode, !(200..<300).contains(status) {
      job.trouble = Self.reason(status: status)
    }
    job.expected = response.expectedContentLength
    // A compressed reply's length isn't the file's.
    let encoding = http?.value(forHTTPHeaderField: "Content-Encoding")?.lowercased() ?? "identity"
    if encoding == "identity" { job.size = job.expected } else { job.expected = -1 }
    job.answer = completionHandler
    if job.wanted {
      go(job)
    } else if job === self.job {
      ask(job)
    }
  }

  private func ask(_ job: Job) {
    let title = "This page wants to download \(job.name ?? (job.queued ? "another file" : "a file"))"
    let size = job.expected > 0 && job.trouble == nil ? Self.amount(job.expected) : nil
    strip.show(
      title, job.after ?? size,
      action: ("Download", { [weak self] in self?.agree(job) }),
      close: ("Don’t download", { [weak self] in self?.drop() }))
    UIAccessibility.post(
      notification: .announcement, argument: [title, job.after].compactMap { $0 }.joined(separator: ". "))
  }

  private func agree(_ job: Job) {
    guard job === self.job, !job.wanted else { return }
    job.wanted = true
    // The computer gave up while the question waited, so ask it afresh.
    if job.broken, let request = job.again {
      self.job = nil
      release(job)
      return retry(request, job.name)
    }
    go(job)
  }

  /// Saves a file the person wants, as soon as WebKit asks where to.
  private func go(_ job: Job) {
    if let trouble = job.trouble { return fail(job, trouble) }
    if job.expected > Downloads.maxSize { return fail(job, Self.tooLarge) }
    if !store.room(for: job.expected) { return fail(job, Self.full) }
    if timer == nil { start(job) }
    guard let answer = job.answer else { return }
    guard let file = try? store.stage() else { return fail(job, Self.unsaved) }
    job.file = file
    job.answer = nil
    answer(file)
    show(job)
  }

  func download(
    _ download: WKDownload, willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest request: URLRequest, decisionHandler: @escaping (WKDownload.RedirectPolicy) -> Void
  ) {
    if let url = request.url, mine(url) { return decisionHandler(.allow) }
    // Refusing it also reports a failure, so the real reason goes first.
    if let job = job(for: download) {
      job.trouble = Self.elsewhere
      if job.wanted { fail(job, Self.elsewhere) }
    }
    decisionHandler(.cancel)
  }

  func downloadDidFinish(_ download: WKDownload) {
    guard let job = job, job.download === download, let file = job.file else { return }
    guard let size = store.size(of: file), job.size <= 0 || size == job.size else {
      return fail(job, Self.lost)
    }
    guard size <= Downloads.maxSize else { return fail(job, Self.tooLarge) }
    let target: URL
    do {
      target = try store.keep(file, as: job.name ?? "download")
    } catch {
      return fail(job, store.room(for: 0) ? Self.unsaved : Self.full)
    }
    self.job = nil
    settle()
    saved = target
    let news = "\(target.lastPathComponent) is saved in On My iPhone › Øphio."
    if !waiting.isEmpty {
      next(news)
      return ended()
    }
    self.news = news
    let title = "\(target.lastPathComponent) saved"
    strip.show(
      title, "On My iPhone › Øphio, \(Self.amount(size))",
      action: ("Open", { [weak self] in self?.open() }),
      close: ("Dismiss", { [weak self] in
        self?.news = nil
        self?.strip.isHidden = true
      }))
    UIAccessibility.post(notification: .announcement, argument: "\(title). On My iPhone, Øphio")
    ended()
  }

  func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
    guard let job = job(for: download) else { return }
    let error = error as NSError
    // Only the preview's own rules stop one unasked: they block every other address.
    let blocked = error.domain == NSURLErrorDomain && error.code == NSURLErrorCancelled && job.file == nil
    // Not agreed to yet: a yes starts it again, or says why it can't.
    guard job.wanted else {
      if job.again == nil || blocked && job.answer == nil {
        job.trouble = job.trouble ?? (job.made ? Self.gone : blocked ? Self.elsewhere : Self.lost)
      }
      job.broken = true
      if job.answer == nil, job === self.job { ask(job) }
      return
    }
    // The range Foundation keeps for files it couldn't create, write or move.
    let writing = error.domain == NSURLErrorDomain && (-3007 ... -3000).contains(error.code)
    if job.made && job.file == nil {
      fail(job, Self.gone)
    } else if blocked {
      fail(job, Self.elsewhere)
    } else if error.domain == NSPOSIXErrorDomain && error.code == ENOSPC || !store.room(for: 0) {
      fail(job, Self.full)
    } else if writing || error.domain == NSCocoaErrorDomain {
      fail(job, Self.unsaved)
    } else if job.made {
      fail(job, Self.gone)
    } else if error.domain == NSURLErrorDomain && error.code == NSURLErrorTimedOut {
      fail(job, "The computer stopped sending it. Check your connection, then try again.")
    } else if error.domain == NSURLErrorDomain && error.code == NSURLErrorHTTPTooManyRedirects {
      fail(job, "The page’s server kept sending the phone somewhere else.")
    } else {
      fail(job, Self.lost)
    }
  }

  // MARK: Opening it

  private func open() {
    guard let file = saved, let host = host else { return }
    guard FileManager.default.fileExists(atPath: file.path) else {
      return tell("This file is no longer on this phone.")
    }
    if QLPreviewController.canPreview(file as NSURL) {
      let look = QLPreviewController()
      look.dataSource = self
      look.overrideUserInterfaceStyle = host.overrideUserInterfaceStyle
      return host.present(look, animated: true)
    }
    let sheet = UIActivityViewController(activityItems: [file], applicationActivities: nil)
    sheet.overrideUserInterfaceStyle = host.overrideUserInterfaceStyle
    sheet.popoverPresentationController?.sourceView = strip
    sheet.popoverPresentationController?.sourceRect = strip.bounds
    host.present(sheet, animated: true)
  }

  func numberOfPreviewItems(in controller: QLPreviewController) -> Int { saved == nil ? 0 : 1 }

  func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> QLPreviewItem {
    (saved ?? URL(fileURLWithPath: "/")) as NSURL
  }

  // MARK: Words

  private static let lost = "The connection to the computer was lost. Check it, then try again."
  private static let full = "There isn’t enough free space on this phone. Free some, then try again."
  private static let unsaved = "This phone couldn’t save it. Try again."
  private static let tooLarge = "It’s larger than 1 GB, the most this app can save."
  private static let elsewhere = "It isn’t part of this preview, so it can’t be saved from here."
  private static let gone = "The page no longer has this file. Make it again on the page, then download it."

  private static func reason(status: Int) -> String {
    switch status {
    case 404, 410: return "The computer doesn’t have this file."
    case 401, 403:
      return "The computer refused to send it. Close the preview, open it again and try once more."
    case 502, 503, 504:
      return "The computer couldn’t send it. Check that the page still works, then try again."
    default: return "The page’s server answered with an error (\(status))."
    }
  }

  /// The name the server itself gives; it wins over the link's.
  private static func given(_ response: URLResponse) -> String? {
    guard let header = (response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition"),
      header.range(of: "filename", options: .caseInsensitive) != nil
    else { return nil }
    return response.suggestedFilename.map(Downloads.clean)
  }

  /// "340 KB", "69 MB", "1.1 GB".
  static func amount(_ bytes: Int64) -> String {
    let kilobytes = (Double(bytes) / 1000).rounded(.up)
    if kilobytes < 1000 { return "\(Int(kilobytes)) KB" }
    let megabytes = (Double(bytes) / 1_000_000).rounded()
    if megabytes < 1000 { return "\(Int(megabytes)) MB" }
    return String(format: "%.1f GB", Double(bytes) / 1_000_000_000)
  }
}

/// What a download is doing, below the page.
final class DownloadStrip: UIView {
  enum Progress {
    case part(Double)
    case unknown
  }

  private let words = UIView()
  private let title = UILabel()
  private let detail = UILabel()
  private let row = UIStackView()
  private let action = UIButton(type: .system)
  private let close = UIButton(type: .system)
  private let bar: DownloadBar
  private var act: () -> Void = {}
  private var shut: () -> Void = {}

  init(_ palette: Palette) {
    bar = DownloadBar(palette)
    super.init(frame: .zero)
    backgroundColor = palette.surface
    isHidden = true
    title.font = UIFontMetrics(forTextStyle: .subheadline)
      .scaledFont(for: .systemFont(ofSize: 15, weight: .semibold))
    title.textColor = palette.ink
    title.numberOfLines = 2
    // Both the start and the extension of a long name stay in view.
    title.lineBreakMode = .byTruncatingMiddle
    detail.font = .preferredFont(forTextStyle: .footnote)
    detail.textColor = palette.ink.withAlphaComponent(0.7)
    detail.numberOfLines = 0
    for label in [title, detail] { label.adjustsFontForContentSizeCategory = true }
    let text = UIStackView(arrangedSubviews: [title, detail])
    text.axis = .vertical
    text.spacing = 2
    text.translatesAutoresizingMaskIntoConstraints = false
    words.addSubview(text)
    words.isAccessibilityElement = true
    var style = UIButton.Configuration.plain()
    style.baseForegroundColor = palette.accent
    style.contentInsets = NSDirectionalEdgeInsets(top: 8, leading: 12, bottom: 8, trailing: 12)
    action.configuration = style
    action.addAction(UIAction { [weak self] _ in self?.act() }, for: .primaryActionTriggered)
    close.setImage(UIImage(systemName: "xmark"), for: .normal)
    close.tintColor = palette.ink
    close.addAction(UIAction { [weak self] _ in self?.shut() }, for: .primaryActionTriggered)
    for button in [action, close] {
      button.setContentHuggingPriority(.required, for: .horizontal)
      button.setContentCompressionResistancePriority(.required, for: .horizontal)
    }
    let buttons = UIStackView(arrangedSubviews: [action, close])
    row.addArrangedSubview(words)
    row.addArrangedSubview(buttons)
    row.spacing = 4
    let edge = UIView()
    edge.backgroundColor = palette.line
    for piece in [row, edge, bar] as [UIView] {
      piece.translatesAutoresizingMaskIntoConstraints = false
      addSubview(piece)
    }
    NSLayoutConstraint.activate([
      text.topAnchor.constraint(equalTo: words.topAnchor),
      text.bottomAnchor.constraint(equalTo: words.bottomAnchor),
      text.leadingAnchor.constraint(equalTo: words.leadingAnchor),
      text.trailingAnchor.constraint(equalTo: words.trailingAnchor),
      row.topAnchor.constraint(equalTo: topAnchor, constant: 10),
      row.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
      row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 16),
      row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
      action.heightAnchor.constraint(greaterThanOrEqualToConstant: 48),
      close.widthAnchor.constraint(equalToConstant: 48),
      close.heightAnchor.constraint(greaterThanOrEqualToConstant: 48),
      edge.leadingAnchor.constraint(equalTo: leadingAnchor),
      edge.trailingAnchor.constraint(equalTo: trailingAnchor),
      edge.topAnchor.constraint(equalTo: topAnchor),
      edge.heightAnchor.constraint(equalToConstant: 1 / max(UIScreen.main.scale, 1)),
      bar.leadingAnchor.constraint(equalTo: leadingAnchor),
      bar.trailingAnchor.constraint(equalTo: trailingAnchor),
      bar.topAnchor.constraint(equalTo: topAnchor),
      bar.heightAnchor.constraint(equalToConstant: 3),
    ])
    arrange()
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

  override func traitCollectionDidChange(_ previous: UITraitCollection?) {
    super.traitCollectionDidChange(previous)
    arrange()
  }

  /// At the largest text sizes the buttons go under the words.
  private func arrange() {
    let large = traitCollection.preferredContentSizeCategory.isAccessibilityCategory
    row.axis = large ? .vertical : .horizontal
    row.alignment = large ? .leading : .center
    title.numberOfLines = large ? 0 : 2
  }

  func show(
    _ words: String, _ more: String?, progress: Progress? = nil,
    action: (label: String, run: () -> Void)?, close: (label: String, run: () -> Void)? = nil
  ) {
    title.text = words
    detail.text = more
    detail.isHidden = more == nil
    self.words.accessibilityLabel = [words, more].compactMap { $0 }.joined(separator: ", ")
    self.words.accessibilityTraits = progress == nil ? .staticText : [.staticText, .updatesFrequently]
    if self.action.configuration?.title != action?.label { self.action.configuration?.title = action?.label }
    self.action.isHidden = action == nil
    act = action?.run ?? {}
    self.close.accessibilityLabel = close?.label
    self.close.isHidden = close == nil
    shut = close?.run ?? {}
    bar.progress = progress
    isHidden = false
  }
}

/// A thin bar: as full as the file is, or a piece passing by while its size isn't known.
private final class DownloadBar: UIView {
  private let fill = CALayer()

  var progress: DownloadStrip.Progress? {
    didSet {
      isHidden = progress == nil
      setNeedsLayout()
    }
  }

  init(_ palette: Palette) {
    super.init(frame: .zero)
    backgroundColor = palette.line
    clipsToBounds = true
    isHidden = true
    fill.backgroundColor = palette.accent.cgColor
    fill.anchorPoint = .zero
    layer.addSublayer(fill)
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

  override func layoutSubviews() {
    super.layoutSubviews()
    let width = bounds.width
    var part = 0.0
    var passing = false
    switch progress {
    case .part(let done): part = min(max(done, 0), 1)
    case .unknown: passing = true
    case nil: break
    }
    // The size changes at once: a tick is short, and a late bar would mislead.
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    fill.bounds = CGRect(x: 0, y: 0, width: width * (passing ? 0.3 : part), height: bounds.height)
    fill.position = .zero
    CATransaction.commit()
    guard passing, !UIAccessibility.isReduceMotionEnabled else { return fill.removeAllAnimations() }
    // Also put back after the app was away, which drops animations.
    guard fill.animation(forKey: "passing") == nil, width > 0 else { return }
    let pass = CABasicAnimation(keyPath: "position.x")
    pass.fromValue = -width * 0.3
    pass.toValue = width
    pass.duration = 1.4
    pass.repeatCount = .infinity
    fill.add(pass, forKey: "passing")
  }
}
