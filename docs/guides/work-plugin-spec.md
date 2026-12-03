# RpiWork 插件归档规范 v1

RpiWork 插件是可在桌面安装的 TAR 归档。一份归档可组合工作台界面、原生 Package、独立 Skills 和预构建 rpi 扩展。每项资源可随包携带，也可精确引用本机 rpi 全局目录中已有的版本。只提供界面的归档可以独立安装。

## 快速开始

在仓库根目录打包示例。TAR 内的 `plugin.json` 位于根目录，归档名可自行选择。

```sh
COPYFILE_DISABLE=1 tar --format=ustar -cf review-workbench.tar \
  -C examples/work-plugin plugin.json resources
```

打开桌面「设置 → 集成 → 资源目录 → 插件」，选择「导入插件 TAR」，核对 ID、版本、资源范围和归档 SHA-256，再点「信任并安装」。成功后，插件卡片会显示「如何使用评审工作台」。在任意桌面会话的输入框键入 `/plan-review`，模板会填入当前草稿，编辑后可正常发送。在本机节点的任意项目中，可通过「资源配置」选择已安装的主 Package、独立 Skill 或扩展。现有项目默认配置及会话选择由用户显式修改。[完整示例](../../examples/work-plugin/plugin.json)

## 命令行安装

从 RpiWork Release 下载对应系统和架构的 `rpi-work-cli-*`，解压后把 `rpi-work`（Windows 为 `rpi-work.exe`）放进 `PATH`。从源码也可以运行 `cargo install --locked --path apps/work-cli --bin rpi-work`。CLI 和桌面使用同一设备注册表。

```sh
rpi-work search review
rpi-work install review-workbench
rpi-work install ./review-workbench.tar
rpi-work list
rpi-work update review-workbench
rpi-work update --all
rpi-work remove review-workbench
```

`install`、`update` 和 `remove` 也接受目录或本机注册表中唯一的短名，例如 `review-workbench`。`install` 本地 TAR 或指定源表示信任该来源及插件随附的原生代码。包含全局资源的 TAR 需要本机已有可用的 `rpi`。CLI 会短时启动同一个本机资源所有者。若桌面或无头节点已占用同一数据目录，请先退出该本机宿主，再执行 CLI 安装或更新。仅含界面贡献的插件、查询和移除可以直接运行。已打开的桌面在窗口重新激活时读取注册变更。

更新默认使用安装时记录的目录。`update --all` 会跳过只从 TAR 导入的插件。可用 `update ID --source …` 将这类插件关联到发行源，或用 `install ./new-version.tar` 安装更高版本。更新保留当前启停状态，移除保留可被其他插件和会话使用的全局资源。同名全局资源须通过原生资源管理器处理版本冲突。

### 发行源和 CDN

```sh
rpi-work install review-workbench --source cdn
rpi-work update review-workbench --source github
rpi-work search --source https://mirror.example/plugins/plugin-index.json
```

默认目录为 `https://github.com/pi-rust/rpi-plugins/releases/latest/download/plugin-index.json`。`RPI_WORK_PLUGIN_INDEX_URL` 可设置安装和搜索所用的默认目录。`--source cdn` 默认选择 `https://assets.bigfisharc.cn/rpi-plugins/releases/latest/download/plugin-index.json`，可通过 `RPI_WORK_PLUGIN_CDN_INDEX_URL` 覆盖。`--source github` 始终选用官方 GitHub 目录。显式切换源并校验通过后，后续更新使用新源。

第三方 HTTPS 源提供 JSON 索引。索引含 `schemaVersion: 1` 和 `plugins` 数组，每项提供 `id`、`version`、TAR 字节数 `size` 和小写十六进制 `sha256`。自定义索引可省略 `releaseTag`，TAR 放在索引同一路径，文件名为 `<id>-<version>.tar`。官方源附带 `releaseTag`，CLI 根据该 tag 下载对应的不可变版本路径。下载后核对大小、SHA-256、归档身份、版本和 Work 兼容范围，再安装。

