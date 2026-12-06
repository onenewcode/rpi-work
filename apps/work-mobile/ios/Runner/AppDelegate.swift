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
    let language = FlutterMethodChannel(
      name: "rpi_work/language",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    language.setMethodCallHandler { call, result in
      let key = "work_language.locale"
      switch call.method {
      case "get":
        result(UserDefaults.standard.string(forKey: key))
      case "set":
        guard let code = call.arguments as? String, ["zh", "en"].contains(code) else {
          result(FlutterError(code: "invalid_language", message: nil, details: nil))
          return
        }
        UserDefaults.standard.set(code, forKey: key)
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    let presentation = FlutterMethodChannel(
      name: "rpi_work/conversation_presentation",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    presentation.setMethodCallHandler { call, result in
      let key = "conversation_presentation.aggregate_activity"
      switch call.method {
      case "getAggregateActivity":
        result(UserDefaults.standard.object(forKey: key) as? Bool ?? true)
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

private final class ReplySpeech: NSObject, AVAudioPlayerDelegate {
  private var pending: (player: AVAudioPlayer, result: FlutterResult)?
  private static let autoReadPreference = "reply_read_aloud.auto_read_enabled"

  func register(with messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "rpi_work/reply_read_aloud", binaryMessenger: messenger)
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self = self else {
        result(false)
        return
      }
      switch call.method {
      case "play":
        self.play(call.arguments, result: result)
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

  private func play(_ arguments: Any?, result: @escaping FlutterResult) {
    guard let audio = (arguments as? FlutterStandardTypedData)?.data,
      !audio.isEmpty, audio.count <= 2 * 1024 * 1024
    else {
      result(FlutterError(code: "invalid_audio", message: nil, details: nil))
      return
    }
    guard UIApplication.shared.applicationState != .background else {
      result(false)
      return
    }
    stop()
    do {
      let player = try AVAudioPlayer(data: audio, fileTypeHint: AVFileType.mp3.rawValue)
      player.delegate = self
      pending = (player, result)
      if !player.play() { finish(player, completed: false, failed: true) }
    } catch {
      result(FlutterError(code: "playback_failed", message: nil, details: nil))
    }
  }

  private func stop() {
    guard let request = pending else { return }
    pending = nil
    request.player.stop()
    request.result(false)
  }

  private func finish(_ player: AVAudioPlayer, completed: Bool, failed: Bool = false) {
    guard let request = pending, request.player === player else { return }
    pending = nil
    if failed {
      request.result(FlutterError(code: "playback_failed", message: nil, details: nil))
    } else {
      request.result(completed)
    }
  }

  func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
    finish(player, completed: flag, failed: !flag)
  }

  func audioPlayerDecodeErrorDidOccur(_ player: AVAudioPlayer, error: Error?) {
    finish(player, completed: false, failed: true)
  }
}
