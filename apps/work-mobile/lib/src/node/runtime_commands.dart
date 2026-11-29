part of 'work_node.dart';

class RuntimeSummary {
  RuntimeSummary._(Json data)
    : modelId = _runtimeText(data['modelId']),
      provider = _runtimeText(data['provider']),
      thinkingLevel = _runtimeText(data['thinkingLevel']),
      busy =
          data['activeOperation'] != null ||
          data['isRunning'] == true ||
          data['isStreaming'] == true,
      context = Map.unmodifiable(
        data['context'] is Json
            ? data['context'] as Json
            : const <String, Object?>{},
      ),
      stats = Map.unmodifiable(
        data['stats'] is Json
            ? data['stats'] as Json
            : const <String, Object?>{},
      );

  final String? modelId;
  final String? provider;
  final String? thinkingLevel;
  final bool busy;
  final Json context;
  final Json stats;

  String? get modelLabel => switch ((provider, modelId)) {
    (final String provider, final String id) => '$provider · $id',
    (_, final id) => id,
  };
}

class RuntimeModel {
  const RuntimeModel._(this.id, this.provider, this.name);

  final String id;
  final String provider;
  final String name;
}

class RuntimeToolCatalog {
  const RuntimeToolCatalog._(this.tools, this.activeTools);

  final List<String> tools;
  final Set<String>? activeTools;
}

class RuntimeOptionChoice {
  const RuntimeOptionChoice._(this.value, this.label, this.description);

  final String value;
  final String label;
  final String? description;
}

class RuntimeOption {
  const RuntimeOption._(this.id, this.name, this.currentValue, this.choices);

  final String id;
  final String name;
  final String? currentValue;
  final List<RuntimeOptionChoice> choices;
}

class RuntimeConfiguration {
  const RuntimeConfiguration._(this.protocol, this.commands, this.options);

  final String protocol;
  final Set<String> commands;
  final List<RuntimeOption> options;
}

class RuntimeCompactResponse {
  const RuntimeCompactResponse._(this.summary, this.pending, this.outcome);

  final String? summary;
  final bool pending;
  final String? outcome;
}

extension WorkNodeRuntimeCommands on WorkNode {
  Future<RuntimeConfiguration> runtimeConfiguration(String id) => _request(
    'GET',
    _session(id, 'configuration'),
    decode: (value) {
      final data = _object(value);
      final seen = <String>{};
      final options = _array(
        data['configOptions'],
        _runtimeOption,
      ).whereType<RuntimeOption>().where((option) => seen.add(option.id));
      return RuntimeConfiguration._(
        _string(data['protocol']),
        Set.unmodifiable(_array(data['supportedCommands'], _string)),
        List.unmodifiable(options),
      );
    },
  );

  /// Call after session access has advertised `get_state`.
  Future<RuntimeSummary> runtimeSummary(String id) =>
      _runtimeCommand(id, 'get_state', const {}, decode: RuntimeSummary._);

  Future<List<RuntimeModel>> runtimeModels(String id) => _runtimeCommand(
    id,
    'get_available_models',
    const {},
    decode: (data) {
      final seen = <(String, String)>{};
      final models = _array(data['models'], (item) {
        final model = _object(item);
        final id = _runtimeText(model['id']);
        final provider = _runtimeText(model['provider']);
        if (id == null || provider == null || !seen.add((provider, id))) {
          return null;
        }
        return RuntimeModel._(id, provider, _runtimeText(model['name']) ?? id);
      });
      return List.unmodifiable(models.whereType<RuntimeModel>());
    },
  );

  Future<List<String>> runtimeThinkingLevels(String id) => _runtimeCommand(
    id,
    'get_available_thinking_levels',
    const {},
    decode: (data) => _runtimeNames(data['levels']),
  );

  Future<RuntimeToolCatalog> runtimeTools(String id) => _runtimeCommand(
    id,
    'get_available_tools',
    const {},
    decode: (data) => RuntimeToolCatalog._(
      _runtimeNames(data['tools']),
      data['activeTools'] == null
          ? null
          : Set.unmodifiable(_runtimeNames(data['activeTools'])),
    ),
  );

  Future<void> setRuntimeModel(String id, RuntimeModel model) =>
      _runtimeCommand(
        id,
        'set_model',
        {'modelId': model.id, 'provider': model.provider},
        mutation: true,
        decode: (_) {},
      );

  Future<void> setRuntimeThinking(String id, String level) => _runtimeCommand(
    id,
    'set_thinking_level',
    {'level': level},
    mutation: true,
    decode: (_) {},
  );

  Future<void> setRuntimeTools(String id, Set<String> tools) => _runtimeCommand(
    id,
    'set_active_tools',
    {'tools': tools.toList()},
    mutation: true,
    decode: (_) {},
  );

  Future<void> setRuntimeOption(String id, String configId, String value) =>
      _request(
        'POST',
        _session(id, 'configuration'),
        mutation: true,
        body: {'configId': configId, 'value': value},
        decode: (value) {
          if (_object(value)['accepted'] == false) {
            throw const NodeException('节点拒绝了会话配置。');
          }
        },
      );

  Future<RuntimeCompactResponse> compactRuntime(
    String id, {
    String? instructions,
  }) => _runtimeCommand(
    id,
    'compact',
    {'customInstructions': ?instructions},
    mutation: true,
    decode: (data) => RuntimeCompactResponse._(
      _runtimeText(data['summary']),
      data['accepted'] == true,
      _runtimeText(data['outcome']),
    ),
  );

  Future<T> _runtimeCommand<T>(
    String id,
    String command,
    Json fields, {
    bool mutation = false,
    required T Function(Json) decode,
  }) => _request(
    'POST',
    _session(id, 'commands'),
    mutation: mutation,
    body: {'type': command, ...fields},
    decode: (value) {
      final reply = _object(value);
      if (reply['type'] != 'response' || reply['command'] != command) {
        throw const FormatException();
      }
      final data = reply['data'];
      if (!_boolean(reply['success']) ||
          (data is Json && data['accepted'] == false)) {
        throw const NodeException('节点拒绝了会话操作。');
      }
      return decode(_object(data));
    },
  );
}

RuntimeOption? _runtimeOption(Object? raw) {
  if (raw is! Json || raw['type'] != 'select') return null;
  final id = _runtimeText(raw['id']);
  final options = raw['options'];
  if (id == null || options is! List<Object?>) return null;
  final choices = <String, RuntimeOptionChoice>{};
  void readChoices(List<Object?> items) {
    for (final item in items.whereType<Json>()) {
      final nested = item['options'];
      if (nested is List<Object?>) {
        readChoices(nested);
      } else if (item['value'] case final String value) {
        choices.putIfAbsent(
          value,
          () => RuntimeOptionChoice._(
            value,
            _runtimeText(item['name']) ?? value,
            _runtimeText(item['description']),
          ),
        );
      }
    }
  }

  readChoices(options);
  if (choices.isEmpty) return null;
  return RuntimeOption._(
    id,
    _runtimeText(raw['name']) ?? id,
    raw['currentValue'] is String ? raw['currentValue'] as String : null,
    List.unmodifiable(choices.values),
  );
}

String? _runtimeText(Object? value) =>
    value is String && value.trim().isNotEmpty ? value : null;

List<String> _runtimeNames(Object? value) => List.unmodifiable(
  _array(value, _string).where((name) => name.trim().isNotEmpty).toSet(),
);
