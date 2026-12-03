## WorkrPi v0.1.37

### 桌面会话

- 点击菜单外部即可收起模型和思考等级菜单。点击另一项可直接切换菜单。
- 回复较短时会靠近输入框。Markdown 表格行高随内容换行调整，长表格随会话滚动。
- 模型在正文开头输出带标签的思考时，会话将思考放在可折叠区域，正文单独显示。
- 支持双击选词、三击选段，代码和工具输出支持三击选行。
- 本机托管的 `rpi` 可离线读取桌面使用说明，回答如何连接节点、审阅改动等问题。

### 项目文件与网页

- 右栏可预览 Markdown、静态 HTML 和常见图片。Markdown 和 HTML 可切换到源码，预览会使用当前编辑中的内容。
- 本机文本文件支持编辑、保存和函数定位。远程文件支持只读浏览，也可将支持预览的文件保存为本机副本。
- 网页标签使用 macOS WebKit、Windows WebView2 或 Linux X11 WebKitGTK。Linux Wayland 可将地址交给默认浏览器。

### 插件与下载

- 修复 Android 构建读取默认下载配置的类型错误，并缩短 Windows 桌面扩展的构建路径。
- 桌面插件页可查看和管理插件。独立 `rpi-work` CLI 提供 `install`、`update`、`remove` 和 `list`。
- 桌面、CLI 和 Android ARM64 下载都提供 SHA-256 校验文件。Linux 桌面包使用 `work-gpui`，Windows 桌面包使用 `work-gpui.exe`。

[查看完整变更](https://github.com/pi-rust/rpi-work/compare/v0.1.34...v0.1.37)
