// SPDX-License-Identifier: Apache-2.0
// One sampler per enabled view. Never take the display, another app, a
// presentation over the web view, or microphone audio from a camera session.

import AVFoundation
import CoreImage
import UIKit
import WebKit

struct LivePicture {
  let taken: TimeInterval
  let width: Int
  let height: Int
  let bytes: Data

  static func encode(_ image: UIImage, taken: TimeInterval) -> LivePicture? {
    let side = max(image.size.width, image.size.height)
    guard side > 0 else { return nil }
    let format = UIGraphicsImageRendererFormat()
    format.opaque = true
    format.scale = 1
    format.preferredRange = .standard
    for limit: CGFloat in [960, 720, 480] {
      let ratio = min(image.scale, limit / side)
      let size = CGSize(width: max(1, floor(image.size.width * ratio)),
        height: max(1, floor(image.size.height * ratio)))
      let picture = UIGraphicsImageRenderer(size: size, format: format).image { _ in
        image.draw(in: CGRect(origin: .zero, size: size))
      }
      for quality: CGFloat in [0.78, 0.55, 0.35] {
        if let data = picture.jpegData(compressionQuality: quality), data.count <= 180 * 1024 {
          return LivePicture(taken: taken, width: Int(size.width), height: Int(size.height), bytes: data)
        }
      }
    }
    return nil
  }
}

final class LivePictures: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
  let source: String
  private let send: (LivePictures, LivePicture?) -> Void
  // Serialize camera switches, including a stop requested during startup.
  private static let cameras = DispatchQueue(label: "app.ophio.live.camera")
  private let camera: AVCaptureSession?
  private var observers: [NSObjectProtocol] = []
  private let lock = NSLock()
  private var stopped = false
  private var nextFrame: TimeInterval = 0
  private lazy var context = CIContext(options: [.cacheIntermediates: false])

  init(source: String, send: @escaping (LivePictures, LivePicture?) -> Void) {
    self.source = source
    self.send = send
    camera = source == "screen" ? nil : AVCaptureSession()
  }

  deinit { stop() }

  func stop() {
    let first = lock.sync { () -> Bool in
      defer { stopped = true }
      return !stopped
    }
    guard first else { return }
    observers.forEach { NotificationCenter.default.removeObserver($0) }
    if let camera = camera {
      Self.cameras.async { camera.stopRunning() }
    }
  }

  private var ended: Bool { lock.sync { stopped } }

  private func finish(_ picture: LivePicture?) {
    onMain { [weak self] in
      guard let self = self, !self.ended else { return }
      self.send(self, picture)
    }
  }

  /// Called only while the app is active and the original web view is visible.
  func sampleScreen(_ web: WKWebView, at now: TimeInterval) {
    guard camera == nil, now >= nextFrame, !ended else { return }
    guard web.bounds.width > 0, web.bounds.height > 0 else { return finish(nil) }
    nextFrame = now + 2
    let config = WKSnapshotConfiguration()
    config.rect = web.bounds
    config.snapshotWidth = NSNumber(value: Double(min(web.bounds.width, 960 / web.contentScaleFactor)))
    web.takeSnapshot(with: config) { [weak self] image, _ in
      guard let self = self, !self.ended else { return }
      guard let image = image else { return self.finish(nil) }
      DispatchQueue.global(qos: .userInitiated).async {
        if !self.ended { self.finish(LivePicture.encode(image, taken: now)) }
      }
    }
  }

  static func device(_ source: String) -> AVCaptureDevice? {
    AVCaptureDevice.default(.builtInWideAngleCamera, for: .video,
      position: source == "front" ? .front : .back)
  }

  func startCamera(_ orientation: UIInterfaceOrientation) {
    guard let camera = camera else { return }
    for event in [Notification.Name.AVCaptureSessionRuntimeError, .AVCaptureSessionWasInterrupted] {
      observers.append(NotificationCenter.default.addObserver(forName: event, object: camera, queue: .main) {
        [weak self] _ in self?.finish(nil)
      })
    }
    Self.cameras.async { [weak self] in
      guard let self = self, !self.ended else { return }
      guard let device = Self.device(self.source), let input = try? AVCaptureDeviceInput(device: device),
        camera.canAddInput(input) else { return self.finish(nil) }
      camera.automaticallyConfiguresApplicationAudioSession = false
      camera.addInput(input)
      if camera.canSetSessionPreset(.hd1280x720) { camera.sessionPreset = .hd1280x720 }
      let output = AVCaptureVideoDataOutput()
      output.alwaysDiscardsLateVideoFrames = true
      output.setSampleBufferDelegate(self, queue: Self.cameras)
      guard camera.canAddOutput(output) else { return self.finish(nil) }
      camera.addOutput(output)
      self.rotate(orientation)
      guard !self.ended else { return }
      camera.startRunning()
      if !camera.isRunning { self.finish(nil) }
    }
  }

  func reorient(_ orientation: UIInterfaceOrientation) {
    Self.cameras.async { [weak self] in self?.rotate(orientation) }
  }

  private func rotate(_ orientation: UIInterfaceOrientation) {
    guard !ended, let connection = camera?.outputs.first?.connection(with: .video) else { return }
    if #available(iOS 17, *) {
      let angle: CGFloat
      switch orientation {
      case .landscapeLeft: angle = source == "front" ? 0 : 180
      case .landscapeRight: angle = source == "front" ? 180 : 0
      case .portraitUpsideDown: angle = 270
      default: angle = 90
      }
      if connection.isVideoRotationAngleSupported(angle) { connection.videoRotationAngle = angle }
    } else if connection.isVideoOrientationSupported {
      switch orientation {
      case .landscapeLeft: connection.videoOrientation = .landscapeLeft
      case .landscapeRight: connection.videoOrientation = .landscapeRight
      case .portraitUpsideDown: connection.videoOrientation = .portraitUpsideDown
      default: connection.videoOrientation = .portrait
      }
    }
  }

  func captureOutput(
    _ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection
  ) {
    let now = Double(monotonicNanos()) / 1e9
    guard now >= nextFrame, !ended, let pixels = CMSampleBufferGetImageBuffer(sample) else { return }
    nextFrame = now + 2
    let image = CIImage(cvPixelBuffer: pixels)
    guard let frame = context.createCGImage(image, from: image.extent) else { return finish(nil) }
    finish(LivePicture.encode(UIImage(cgImage: frame), taken: now))
  }
}
