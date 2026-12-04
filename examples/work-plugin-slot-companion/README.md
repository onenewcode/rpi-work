# Review Slot Companion

将该插件与评审工作台示例一同导入。评审面板会显示本插件提供的检查项。聊天里的 Rust 代码块会在标有 **Rust review** 的边框内显示。在 **Review companion preferences** 打开 **Hide Rust source** 后，替换项会代替代码内容，外层边框和代码块下方的贡献仍会显示。其他语言的代码块继续使用各自的渲染。[评审工作台示例](../work-plugin-ui/plugin.json)

```sh
COPYFILE_DISABLE=1 tar --format=ustar -cf review-slot-companion.tar \
  -C examples/work-plugin-slot-companion plugin.json
```
