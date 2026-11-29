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

HTML 设计原型与浏览器验证使用 `npm ci --prefix tools` 和 `npm run install-browser --prefix tools`。已有 Chrome 时可设置 `CHROME_PATH`。节点与资源的独立集成回归仍位于 `tests/e2e/`。

Dioxus 和 React 的历史验证流程保留在 [v0.1.27 的测试说明](https://github.com/pi-rust/rpi-work/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/tests/README.md)。
