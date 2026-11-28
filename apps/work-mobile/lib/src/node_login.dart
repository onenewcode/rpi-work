// Keep the framework Material theme shared with the workspace.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'node/work_node.dart';
import 'work_controls.dart';

typedef NodeLogin = Future<void> Function(
  String address,
  String username,
  String secret,
  bool Function() isCurrent,
);

class NodeLoginForm extends StatefulWidget {
  const NodeLoginForm({super.key, required this.login});

  final NodeLogin login;

  @override
  State<NodeLoginForm> createState() => _NodeLoginFormState();
}

class _NodeLoginFormState extends State<NodeLoginForm> {
  final _form = GlobalKey<FormState>();
  final _address = TextEditingController();
  final _username = TextEditingController(text: WorkNode.sharedUsername);
  final _secret = TextEditingController();
  bool _busy = false;
  bool _visible = false;
  String? _error;

  @override
  void dispose() {
    _address.dispose();
    _username.dispose();
    _secret.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (_busy || !_form.currentState!.validate()) return;
    final route = ModalRoute.of(context);
    final navigator = Navigator.of(context);
    bool isCurrent() => mounted && route?.isCurrent == true;
    FocusScope.of(context).unfocus();
    setState(() {
      _busy = true;
      _visible = false;
      _error = null;
    });
    try {
      await widget.login(
        _address.text,
        _username.text,
        _secret.text,
        isCurrent,
      );
      if (isCurrent()) navigator.pop();
    } on NodeException catch (error) {
      if (isCurrent()) {
        setState(
          () => _error = error.outcomeUnknown
              ? '连接结果待确认，请检查节点连接后重试。'
              : error.message,
        );
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => Form(
    key: _form,
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        TextFormField(
          controller: _address,
          enabled: !_busy,
          keyboardType: TextInputType.url,
          textInputAction: TextInputAction.next,
          autocorrect: false,
          contextMenuBuilder: workEditableMenu,
          decoration: const InputDecoration(
            labelText: '节点地址',
            hintText: 'https://work.example.org',
          ),
          validator: (value) =>
              value?.trim().isNotEmpty == true ? null : '请输入节点地址。',
        ),
        const SizedBox(height: 12),
        TextFormField(
          controller: _username,
          enabled: !_busy,
          textInputAction: TextInputAction.next,
          autocorrect: false,
          enableSuggestions: false,
          contextMenuBuilder: workEditableMenu,
          decoration: const InputDecoration(labelText: '用户名'),
          validator: (value) => value?.trim() == WorkNode.sharedUsername
              ? null
              : '共享登录的用户名为 work。',
        ),
        const SizedBox(height: 12),
        TextFormField(
          controller: _secret,
          enabled: !_busy,
          obscureText: !_visible,
          enableSuggestions: false,
          autocorrect: false,
          textInputAction: TextInputAction.done,
          onFieldSubmitted: (_) => _submit(),
          decoration: InputDecoration(
            labelText: '共享密码',
            suffixIcon: IconButton(
              tooltip: _visible ? '隐藏密码' : '显示密码',
              onPressed: _busy
                  ? null
                  : () => setState(() => _visible = !_visible),
              icon: Icon(_visible ? LucideIcons300.eyeOff : LucideIcons300.eye),
            ),
          ),
          validator: (value) => value?.isNotEmpty == true ? null : '请输入共享密码。',
        ),
        if (_error case final error?) ...[
          const SizedBox(height: 10),
          Semantics(
            liveRegion: true,
            child: Text(
              error,
              style: TextStyle(color: Theme.of(context).colorScheme.error),
            ),
          ),
        ],
        const SizedBox(height: 16),
        FilledButton(
          onPressed: _busy ? null : _submit,
          child: Text(_busy ? '正在登录…' : '登录并打开'),
        ),
      ],
    ),
  );
}
