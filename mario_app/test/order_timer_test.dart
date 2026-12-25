// The order timer in local-network mode, when the desktop's clock differs
// from the phone's.

import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mario_app/models/order.dart';
import 'package:mario_app/services/api_service.dart';
import 'package:mario_app/utils/server_clock.dart';
import 'package:mario_app/widgets/order_timer.dart';

/// A desktop whose clock is off by [skew], with one order opened 5 min ago.
Future<HttpServer> desktop(Duration skew) async {
  final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
  server.listen((req) {
    final now = DateTime.now().toUtc().add(skew);
    final opened =
        now.subtract(const Duration(minutes: 5)).toIso8601String();
    req.response.headers
      ..contentType = ContentType.json
      ..set(HttpHeaders.dateHeader, HttpDate.format(now));
    req.response.write(jsonEncode([
      {
        'id': 'o1',
        'storeId': 's1',
        'tableId': 't1',
        'tableNumber': 1,
        'items': [],
        'status': 'active',
        'createdAt': opened,
        'updatedAt': opened,
      }
    ]));
    req.response.close();
  });
  return server;
}

void main() {
  tearDown(ServerClock.reset);

  for (final skew in const [
    Duration.zero,
    Duration(minutes: 20),
    Duration(hours: -3),
  ]) {
    testWidgets('shows the real elapsed time, desktop clock off by $skew',
        (tester) async {
      late Order order;
      await tester.runAsync(() => HttpOverrides.runZoned(() async {
            final server = await desktop(skew);
            final api = ApiService()
              ..useLocal('http://127.0.0.1:${server.port}/api', 'token');
            order = (await api.getOrders('s1', status: 'active')).single;
            await server.close(force: true);
          }, createHttpClient: (c) => _RealOverrides().createHttpClient(c)));

      await tester.pumpWidget(MaterialApp(home: OrderTimer(order: order)));
      final text = tester.widget<Text>(find.byType(Text)).data!;
      final p = text.split(':').map(int.parse).toList();
      final seconds = p[0] * 3600 + p[1] * 60 + p[2];
      expect(seconds, inInclusiveRange(297, 305), reason: text);
      await tester.pumpWidget(const SizedBox());
    });
  }

  test('ignores missing/invalid dates and sub-tolerance jitter', () {
    ServerClock.sync(null);
    ServerClock.sync('nonsense');
    ServerClock.sync(HttpDate.format(DateTime.now()));
    expect(ServerClock.now().difference(DateTime.now()).inMilliseconds.abs(),
        lessThan(50));
  });
}

class _RealOverrides extends HttpOverrides {}
