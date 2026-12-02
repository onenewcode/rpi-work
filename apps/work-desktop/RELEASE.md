## RpiWork v0.1.34

### 聊天与工具

- 模型接口报错或额度不足时，在对应回复下显示错误详情。重新打开会话后仍可查看。
- 支持拖选用户消息、回复正文和代码。同一条回复可以跨段落选中并复制。
- 折叠工具组在工具启动、输出、结束及等待下一次模型回复时保留同一条摘要。

### 本机与协同

- 桌面应用统一使用 RpiWork 名称。旧安装仍能通过原有入口自动更新。
- 本机工作区使用 `rpi`。启用本机协同后，应用准备官方 `rpi-node`，可在局域网发现节点并通过 HTTPS 为 RPI Work App 生成一次性扫码授权。

### 资源与供应商

- 资源目录可浏览、搜索和安装官网 Skills。插件目录提供入口。
- 资源配置按项目分组。新会话会加载项目保存的默认 Package、Skills 和扩展。
- 供应商快速配置读取节点的 `rpi-provider` 目录并合并已有模型。读取失败时显示接口错误详情，支持重试。

### 下载

- 桌面端下载适合系统和架构的 `RpiWork-*` 包。macOS 解压后打开 `RpiWork.app`。Linux 解压后运行 `RpiWork`，需要支持 Vulkan 的图形驱动。Windows 解压后运行 `RpiWork.exe`。
- Android ARM64 下载 `rpi-work-android-arm64.apk`。

[查看完整变更](https://github.com/pi-rust/rpi-work/compare/v0.1.33...v0.1.34)
