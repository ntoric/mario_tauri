// Integration test of local-network mode against a real desktop server.
//
// Needs the desktop's seeded dev server running:
//   cd frontend/src-tauri
//   LAN_TEST_SECS=120 cargo test --lib lan::tests::dev_server -- --ignored --nocapture
// then: LAN_TEST_HOST=127.0.0.1 flutter test test/local_mode_test.dart
// Skipped when LAN_TEST_HOST isn't set.

import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:mario_app/services/api_service.dart';
import 'package:mario_app/services/local_realtime.dart';
import 'package:mario_app/services/local_server_service.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  final host = Platform.environment['LAN_TEST_HOST'];
  final skip = host == null ? 'LAN_TEST_HOST not set' : null;
  const port = 47890;

  setUpAll(() => SharedPreferences.setMockInitialValues({}));

  test('reads the desktop pairing QR link', () {
    final link = LocalServerService.parsePairLink(
        'mario-pos://pair?v=1&id=srv-1&name=Mario%20Juicy%20-%20MG%20Road&host=192.168.1.20&port=47800&code=042137');
    expect(link, isNotNull);
    expect(link!.code, '042137');
    expect(link.server.name, 'Mario Juicy - MG Road');
    expect(link.server.baseUrl, 'http://192.168.1.20:47800/api');
    expect(LocalServerService.parsePairLink('https://example.com'), isNull);
    expect(LocalServerService.parsePairLink('mario-pos://pair?id=x'), isNull);
  });

  test('finds the desktop by UDP broadcast, by its name', () async {
    final found = Completer<LocalServer>();
    final sub = LocalServerService().scan().listen((list) {
      // Other Mario desktops may be on the network too: find the test one.
      for (final s in list) {
        if (s.id == 'srv-1' && !found.isCompleted) found.complete(s);
      }
    });
    final server = await found.future.timeout(const Duration(seconds: 8));
    await sub.cancel();
    expect(server.name, 'Mario Juicy - MG Road');
    expect(server.port, port);
  }, skip: skip);

  test('pairs without login and runs the order flow with live updates',
      () async {
    final svc = LocalServerService();
    final server = await svc.byAddress('$host:$port');
    expect(server, isNotNull);
    expect(server!.name, 'Mario Juicy - MG Road');

    // First connection needs the desktop's code (the dev server uses 123456).
    await expectLater(
        svc.pair(server, '000000'),
        throwsA(isA<LocalLinkException>()
            .having((e) => e.code, 'code', 'pairing_code_invalid')));
    final token = await svc.pair(server, '123456');
    // Single use: the same code can't pair again.
    await expectLater(svc.pair(server, '123456'),
        throwsA(isA<LocalLinkException>()));
    final api = ApiService()..useLocal(server.baseUrl, token);
    expect(api.isLocal, isTrue);

    final me = await api.getMe();
    expect(me.role, 'business_owner');
    final store = me.stores!.single;
    expect(store.name, 'Mario Juicy');
    expect(store.remoteBillingEnabled, isTrue);

    final tables = await api.getTables(store.id);
    expect(tables.map((t) => t.number), containsAll([7, 8]));
    final sections = await api.getTableSections(store.id);
    expect(sections.single.isDefault, isTrue);
    final items = await api.getItems(store.id);
    expect(items.single.name, 'Lemonade');
    expect((await api.getCategories(store.id)).single.name, 'Drinks');

    // Live updates.
    final changes = StreamController<List<String>>.broadcast();
    final live = LocalRealtime()
      ..start(server, token,
          onChanged: changes.add, onEnded: (_) => changes.add(['ENDED']));
    await Future.doWhile(() async {
      await Future.delayed(const Duration(milliseconds: 50));
      return !live.connected.value;
    }).timeout(const Duration(seconds: 5));
    final nextChange = changes.stream.first;

    final order = await api.createOrder({
      'tableId': 't7',
      'tableNumber': 7,
      'tableName': '7A',
      'items': [
        {'itemId': 'i1', 'quantity': 2}
      ],
      'totalAmount': 200,
      'taxAmount': 10,
      'discountAmount': 0,
      'storeId': store.id,
    });
    expect(order.tableNumber, 7);
    expect(order.items.single.quantity, 2);
    expect(await nextChange.timeout(const Duration(seconds: 3)),
        contains('order'));

    final active = await api.getOrders(store.id, status: 'active');
    expect(active.map((o) => o.id), contains(order.id));

    final moved = await api.updateOrder(order.id, {
      'tableId': 't8',
      'tableNumber': 8,
      'items': [
        {'itemId': 'i1', 'quantity': 3}
      ],
    });
    expect(moved.tableNumber, 8);

    final preview = await api.previewBill({'orderId': order.id});
    expect(preview['total'], 315);
    final bill = await api.createBill({
      'orderId': order.id,
      'storeId': store.id,
      'paymentMethod': 'cash',
    });
    expect(bill.invoiceNo, startsWith('INV'));
    await api.completeOrder(order.id, paymentMethod: 'cash');
    expect((await api.getBill(bill.id)).invoiceNo, bill.invoiceNo);
    expect(await api.getNextInvoiceNo(store.id), startsWith('INV'));

    final parcel = await api.createParcelOrder({
      'storeId': store.id,
      'items': [
        {'itemId': 'i1', 'quantity': 1}
      ],
      'paymentMethod': 'upi',
      'customerName': 'Walk-in Customer',
      'orderSource': 'pos',
    });
    expect(parcel.status, 'completed');

    // Remote billing: printed on the desktop.
    final o2 = await api.createOrder({
      'tableId': 't7',
      'tableNumber': 7,
      'items': [
        {'itemId': 'i1', 'quantity': 1}
      ],
    });
    await api.enqueueBill(
        {'orderId': o2.id, 'storeId': store.id, 'paymentMethod': 'card'});

    final bills = await api.getBills(store.id);
    expect(bills.length, greaterThanOrEqualTo(3));
    final meta = await api.getGstMeta();
    expect((meta['states'] as List).length, greaterThan(30));

    // Statistics summary comes from the desktop.
    final stats = await api.getSystemStats();
    expect(stats.tables, 2);
    expect(stats.bills, greaterThanOrEqualTo(3));
    expect(stats.users, 0); // user accounts live in the cloud

    // Cloud-only feature: clear error, not a crash or a logout.
    await expectLater(api.getUsers(), throwsA(isA<Exception>()));

    // An unknown token is refused as a local-link problem (cloud session
    // untouched).
    api.useLocal(server.baseUrl, 'bogus');
    await expectLater(
        api.getMe(),
        throwsA(isA<LocalLinkException>()
            .having((e) => e.code, 'code', 'lan_unpaired')));

    live.stop();
    await changes.close();
  }, skip: skip);
}
