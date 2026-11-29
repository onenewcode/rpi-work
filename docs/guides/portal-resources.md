# 在线资源目录与原生扩展安装

资源中心的「在线目录 · rpi-portal」使用真实公共目录。桌面本机、Web 和 Android 都通过同一个 `NodeApi` 访问执行节点所有者；Web 不直接跨域请求 portal。

## 当前支持范围

- 浏览与筛选：类型、分类、关键词、排序、中文/英文、本页数量和分页。
- 在线安装：具有精确语义版本、HTTPS GitHub 仓库和预编译分发协议的 **Extension**。
- 单动态库扩展可安装；包含运行时附属文件（sidecars）的扩展会明确拒绝导入，避免只复制 DLL 后看似成功却无法运行。
- Skill/Package 条目可以浏览，但尚不支持此在线安装入口。原有内置精选 Package/Skill 的安装流程不受影响。
- portal 当前的 `sort=downloads` 实际由后端按 stars 排序，因此界面标为「热度（portal 排序）」，不冒充下载量排序。
- 语言切换使用目录返回的本地化字段；portal API 当前不以 `lang` 改写返回内容。

## 安装与使用链路

```text
选择目录中的名称、精确版本和仓库
  → 确认当前项目 / 节点全局范围，明确授权信任原生代码
  → 节点重新读取 portal 单项元数据，拒绝身份/版本漂移
  → 节点自身的 rpi 在隔离 agent/HOME 中获取预编译资源
  → 上游安装器校验平台、SDK ABI、manifest、归档和原始动态库摘要
  → 节点核对获取记录、单文件路径和暂存文件
  → 复用 native_manage，保留原生安装事务和资源使用租约
  → 回读所选范围的已安装版本
  → 在「已安装」选择扩展并开始工作，或在会话资源中明确应用
  → 核对 actual.loadedExtensions / modelEffectiveTools 和真实调用结果
```

安装不自动将扩展加载进现有会话。忙碌或仍被宿主占用的范围可能拒绝安装；需要用户在已有高级管理中显式释放空闲会话，再核对并重试。不会为安装偷偷终止会话。

## 安全与诊断边界

- 不读取执行 portal 的 `install` 字符串。只向节点已配置的原生可执行文件传递固定 `install <name> --github <owner/repo> --version <version>` 参数，不经过 shell，不允许 `--build`、`--path` 或 `--force`。
- 获取阶段使用节点自有 `artifacts/portal/acquire-*` 隔离目录，不修改用户现有全局 CLI 扩展。实际安装范围仍由原生管理器决定。
- HTTP 接口保留节点鉴权、写入标记、Host/Origin 检查和请求准入；目录元数据不是安装授权。
- 元数据有请求超时、1 MiB 响应上限和无重定向策略；浏览器不能提交任意下载 URL。
- 下载使用节点可信环境中的代理/证书设置，不从目录读取代理。需要代理的节点可配置 `HTTPS_PROXY` 等标准环境变量；浏览器本机代理不等于远程节点具备联网能力。
- macOS 上游安装器在校验发行文件后必须做本机 ad-hoc 重签。发行文件 SHA-256 与签名后 SHA-256 **可以不同**。回执保留上游发行记录，并单独记录 `stagedLibrarySha256` / `nativeAdhocResigned`；本机签名仅是平台变换检查，不代表发布者身份认证。来源信任仍由用户和上游分发校验承担。
- 原生安装仍会核对插件入口和兼容性；下载、ABI、平台或签名检查失败不会伪报为安装或加载成功。
- 请求超时、关闭页面或丢失回执不等于原生操作回滚。不要自动重试安装；先在「已安装」回读。暂存来源、获取日志及收到的原生回执保留在节点自有目录用于诊断，不能据此推断会话已加载。
- 不提供自动升级、降级或替换。已经安装的同名版本冲突按原生管理器处理；更新/重装使用现有原生管理入口。

## 接口

```text
GET  /api/v1/portal/packages?type=&category=&q=&sort=&lang=&page=1&perPage=24
POST /api/v1/projects/{project}/portal/install
```

安装请求是结构化身份，不是命令：

```json
{
  "name": "rpi-todo",
  "version": "0.3.4",
  "repository": "https://github.com/pi-rust/rpi-extension",
  "scope": "project",
  "trusted": true
}
```

返回 `native`（原生安装回执）和 `provenance`（隔离获取记录）。只有 `native.success=true` 且安装目录回读确认，UI 才显示安装完成。实际使用仍需会话加载及调用证据。

节点默认目录地址为 `https://rpi.bigfisharc.cn`，管理员可通过 `RPI_PORTAL_URL` 设置可信目录入口；该变量不由浏览器或资源条目提供。

## 可复现实测

```bash
cargo build -p work-node-service --example portal_workflow
WORK_PORTAL_HOST="$PWD/target/debug/examples/portal_workflow" \
WORK_PORTAL_NATIVE_BIN="/absolute/path/to/reviewed/rpi" \
python3 tests/e2e/portal-install-workflow.py
```

脚本使用隔离项目/agent/session 目录，真实请求 portal 和 GitHub Release，安装 `rpi-todo` 当前精确版本，应用到原生会话，并通过本机回环模型驱动真实 `todo add/list`。验收必须观察原生 `Completed` settlement、实际加载清单、工具 schema 以及返回的持久任务内容；模型本身是确定性本地测试服务，不使用真实供应商密钥。

如需同时验收正式 WASM UI：先构建 Web 资源，再添加 `WORK_PORTAL_ASSETS` 和 `WORK_PORTAL_BROWSER_SCRIPT`。

```bash
node tools/dev/build-ui-web.mjs --debug-build --output-root target/portal-web
WORK_PORTAL_HOST="$PWD/target/debug/examples/portal_workflow" \
WORK_PORTAL_NATIVE_BIN="/absolute/path/to/reviewed/rpi" \
WORK_PORTAL_ASSETS="$PWD/target/portal-web/parity-web-server" \
WORK_PORTAL_BROWSER_SCRIPT="$PWD/tests/e2e/verify-portal-install.cjs" \
python3 tests/e2e/portal-install-workflow.py
```

证据写入 `artifacts/portal-acceptance/run-*`；测试宿主、浏览器和本机模型服务结束后会显式关闭。单平台、单扩展验收不代表目录内所有扩展或所有操作系统都已验证。
