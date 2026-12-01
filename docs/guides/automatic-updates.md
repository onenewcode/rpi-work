# 应用更新

[最新正式版](https://github.com/pi-rust/rpi-work/releases/latest)同时提供 GPUI 桌面包和 Flutter Android APK。桌面和 Android 使用各自的更新入口。

## GPUI 桌面端

桌面版从固定仓库读取 `gpui-update.json` 与 `gpui-update.json.sig`。客户端用内置公钥验证 Ed25519 签名，检查版本，并按系统和架构验证更新包的大小与 SHA-256。`RpiWork.app`、`RpiWork.exe` 和 Linux 的 `RpiWork` 都支持原地更新。使用旧安装名称的客户端也可继续更新，更新后沿用安装时的名称。签名清单同时包含三个平台的 `RpiWork-*` 手动下载包。

## Flutter Android

从配对页或「工作台设置 → 应用更新」检查最新版本。客户端验证 APK 的 SHA-256、包名、版本和签名，最后由 Android 系统确认安装。正式 APK 使用仓库固定的签名证书；安装过临时签名版的设备需要先卸载临时版。

发布、签名和 CI 步骤见[构建与发布指南](ci-builds.md)。[旧版 Dioxus 更新记录](https://github.com/pi-rust/rpi-work/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/docs/guides/automatic-updates.md)保留旧安装包的行为与迁移背景。
