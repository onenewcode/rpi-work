import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

extension WorkTranslation on BuildContext {
  String tr(String chinese, String english) =>
      WorkLanguageScope.maybeOf(this)?.language == WorkLanguage.english
      ? english
      : chinese;
}

enum WorkLanguage {
  chinese(Locale('zh', 'CN'), '简体中文'),
  english(Locale('en'), 'English');

  const WorkLanguage(this.locale, this.label);

  final Locale locale;
  final String label;

  static const _channel = MethodChannel('rpi_work/language');

  static Future<WorkLanguage?> load() async {
    try {
      return switch (await _channel.invokeMethod<String>('get')) {
        'zh' => chinese,
        'en' => english,
        _ => null,
      };
    } on MissingPluginException {
      return null;
    } on PlatformException {
      return null;
    }
  }

  Future<void> save() =>
      _channel.invokeMethod<void>('set', locale.languageCode);
}

class WorkLanguageScope extends InheritedWidget {
  const WorkLanguageScope({
    super.key,
    required this.language,
    required this.select,
    required super.child,
  });

  final WorkLanguage language;
  final Future<bool> Function(WorkLanguage) select;

  static WorkLanguageScope? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<WorkLanguageScope>();

  @override
  bool updateShouldNotify(WorkLanguageScope oldWidget) =>
      language != oldWidget.language;
}
