## RPI Work v0.1.30

### 桌面和节点

- 左上角显示 RPI 齿轮 Logo 和 `rpi`。本地 macOS 打包默认生成 `rpi-work.app`。远程节点用云朵表示，右下角显示在线绿点或离线红叉。
- 设置页按项目列出会话，可为单个会话配置 Package、Extensions 和 Skills。技能支持整目录导入，保留附属文件和相对路径。
- 输入 `/` 查看当前会话的命令。支持补全已加载的技能，以及运行时提供的扩展与 Package 命令。
- 输入框、代码块和工具输出支持选取并复制部分文字。代码块保留整块复制按钮。
- 新对话可在发送首条消息前选择模型和思考等级。改进宽屏输入区、流式输出响应和草稿保存。
- 修复安装资源时空闲宿主未释放造成的租约冲突，并为仍被占用的资源显示具体原因。

### 下载安装

- Android ARM64 下载 `rpi-work-android-arm64.apk`。
- macOS 下载对应架构的 `rpi-work-macos-*.zip`，解压后打开 `RPI Work.app`。应用使用临时签名。
- Linux 下载对应架构的 `rpi-work-linux-*.tar.gz`，解压后运行 `work-gpui`。构建基于 Ubuntu 24.04，运行需要支持 Vulkan 的图形驱动。
- Windows 下载对应架构的 `rpi-work-windows-*.zip`，解压后运行 `work-gpui.exe`。
