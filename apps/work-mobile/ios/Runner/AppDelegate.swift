import AVFoundation
import Flutter
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  private let replySpeech = ReplySpeech()

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    replySpeech.register(with: engineBridge.applicationRegistrar.messenger())
    let presentation = FlutterMethodChannel(
      name: "rpi_work/conversation_presentation",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    presentation.setMethodCallHandler { call, result in
      let key = "conversation_presentation.aggregate_activity"
      switch call.method {
      case "getAggregateActivity":
        result(UserDefaults.standard.bool(forKey: key))
      case "setAggregateActivity":
        guard let enabled = call.arguments as? Bool else {
          result(FlutterError(code: "invalid_preference", message: nil, details: nil))
          return
        }
        UserDefaults.standard.set(enabled, forKey: key)
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    let channel = FlutterMethodChannel(
      name: "rpi_work/clipboard_attachments",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    channel.setMethodCallHandler { call, result in
      guard call.method == "read" else {
        result(FlutterMethodNotImplemented)
        return
      }
      do {
        result(try Self.readClipboardAttachments())
      } catch let failure as ClipboardReadError {
        result(FlutterError(code: "clipboard", message: failure.message, details: nil))
      } catch {
        result(FlutterError(code: "clipboard", message: "无法读取剪贴板中的文件。请重新复制后再试。", details: nil))
      }
    }
  }

  private struct ClipboardReadError: Error {
    let message: String
  }

  private static func readClipboardAttachments() throws -> [[String: Any]] {
    let pasteboard = UIPasteboard.general
    let png = "public.png"
    let jpeg = "public.jpeg"
    let fileURL = "public.file-url"
    let types = [png, jpeg, fileURL]
    let itemTypes = pasteboard.types(forItemSet: nil) ?? []
    let indexes = itemTypes.indices.filter { index in
      itemTypes[index].contains(where: types.contains)
    }
    guard indexes.count <= 8 else {
      throw ClipboardReadError(message: "最多可添加 8 个附件。")
    }
    var remaining = 2 * 1024 * 1024 + 32 * 1024
    return try indexes.map { index in
      let itemSet = IndexSet(integer: index)
      let limit = min(1024 * 1024, remaining)
      let name: String
      let data: Data
      if itemTypes[index].contains(fileURL),
        let value = pasteboard.values(forPasteboardType: fileURL, inItemSet: itemSet)?.first,
        let url = (value as? URL) ?? (value as? String).flatMap({ URL(string: $0) }),
        url.isFileURL
      {
        name = url.lastPathComponent
        let opened = url.startAccessingSecurityScopedResource()
        defer { if opened { url.stopAccessingSecurityScopedResource() } }
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        data = try file.read(upToCount: limit + 1) ?? Data()
      } else {
        let imageType = itemTypes[index].contains(png) ? png : jpeg
        guard let bytes = pasteboard.data(forPasteboardType: imageType, inItemSet: itemSet)?.first else {
          throw ClipboardReadError(message: "无法读取剪贴板中的文件。请重新复制后再试。")
        }
        name = imageType == png ? "粘贴图片.png" : "粘贴图片.jpg"
        data = bytes
      }
      guard data.count <= limit else {
        throw ClipboardReadError(message: "单个附件超过 1 MiB，或剪贴板附件总大小超出限制。")
      }
      remaining -= data.count
      return ["name": name, "bytes": FlutterStandardTypedData(bytes: data)]
    }
  }
}

private final class ReplySpeech: NSObject, AVSpeechSynthesizerDelegate {
  private lazy var synthesizer: AVSpeechSynthesizer = {
    let synthesizer = AVSpeechSynthesizer()
    synthesizer.delegate = self
    synthesizer.usesApplicationAudioSession = false
    return synthesizer
  }()

  private var pending: (utterance: AVSpeechUtterance, result: FlutterResult)?
  private static let autoReadPreference = "reply_read_aloud.auto_read_enabled"

  func register(with messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "rpi_work/reply_read_aloud", binaryMessenger: messenger)
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self = self else {
        result(false)
        return
      }
      switch call.method {
      case "speak":
        self.speak(call.arguments, result: result)
      case "stop":
        self.stop()
        result(nil)
      case "getAutoReadEnabled":
        result(UserDefaults.standard.bool(forKey: Self.autoReadPreference))
      case "setAutoReadEnabled":
        guard let arguments = call.arguments as? [String: Any],
          let enabled = arguments["enabled"] as? Bool
        else {
          result(FlutterError(code: "invalid_preference", message: nil, details: nil))
          return
        }
        UserDefaults.standard.set(enabled, forKey: Self.autoReadPreference)
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    NotificationCenter.default.addObserver(
      self, selector: #selector(didEnterBackground(_:)),
      name: UIScene.didEnterBackgroundNotification, object: nil)
  }

  @objc private func didEnterBackground(_ notification: Notification) {
    stop()
  }

  private func speak(_ arguments: Any?, result: @escaping FlutterResult) {
    guard let args = arguments as? [String: String], let text = args["text"],
      !text.isEmpty, text.utf16.count <= 240,
      let language = args["language"], ["zh-CN", "en-US"].contains(language)
    else {
      result(FlutterError(code: "invalid_utterance", message: nil, details: nil))
      return
    }
    guard UIApplication.shared.applicationState != .background else {
      result(false)
      return
    }
    stop()
    let languagePrefix = String(language.prefix(2)) + "-"
    let voice = AVSpeechSynthesisVoice(language: language)
      ?? AVSpeechSynthesisVoice.speechVoices().first { $0.language.hasPrefix(languagePrefix) }
    guard let voice = voice else {
      result(FlutterError(code: "voice_unavailable", message: nil, details: nil))
      return
    }
    let utterance = AVSpeechUtterance(string: text)
    utterance.voice = voice
    pending = (utterance, result)
    synthesizer.speak(utterance)
  }

  private func stop() {
    guard let request = pending else { return }
    pending = nil
    synthesizer.stopSpeaking(at: .immediate)
    request.result(false)
  }

  private func finish(_ utterance: AVSpeechUtterance, completed: Bool) {
    DispatchQueue.main.async { [weak self] in
      guard let self = self, let request = self.pending, request.utterance === utterance else { return }
      self.pending = nil
      request.result(completed)
    }
  }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
    finish(utterance, completed: true)
  }

  func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
    finish(utterance, completed: false)
  }
}