## 归档和清单

使用未压缩的 POSIX ustar。文件名建议为 `<id>-<version>.tar`。归档上限为 32 MiB、512 条记录，`plugin.json` 上限为 64 KiB。目录条目可省略，由文件路径推导。每个文件须归属一个声明的资源，`plugin.json` 例外。路径按 `/` 分段，最多 12 层、共 160 字节。每段允许 ASCII 字母、数字、点、下划线和连字符，最多 96 字节，禁止前导点、尾随点和 Windows 保留名。归档拒绝绝对路径、反斜杠、路径穿越、大小写冲突、重复路径、空目录、链接、特殊条目、PAX/GNU 扩展头和拼接归档。文件模式等 TAR 元数据不参与安装。

| 字段 | v1 契约 |
| --- | --- |
| `schemaVersion` | 整数 `1`，标识归档契约。 |
| `id` | 稳定的插件 ID，例如 `review-workbench` 或 `studio.review`。可使用单段或以点分隔的多段，总长最多 64 字节。每段以小写字母开头，允许小写字母、数字和连字符，段末须为字母或数字。 |
| `version` | 插件发布的 SemVer。同一 ID 和版本的发行归档须保持相同字节。 |
| `name` | 用户可见的非空单行名称，最多 120 个 UTF-8 字节。 |
| `engines.work` | 适用桌面版本的 Cargo SemVer 版本要求，最多 128 字节。例如 `">=0.1.34, <0.2.0"`。版本范围应覆盖作者实际验证的 Work 构建。 |
| `resources` | 最多 16 项，按声明顺序安装。 |
| `contributions` | 最多 8 项，由桌面渲染。 |

两个列表都可省略，归档至少提供一项资源或界面贡献。未知字段、未知类型和宿主版本不兼容会在导入时报告。清单为 UTF-8 JSON。

## 原生资源

每条资源有 `kind`、`name`、`version` 和 `source`。`kind` 取 `package`、`skill` 或 `extension`。`name` 最多 64 字节，使用和清单 ID 分段相同的语法，并遵守原生安装器的名称约束。同种资源名称只声明一次。`version` 是 rpi 记录的精确 SemVer，可与插件发布版本独立演进。

| `source.type` | 其他字段 | 支持的内容 |
| --- | --- | --- |
| `bundled` | `path` | `resources/` 下的目录。Package 使用 `prompts/`、`skills/`、`themes/` 原生布局。独立 Skill 目录包含 `SKILL.md`，YAML 的 `name` 须等于资源名，`description` 须为非空且不超过 1,024 字符。独立 Skill 最多 128 个文件、共 1 MiB，其中 `SKILL.md` 最多 64 KiB。 |
| `prebuilt` | `targets` | 仅用于扩展。键为 `macos-aarch64`、`macos-x86_64`、`windows-aarch64`、`windows-x86_64`、`linux-aarch64` 或 `linux-x86_64`。值为对应 `resources/` 下的 `.dylib`、`.dll` 或 `.so` 文件。导入要求存在本机目标的构件。ABI 和依赖由作者按所支持的 rpi 构建和验证。 |
| `global` | `sha256` | 复用同一 rpi 全局目录中已安装的资源。核对种类、名称、版本和 `observed.sha256`。对于受管理资源，还要求 `recordedDigest` 和实际摘要一致。用于此模式的摘要由 rpi 目录报告，和 TAR 文件摘要或单个文件的摘要用途不同。 |

例如，在清单 `resources` 数组中加入下列原生扩展，并将构建结果复制到对应路径。

```json
{
  "kind": "extension",
  "name": "review-helper",
  "version": "1.0.0",
  "source": {
    "type": "prebuilt",
    "targets": {
      "macos-aarch64": "resources/native/review-helper.dylib",
      "windows-x86_64": "resources/native/review-helper.dll"
    }
  }
}
```

