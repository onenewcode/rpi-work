// Keep the framework Material theme shared with the workspace.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'node/work_node.dart';
import 'work_controls.dart';
import 'work_language.dart';

typedef NodeLogin = Future<void> Function(
  String address,
  String username,
  String secret,
  String? verificationCode,
  bool Function() isCurrent,
);

class NodeLoginForm extends StatefulWidget {
  const NodeLoginForm({super.key, required this.login, this.address});

  final NodeLogin login;
  final Uri? address;

  @override
  State<NodeLoginForm> createState() => _NodeLoginFormState();
}

class _NodeLoginFormState extends State<NodeLoginForm> {
  final _form = GlobalKey<FormState>();
  late final _address = TextEditingController(text: widget.address?.toString());
  final _username = TextEditingController(text: WorkNode.sharedUsername);
  final _secret = TextEditingController();
  final _verificationCode = TextEditingController();
  bool _codeRequired = false;
  bool _busy = false;
  bool _visible = false;
  NodeException? _error;

  @override
  void dispose() {
    _address.dispose();
    _username.dispose();
    _secret.dispose();
    _verificationCode.dispose();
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
        _codeRequired ? _verificationCode.text : null,
        isCurrent,
      );
      if (isCurrent()) navigator.pop();
    } on NodeException catch (error) {
      if (isCurrent()) {
        setState(() {
          _error = error;
          if (error.status == 428) {
            _codeRequired = true;
            _verificationCode.clear();
          }
        });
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
        if (_busy) ...[
          LinearProgressIndicator(
            semanticsLabel: context.tr('正在登录…', 'Signing in…'),
          ),
          const SizedBox(height: 12),
        ],
        TextFormField(
          controller: _address,
          readOnly: widget.address != null,
          onChanged: (_) {
            if (_codeRequired) {
              setState(() {
                _codeRequired = false;
                _verificationCode.clear();
                _error = null;
              });
            }
          },
          enabled: !_busy,
          keyboardType: TextInputType.url,
          textInputAction: TextInputAction.next,
          autocorrect: false,
          contextMenuBuilder: workEditableMenu,
          decoration: InputDecoration(
            labelText: context.tr('节点地址', 'Node address'),
            hintText: 'https://work.example.org',
          ),
          validator: (value) =>
              value?.trim().isNotEmpty == true ? null : '请输入节点地址。',
          errorBuilder: (context, error) =>
              Text(context.tr(error, 'Enter the node address.')),
        ),
        const SizedBox(height: 12),
        TextFormField(
          controller: _username,
          enabled: !_busy,
          textInputAction: TextInputAction.next,
          autocorrect: false,
          enableSuggestions: false,
          contextMenuBuilder: workEditableMenu,
          decoration: InputDecoration(labelText: context.tr('用户名', 'Username')),
          validator: (value) => value?.trim() == WorkNode.sharedUsername
              ? null
              : '共享登录的用户名为 work。',
          errorBuilder: (context, error) =>
              Text(context.tr(error, 'The shared username is work.')),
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
            labelText: context.tr('共享密码', 'Shared password'),
            suffixIcon: IconButton(
              tooltip: _visible
                  ? context.tr('隐藏密码', 'Hide password')
                  : context.tr('显示密码', 'Show password'),
              onPressed: _busy
                  ? null
                  : () => setState(() => _visible = !_visible),
              icon: Icon(_visible ? LucideIcons300.eyeOff : LucideIcons300.eye),
            ),
          ),
          validator: (value) => value?.isNotEmpty == true
              ? null
              : context.tr('请输入共享密码。', 'Enter the shared password.'),
        ),
        if (_codeRequired) ...[
          const SizedBox(height: 12),
          TextFormField(
            controller: _verificationCode,
            enabled: !_busy,
            keyboardType: TextInputType.number,
            textInputAction: TextInputAction.done,
            inputFormatters: [FilteringTextInputFormatter.digitsOnly],
            maxLength: 6,
            decoration: InputDecoration(
              labelText: context.tr('动态验证码', 'Verification code'),
              counterText: '',
            ),
            onFieldSubmitted: (_) => _submit(),
            validator: (value) => value?.length == 6
                ? null
                : context.tr('请输入 6 位验证码。', 'Enter the six-digit code.'),
          ),
        ],
        if (_error case final error?) ...[
          const SizedBox(height: 10),
          Semantics(
            liveRegion: true,
            child: Text(
              error.outcomeUnknown
                  ? context.tr(
                      '连接结果待确认，请检查节点连接后重试。',
                      'The connection could not be confirmed. Check the node connection and try again.',
                    )
                  : workNodeErrorLabel(context, error),
              style: TextStyle(color: Theme.of(context).colorScheme.error),
            ),
          ),
        ],
        const SizedBox(height: 16),
        FilledButton(
          onPressed: _busy ? null : _submit,
          child: Text(context.tr('登录并打开', 'Sign in and open')),
        ),
      ],
    ),
  );
}
