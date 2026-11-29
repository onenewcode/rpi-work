## RPI Work v0.1.29

### 桌面和节点

- 从设置或侧栏打开同一个资源目录。Package 和扩展默认展示「官网目录」，「官网目录」和「已安装」均支持分页。
- 从项目菜单的「项目资源配置」管理该项目的资源。安装时可以选择节点和项目。
- 「工作协同」可单独控制本机是否能被发现。附近节点与 Web 访问通过弹窗查看，保存 Web 端口后在下次启动本机节点时生效。
- macOS「Host 模式」可控制新终端中的 rpi 是否自动加入 Host，并可在「高级」中保存默认 area。部分更改可能需要重启 rpi。
- 改进桌面会话、消息队列及项目 Git 操作。修复 Linux 上找不到 rpi 时无法继续进入安装向导的问题。

### Android 客户端

- 改进会话列表、聊天操作和会话状态显示。

### 客户端维护

- 桌面客户端使用 GPUI，移动客户端使用 Flutter。仓库移除了旧 Dioxus 与 React 工作台及其构建脚本。

### 下载安装

- Android ARM64 下载 `rpi-work-android-arm64.apk`。
- macOS 下载对应架构的 ZIP，解压后打开 `RPI Work.app`。应用使用临时签名。
- Linux 下载对应架构的 tar.gz，解压后运行 `work-gpui`。构建基于 Ubuntu 24.04，运行需要支持 Vulkan 的图形驱动。
- Windows 下载对应架构的 ZIP，解压后运行 `work-gpui.exe`。