通过 `rpi package list --scope global`、`rpi skill list --scope global` 或 `rpi extension list --scope global` 获取要引用的条目。在和桌面相同的 `RPI_CODING_AGENT_DIR` 环境下使用这些命令。将已安装资源的 `observed.sha256` 填入 `"source": { "type": "global", "sha256": "<64 个小写十六进制字符>" }`。如果目标设备缺少该精确版本或摘要不同，导入会提示冲突。[原生资源与作用域](native-resource-authoring.md)

## 界面贡献项

每项贡献有稳定的 `id`，在插件内唯一，最多 64 字节，使用和清单 ID 分段相同的语法。

| `type` | 其他字段 | 桌面行为 |
| --- | --- | --- |
| `promptTemplate` | `command`、`label`、`text` | 在斜杠菜单显示模板。`command` 不带 `/`，最多 24 字节，使用和 `id` 相同的语法。`label` 最多 120 字节，`text` 最多 4,096 字节。用户选择后填入草稿。内置命令及会话原生命令优先。注册时检查工作台插件之间的命令冲突。 |
| `settingsPanel` | `title`、`fields` | 在插件卡片中显示 GPUI 渲染的只读面板。`title` 最多 120 字节。`fields` 为 1 至 8 个 `{ "label": "…", "text": "…" }`，标签最多 120 字节，正文最多 2,048 字节。 |

标题和标签为非空单行文本，正文可换行。v1 的界面由宿主渲染纯文本，没有脚本、HTML 或自定义宿主动作。[独立 Component Bundle 能力](../architecture/component-composition.md)

## 安装、复用与升级

- 界面注册保存在桌面设备，适用于该设备的全部窗口，包括连接远程节点的窗口。原生安装的目标是运行桌面的本机 rpi 节点。需要原生资源的归档须在该节点就绪时安装，对不同节点分别管理资源。
- 确认安装后，节点先校验归档内容和已有全局资源，再调用 rpi 安装。内带资源遇到同名条目时，只复用来源、版本和实际内容一致的资源。引用其他来源的已安装资源请使用 `global`。存在不匹配的资源时，使用独立资源名，或通过原生资源管理器处理已有资源。
- 原生安装逐项提交。某项失败时，已确认的全局资源保留。导入同一归档可核对并继续。所有资源经 rpi 回读确认后才写入工作台注册。原生扩展安装验证磁盘状态，加载和执行由 rpi 的会话配置决定。安装页面会提示原生扩展所具有的进程权限。
- 导入同 ID、更高版本的归档更新工作台注册，并保留原启停状态。评审工作台从旧 ID 升级时以 `review-workbench` 保存注册。更新失败保留旧注册。已经安装的原生资源可以复用。若同名原生资源需要变更，先通过原生资源管理器检查现有引用，再使用对应的新全局引用，或为新版原生资源采用新名称。
- 停用会隐藏界面贡献，移除会删除工作台注册。全局资源可供其他插件、项目和会话继续使用。需要释放原生资源时，通过资源目录管理，沿用已有的会话引用保护。旧 `gpui-plugins` JSON 清单继续读取，并在插件页显示来源。

归档 SHA-256 可用于和发布者通过可信渠道公布的摘要核对。桌面导入依据用户确认，CLI 安装依据所选发布目录和归档摘要。

## 代码位置

- 归档格式和验证规则在共享 Rust 契约中，供桌面预览与运行时复用。[work-plugin-api](../../crates/foundation/work-plugin-api/src/lib.rs)
- 桌面在 `src/plugins/` 下管理已注册的贡献项、设备存储和插件页。[插件目录](../../apps/work-desktop/src/plugins/mod.rs) · [插件页](../../apps/work-desktop/src/plugins/page.rs) · [设备注册](../../crates/host/work-host/src/plugins/store.rs)
- 桌面通过本机私有控制接口传送预览时的同一份 TAR。节点重新校验，通过现有原生资源管理接口安装和回读。公共节点接口不提供 TAR 安装路由。[私有控制路由](../../crates/transport/work-node-service/src/routes.rs) · [节点安装器](../../crates/node/work-node-runtime/src/workspace/resources/plugin_install.rs)
