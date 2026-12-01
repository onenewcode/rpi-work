## RPI Work v0.1.32

### 桌面工作台

- 「会话资源配置」可设置项目默认 Package，新建会话自动继承。已有会话打开时显示各自保存的 Package。
- 「资源目录」把「官网目录 / 已安装」筛选移到搜索框下方，刷新图标紧邻筛选按钮。
- 输入栏只显示当前思考等级的具体值，仍可打开下拉菜单选择等级。

### rpi 宿主与供应商

- 左上角显示 RPI Work 和本机 rpi 宿主版本，有更新时可点击版本旁的箭头打开确认框。
- 「设置 → 关于」可查看当前 rpi 路径、选择自定义可执行文件或检查宿主更新。通过校验后显示待启用路径和版本，下次打开本机工作台时生效。
- 供应商测试遇到网页重定向、认证失败或接口不存在时，会提示核对 API 根地址、协议、密钥或模型 ID。

### 下载安装

- Android ARM64 下载 `rpi-work-android-arm64.apk`。
- macOS 下载对应架构的 `rpi-work-macos-*.zip`，解压后打开 `RPI Work.app`。应用使用临时签名。
- Linux 下载对应架构的 `rpi-work-linux-*.tar.gz`，解压后运行 `work-gpui`。构建基于 Ubuntu 24.04，运行需要支持 Vulkan 的图形驱动。
- Windows 下载对应架构的 `rpi-work-windows-*.zip`，解压后运行 `work-gpui.exe`。
