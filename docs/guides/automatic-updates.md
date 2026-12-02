# 应用更新

[最新正式版](https://github.com/pi-rust/rpi-work/releases/latest)同时提供 GPUI 桌面包和 Flutter Android APK。桌面和 Android 使用各自的更新入口。

## GPUI 桌面端

桌面版从配置的更新源读取 `gpui-update.json` 与 `gpui-update.json.sig`。客户端用内置公钥验证 Ed25519 签名，检查版本，并按系统和架构验证更新包的大小与 SHA-256。手动下载和自动更新共用签名清单中的 `rpi-work-*` 桌面包。原地更新沿用当前安装的应用包或可执行文件名称。

## Flutter Android

从配对页或「工作台设置 → 应用更新」检查最新版本。客户端验证 APK 的 SHA-256、包名、版本和签名，最后由 Android 系统确认安装。正式 APK 使用仓库固定的签名证书；安装过临时签名版的设备需要先卸载临时版。

## 更新源配置

更新源默认使用 GitHub。要使用 RustFS CDN，在桌面启动环境中设置以下值，或将它们作为同名构建变量传给 Cargo 或 Flutter。GitHub Actions 也读取同名仓库变量。桌面运行时设置优先于构建时设置。

```env
RPI_WORK_UPDATE_METADATA_URL=https://assets.bigfisharc.cn/rpi-work/releases/latest.json
RPI_WORK_UPDATE_RELEASES_URL=https://assets.bigfisharc.cn/rpi-work/releases
```

元数据采用 GitHub Release JSON 结构。下载根地址下按 `download/v<版本>/<文件>` 提供签名清单、桌面包和 APK。桌面的 App 下载二维码使用同一根地址下的 `latest/download/rpi-work-android-arm64.apk`，也可通过 `RPI_WORK_APP_DOWNLOAD_URL` 单独指定。 [CDN 发布流程](ci-builds.md#rustfs-cdn-镜像)

发布、签名和 CI 步骤见[构建与发布指南](ci-builds.md)。[旧版 Dioxus 更新记录](https://github.com/pi-rust/rpi-work/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/docs/guides/automatic-updates.md)保留旧安装包的行为与迁移背景。
