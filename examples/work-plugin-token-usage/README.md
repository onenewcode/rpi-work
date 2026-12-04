# Token 用量

[安装包](token-usage-1.0.1.tar)可在 WorkrPi 的插件设置中导入。确认用量权限后，从首页侧栏底部打开 **Token usage**。日期选择包含起止两日，按本地时区换算。仪表盘按节点、会话和记录中的供应商及模型展示用量。记录缺字段时显示 `—`，并在结果上方标注历史覆盖情况。

也可以通过命令行安装。

```sh
rpi-work install examples/work-plugin-token-usage/token-usage-1.0.1.tar \
  --grant-panel desktop.usageNodes --grant-panel desktop.queryUsage
```

面板模块位于 `panels/client/usage.mjs`，通过 `panels/client.json` 加载包内的提示文案。修改示例后，从仓库根目录重建安装包。

```sh
python3 examples/work-plugin-token-usage/package.py \
  examples/work-plugin-token-usage/token-usage-1.0.1.tar
```
