# 测试入口

Rust 节点、客户端、CLI 和组件的测试使用仓库根目录的 workspace。GPUI 桌面应用使用独立 workspace。

```bash
cargo build --locked -p work-client --bin acp-fixture
WORK_SESSION_ACCESS_ACP_FIXTURE="$PWD/target/debug/acp-fixture" cargo test --workspace --locked
cargo test --locked -p work-host --features test-fixtures --test setup_flow
cargo test --locked --manifest-path apps/work-desktop/Cargo.toml
node --test tests/structure/*.test.cjs
node tools/review/check-structure.cjs
node tools/review/check-node-boundaries.cjs
```

Flutter 测试在 `apps/work-mobile` 下运行 `flutter analyze` 和 `flutter test`。节点联调用例需要隔离 fixture 路径，参见[移动端说明](../apps/work-mobile/README.md)。

真实进程的冒烟测试默认跳过。请在隔离工作目录和 Agent 配置下运行，以免复用本机会话。RPC 与 ACP 使用各自能提供该协议的可执行程序。

| 用例 | 启动配置 |
| --- | --- |
| `local_workspace_smoke` 的本地会话重启 | `RPI_WORK_SMOKE_BIN` 指向安装的 rpi |
| `transport_fixtures` 的 `installed_rpi_runtime_passes_rpc_handshake` | `RPI_WORK_RPI_BIN` 指向安装的 rpi |
| `transport_fixtures` 的 `installed_acp_adapter_passes_handshake` | `RPI_WORK_ACP_SMOKE_BIN` 指向 ACP stdio adapter，可用 `RPI_WORK_ACP_SMOKE_ARGS` 配置 JSON 字符串数组 |

运行指定用例时给测试二进制传 `--ignored --exact`。部分 rpi 版本在初始化 RPC 时需要可解析的 provider 配置，即使测试没有发送模型提示。

EasyTier 用户态中继可用真实 WorkrPi 节点 fixture 验证。先准备 EasyTier 2.6.4 的 `easytier-core`，再运行以下命令。测试使用本机回环上的三个独立 EasyTier 实例，验证从直连切换至中继、再切回直连时可沿用同一份授权和证书指纹，也会验证节点的其他回环端口没有通过中继开放。

```sh
cargo build --locked -p work-node-service --example desktop_fixture -p work-client --bin rpc-fixture
python3 tools/review/smoke-easytier.py /path/to/easytier-core target/debug/examples/desktop_fixture target/debug/rpc-fixture
```

HTML 设计原型与浏览器验证使用 `npm ci --prefix tools` 和 `npm run install-browser --prefix tools`。已有 Chrome 时可设置 `CHROME_PATH`。节点与资源的独立集成回归仍位于 `tests/e2e/`。

Dioxus 和 React 的历史验证流程保留在 [v0.1.27 的测试说明](https://github.com/pi-rust/rpi-work/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/tests/README.md)。
