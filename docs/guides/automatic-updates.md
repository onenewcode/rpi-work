# 应用更新

[最新正式版](https://github.com/pi-rust/rpi-work/releases/latest)同时提供 WorkrPi 桌面安装包和 Android APK。桌面和 Android 使用各自的更新入口。

## 桌面端

桌面客户端从配置的更新源读取 `gpui-update.json` 和 `gpui-update.json.sig`，用内置公钥验证 Ed25519 签名，再按系统和架构下载更新包并校验 SHA-256。原地更新沿用当前安装的应用包或可执行文件名称。手动安装时下载与系统和架构匹配的 `WorkrPi-<平台>-<架构>` 桌面包，解压后打开应用。

## Flutter Android

从配对页或「工作台设置 → 应用更新」检查最新版本。客户端验证 APK 的 SHA-256、包名、版本和签名，最后由 Android 系统确认安装。正式 APK 使用仓库固定的签名证书；安装过临时签名版的设备需要先卸载临时版。

## 更新源配置

在桌面「设置 → 下载网络」选择 GitHub 加速源。默认使用 `gh-proxy.org`，也可选 `gh-proxy.com`、直连或自定义 HTTPS 加速地址。自定义服务需要支持在 HTTPS 地址后拼接完整的 GitHub Release 文件 URL。下载加速适用于 WorkrPi、`rpi` 宿主和本机资源库。官方桌面和 `rpi` 安装包会先试 `assets.bigfisharc.cn`。CDN 不可用或文件校验不通过时，按已配置的 GitHub 下载路线重试，再回退到原始发布地址。

代理支持 HTTP、HTTPS、SOCKS5 和 SOCKS5H。保存后，本机新发起的资源安装会通过配置的代理访问资源目录、发布清单和归档。GitHub 加速用于发布归档，安装器会依据发布清单校验归档。选择「直连」会跳过 GitHub 加速，已配置的代理继续生效。扩展、技能包和 Agent Package 的 GitHub 加速需要宿主支持 `RPI_GITHUB_DOWNLOAD_PREFIX`。安装到远程节点时，使用目标节点的网络设置。

原先保存的桌面更新 CDN 仍优先用于桌面应用更新，可在「下载网络」清除。部署者也可在桌面启动环境中设置以下值，或将它们作为同名构建变量传给 Cargo 或 Flutter。GitHub Actions 也读取同名仓库变量。

```env
RPI_WORK_UPDATE_METADATA_URL=https://assets.bigfisharc.cn/rpi-work/releases/latest.json
RPI_WORK_UPDATE_RELEASES_URL=https://assets.bigfisharc.cn/rpi-work/releases
```

`latest.json` 采用 GitHub Release JSON 结构。下载根地址下按 `download/v<版本>/<文件>` 提供签名清单、桌面包和 APK。桌面的 App 下载二维码使用部署者配置的下载根地址下的 `latest/download/rpi-work-android-arm64.apk`，也可通过 `RPI_WORK_APP_DOWNLOAD_URL` 单独指定。 [CDN 发布流程](ci-builds.md#rustfs-cdn-镜像)

发布、签名和 CI 步骤见[构建与发布指南](ci-builds.md)。[旧版 Dioxus 更新记录](https://github.com/pi-rust/rpi-work/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/docs/guides/automatic-updates.md)保留旧安装包的行为与迁移背景。
