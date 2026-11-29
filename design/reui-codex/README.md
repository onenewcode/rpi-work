# 已迁移：RPI Work 工作台

React 工作台源码与构建入口见 [v0.1.27 的 apps/workbench-ui](https://github.com/pi-rust/rpi-work/tree/8c57933a73c5313ddca618ff1a93eec6fc34d695/apps/workbench-ui)。

确认的视觉/交互基准仍是 [`design/reui-message-layout`](../reui-message-layout)，完整迁移范围与未完成项见[迁移清单](../../docs/design/confirmed-workbench-migration.md)。

产品构建不含样例；独立fixture构建还需显式 `?fixture=1`。迁出目录不代表整套1:1、权限/结算或Native/Android已完成，旧 `apps/work-ui` 未改动。
