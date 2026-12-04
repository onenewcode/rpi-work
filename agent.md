# WorkrPi 本地开发入口

在仓库根目录运行 `task desktop` 启动 GPUI。`task`、`task dev` 与 `task dev:desktop` 使用同一个入口，并读取仓库根目录的 `.env.local`。

```bash
task desktop                     # 检测 rpi 并启动本机工作区
task desktop -- --sample         # 打开布局样例
task desktop -- --connect http://127.0.0.1:13031
```

连接需要密码的节点时，在进程环境或 `.env.local` 中提供 `RPI_WORK_PASSWORD`。启动无头节点时使用 `cargo run --locked -p work-cli --bin rpi-work -- serve`，由进程环境提供宿主密码。共享设置、端口和正常停止步骤见[无头节点指南](docs/guides/headless-node.md)。同一数据目录只能由一个节点进程持有。`task node` 启动独立的上游 `rpi-http`，默认端口为 `13030`。

GPUI、Flutter 和节点验证命令见[测试入口](tests/README.md)。
