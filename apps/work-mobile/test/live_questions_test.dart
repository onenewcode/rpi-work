// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/live_questions.dart';
import 'package:work_mobile/src/node/work_node.dart' show Json;

Json _selector({
  bool multiple = false,
  bool freeform = false,
  bool comment = false,
}) => {
  'kind': 'selector',
  'id': 'target',
  'header': 'Release build',
  'question': 'Which target?',
  'context': 'Choose a build target.',
  'options': [
    {'title': 'Linux', 'description': 'glibc'},
    'Windows',
  ],
  'allowMultiple': multiple,
  'allowFreeform': freeform,
  'allowComment': comment,
  'suggest': 'Another target',
};

const _input = <String, Object?>{
  'kind': 'input',
  'id': 'notes',
  'question': 'Any release notes?',
  'options': [],
  'allowMultiple': false,
  'allowFreeform': true,
  'allowComment': false,
  'suggest': 'Optional notes',
};

void main() {
  test(
    'only applies the native fields to compatible flat question objects',
    () {
      final dialog = parseStructuredQuestionDialog(_selector())!;
      expect(dialog.header, 'Release build');
      expect(dialog.question, 'Which target?');
      expect(dialog.context, 'Choose a build target.');
      expect(dialog.options.map((option) => option.title), [
        'Linux',
        'Windows',
      ]);
      expect(dialog.options.first.description, 'glibc');
      for (final extra in <Json>[
        {'purpose': 'permission'},
        {'acpPermission': {}},
        {'method': 'selector'},
        {'method': 'confirm'},
        {'kind': 'confirm'},
        {'unsupported': 'Desktop only'},
        {
          'questions': [_input],
        },
        {
          'options': ['Linux', 'Linux'],
        },
        {
          'options': [
            'Linux',
            {'description': 'No title'},
          ],
        },
      ]) {
        expect(
          parseStructuredQuestionDialog({..._selector(), ...extra}),
          isNull,
        );
      }
      expect(
        parseStructuredQuestionDialog({
          'kind': 'selector',
          'question': 'Legacy?',
          'options': [
            {'title': 'Shown', 'name': 'legacy-wire-key'},
          ],
        }),
        isNull,
      );
    },
  );

  testWidgets(
    'batch requests advance individually and start with clean fields',
    (t) async {
      final answers = <Object?>[];
      await _show(
        t,
        _selector(multiple: true, comment: true),
        answers,
        id: 'ask-1',
      );
      expect(find.text('glibc'), findsOneWidget);
      expect(find.text('Choose a build target.'), findsOneWidget);
      final submit = find.widgetWithText(FilledButton, '提交回答');
      expect(t.widget<FilledButton>(submit).onPressed, isNull);
      await t.tap(find.text('Windows'));
      await t.tap(find.text('Linux'));
      await t.pump();
      await t.enterText(find.byType(TextField), '  for CI  ');
      await t.tap(submit);
      await t.tap(submit);
      expect(answers, [
        {
          'values': ['Windows', 'Linux'],
          'text': '  for CI  ',
        },
      ]);
      await _show(t, _input, answers, id: 'ask-2');
      final field = find.byType(TextField);
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      expect(t.widget<TextField>(field).decoration!.hintText, 'Optional notes');
      await t.enterText(field, '  build passed  ');
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.tap(submit);
      expect(answers, [
        {
          'values': ['Windows', 'Linux'],
          'text': '  for CI  ',
        },
        {
          'values': ['  build passed  '],
          'text': '  build passed  ',
        },
      ]);
    },
  );

  testWidgets(
    'custom answer replaces selection and carries a separate comment',
    (t) async {
      final answers = <Object?>[];
      final ui = _selector(freeform: true, comment: true);
      await _show(t, ui, answers, enabled: false);
      expect(
        t.widget<ChoiceChip>(find.byType(ChoiceChip).first).onSelected,
        isNull,
      );
      expect(
        t.widget<TextField>(find.byType(TextField).first).enabled,
        isFalse,
      );
      await _show(t, ui, answers);
      await t.tap(find.text('Linux'));
      await t.pump();
      final custom = find.widgetWithText(TextField, '自定义回答');
      await t.enterText(custom, 'Solaris');
      await t.pump();
      expect(
        t.widget<ChoiceChip>(find.byType(ChoiceChip).first).selected,
        isFalse,
      );
      await t.enterText(
        find.widgetWithText(TextField, '备注（可选）'),
        'experimental',
      );
      await t.tap(find.text('提交回答'));
      expect(answers, [
        {
          'values': ['Solaris'],
          'text': 'experimental',
        },
      ]);
    },
  );

  testWidgets('native No is a selector answer and touch taps submit once', (
    t,
  ) async {
    final answers = <Object?>[];
    final ui = {
      ..._selector(),
      'id': 'confirm',
      'question': 'Deploy now?',
      'options': [
        {'title': 'Yes'},
        {'title': 'No'},
      ],
    };
    await _show(t, ui, answers);
    await t.tap(find.text('No'));
    await t.tap(find.text('Yes'));
    await t.pump();
    expect(answers, [
      {
        'values': ['No'],
      },
    ]);
    await _show(t, ui, answers, enabled: false);
    await _show(t, ui, answers);
    await t.tap(find.text('Yes'));
    expect(answers.last, {
      'values': ['Yes'],
    });
  });
}

Future<void> _show(
  WidgetTester tester,
  Json ui,
  List<Object?> answers, {
  String id = 'ask-1',
  bool enabled = true,
}) => tester.pumpWidget(
  MaterialApp(
    home: Scaffold(
      body: StructuredQuestionFields(
        key: ValueKey(id),
        dialog: parseStructuredQuestionDialog(ui)!,
        enabled: enabled,
        answer: answers.add,
      ),
    ),
  ),
);
