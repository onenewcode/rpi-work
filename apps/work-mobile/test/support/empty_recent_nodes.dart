import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/node/work_node.dart';

class EmptyRecentNodes extends Fake implements RecentNodes {
  @override
  Future<List<RecentNode>> load() async => [];
}
