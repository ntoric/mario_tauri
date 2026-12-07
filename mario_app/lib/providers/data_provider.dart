import 'dart:async';

import 'package:flutter/material.dart';
import '../backend/backend_service.dart';
import '../models/table.dart';
import '../models/category.dart';
import '../models/item.dart';
import '../models/order.dart';
import '../models/bill.dart';
import '../models/statistics.dart';
import '../models/app_update.dart';
import 'auth_provider.dart';

class DataProvider extends ChangeNotifier {
  final BackendService _backend = BackendService();

  List<TableModel> _tables = [];
  List<TableSection> _tableSections = [];
  List<Category> _categories = [];
  List<Item> _items = [];

  // _orders holds only currently-active orders — the operational view.
  // Historical orders live in _historyOrders and are fetched on demand with
  // a date bound so the whole order history is never pulled at once.
  List<Order> _orders = [];
  List<Order> _historyOrders = [];
  DateTime? _historyFrom;
  DateTime? _historyTo;
  bool _historyLoaded = false;
  List<Bill> _bills = [];
  SystemStats? _stats;
  AppUpdate? _appUpdate;

  bool _isLoading = false;
  String? _error;

  List<TableModel> get tables => _tables;
  List<TableSection> get tableSections => _tableSections;
  List<Category> get categories => _categories;
  List<Item> get items => _items;
  List<Order> get orders => _orders;
  List<Order> get historyOrders => _historyOrders;
  List<Order> get activeOrders => _orders.where((o) => o.isActive).toList();
  List<Bill> get bills => _bills;
  SystemStats? get stats => _stats;
  AppUpdate? get appUpdate => _appUpdate;
  bool get isLoading => _isLoading;
  String? get error => _error;

  // Clears all store-scoped data. Call before switching stores or on logout so
  // the previous store's records are never shown under the new selection.
  void clearData() {
    _tables = [];
    _tableSections = [];
    _categories = [];
    _items = [];
    _orders = [];
    _historyOrders = [];
    _historyFrom = null;
    _historyTo = null;
    _historyLoaded = false;
    _bills = [];
    _stats = null;
    notifyListeners();
  }

  // ---- Live updates from the desktop (local-network mode).
  final Set<String> _pendingRemote = {};
  bool _pendingAll = false;
  Timer? _remoteTimer;

  /// The desktop reported changes ([entities] empty = everything). Bursts
  /// are coalesced so a busy counter doesn't trigger a reload per event.
  void applyRemoteChanges(AuthProvider auth, List<String> entities) {
    if (entities.isEmpty) _pendingAll = true;
    _pendingRemote.addAll(entities);
    _remoteTimer?.cancel();
    _remoteTimer = Timer(const Duration(milliseconds: 250), () async {
      final storeId = auth.currentStore?.id;
      final all = _pendingAll;
      final changed = Set<String>.of(_pendingRemote);
      _pendingAll = false;
      _pendingRemote.clear();
      if (storeId == null) return;
      bool any(List<String> names) => all || names.any(changed.contains);
      final jobs = <Future>[];
      if (any(const ['order', 'bill', 'table', 'table_section'])) {
        jobs.add(silentUpdateTablesAndOrders(storeId)
            .then((_) => _refreshHistoryIfLoaded(storeId)));
      }
      if (any(const ['category', 'item'])) {
        jobs.add(loadCategories(storeId));
        jobs.add(loadItems(storeId));
      }
      if (any(const ['store'])) {
        jobs.add(auth.refreshUser());
      }
      await Future.wait(jobs);
    });
  }

  Future<void> loadAllData(AuthProvider auth) async {
    if (auth.currentStore == null) return;

    final storeId = auth.currentStore!.id;

    await Future.wait([
      loadTables(storeId),
      loadTableSections(storeId),
      loadCategories(storeId),
      loadItems(storeId),
      loadOrders(storeId),
    ]);
  }

  Future<void> loadTables(String storeId) async {
    try {
      final data = await _backend.api.getTables(storeId);
      _tables = data;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  Future<void> loadTableSections(String storeId) async {
    try {
      final data = await _backend.api.getTableSections(storeId);
      _tableSections = data;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  /// Tables without an explicit section (NULL in the DB) belong to the
  /// store's default section. Falls back to this label when no catalog row
  /// is flagged as default — matches the desktop app.
  static const String fallbackDefaultSection = 'Section 1';

  String get defaultSectionName {
    for (final s in _tableSections) {
      if (s.isDefault) return s.name;
    }
    return fallbackDefaultSection;
  }

  /// Display-section for a table — its own section, or the store default.
  String sectionNameOf(TableModel table) => table.section ?? defaultSectionName;

  /// All section names: the catalog merged with any names still referenced by
  /// tables (so nothing hides if the two drift apart). The default section
  /// always sorts first; the rest use natural ordering.
  List<String> get sectionNames {
    final set = <String>{};
    for (final s in _tableSections) {
      set.add(s.name);
    }
    for (final t in _tables) {
      if (t.section != null) set.add(t.section!);
    }
    final defaultName = defaultSectionName;
    set.remove(defaultName);
    final rest = set.toList()..sort(_naturalCompare);
    return [defaultName, ...rest];
  }

  /// Natural (numeric-aware) string ordering so "Section 2" precedes
  /// "Section 10", mirroring localeCompare({numeric: true}) on desktop.
  static int _naturalCompare(String a, String b) {
    final chunks = RegExp(r'\d+|\D+');
    final aParts = chunks.allMatches(a).map((m) => m.group(0)!).toList();
    final bParts = chunks.allMatches(b).map((m) => m.group(0)!).toList();
    final len = aParts.length < bParts.length ? aParts.length : bParts.length;
    for (var i = 0; i < len; i++) {
      final aNum = int.tryParse(aParts[i]);
      final bNum = int.tryParse(bParts[i]);
      int cmp;
      if (aNum != null && bNum != null) {
        cmp = aNum.compareTo(bNum);
      } else {
        cmp = aParts[i].compareTo(bParts[i]);
      }
      if (cmp != 0) return cmp;
    }
    return aParts.length.compareTo(bParts.length);
  }

  Future<void> loadCategories(String storeId) async {
    try {
      final data = await _backend.api.getCategories(storeId);
      _categories = data;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  Future<void> loadItems(String storeId) async {
    try {
      final data = await _backend.api.getItems(storeId);
      _items = data;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  Future<void> loadOrders(String storeId, {String status = 'active'}) async {
    try {
      final data = await _backend.api.getOrders(storeId, status: status);
      _orders = data;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  /// Fetches historical orders (all statuses) for the given window. Used by
  /// the history/statistics screens; kept separate from [_orders] so it never
  /// disturbs the active-orders view.
  Future<void> loadHistoryOrders(
    String storeId, {
    DateTime? from,
    DateTime? to,
  }) async {
    try {
      final data = await _backend.api
          .getOrders(storeId, from: from, to: to, sort: 'paid');
      // Backend already orders by payment time; the local sort by updatedAt
      // keeps the same order against older servers that ignore sort=paid.
      data.sort((a, b) => b.updatedAt.compareTo(a.updatedAt));
      _historyOrders = data;
      _historyFrom = from;
      _historyTo = to;
      _historyLoaded = true;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  // Refreshes the history window only if a screen has loaded it before, so
  // status changes surface in Order History without eager polling.
  Future<void> _refreshHistoryIfLoaded(String storeId) async {
    if (_historyLoaded) {
      await loadHistoryOrders(storeId, from: _historyFrom, to: _historyTo);
    }
  }

  Future<void> loadBills(
    String storeId, {
    DateTime? from,
    DateTime? to,
    int? limit,
  }) async {
    try {
      final data = await _backend.api
          .getBills(storeId, from: from, to: to, limit: limit);
      _bills = data;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  Future<void> loadStats() async {
    try {
      _stats = await _backend.api.getSystemStats();
      notifyListeners();
    } catch (e) {
      _error = e.toString();
    }
  }

  Order? getOrderForTable(String tableId) {
    try {
      return _orders.firstWhere(
        (o) => o.tableId == tableId && o.isActive,
      );
    } catch (e) {
      return null;
    }
  }

  bool isTableOccupied(String tableId) {
    return getOrderForTable(tableId) != null;
  }

  Future<Order?> createOrder({
    required String tableId,
    required int tableNumber,
    String? tableName,
    required List<Map<String, dynamic>> items,
    required double totalAmount,
    required double taxAmount,
    required String storeId,
  }) async {
    try {
      final orderData = {
        'tableId': tableId,
        'tableNumber': tableNumber,
        if (tableName != null && tableName.isNotEmpty) 'tableName': tableName,
        'items': items,
        'totalAmount': totalAmount,
        'taxAmount': taxAmount,
        'discountAmount': 0,
        'storeId': storeId,
      };
      final order = await _backend.api.createOrder(orderData);
      _orders.insert(0, order);
      notifyListeners();
      return order;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return null;
    }
  }

  Future<Order?> createParcelOrder({
    required List<Map<String, dynamic>> items,
    required double totalAmount,
    required double taxAmount,
    required String storeId,
    required String paymentMethod,
    String? customerName,
    String? customerMobile,
    String orderSource = 'pos',
    String? buyerGstin,
    String? buyerName,
    String? buyerAddress,
    String? buyerStateCode,
  }) async {
    try {
      final orderData = {
        'storeId': storeId,
        'items': items,
        'totalAmount': totalAmount,
        'taxAmount': taxAmount,
        'discountAmount': 0,
        'paymentMethod': paymentMethod,
        'customerName': customerName ?? 'Walk-in Customer',
        'customerMobile': customerMobile,
        'orderSource': orderSource,
        if (buyerGstin != null && buyerGstin.isNotEmpty)
          'buyerGstin': buyerGstin,
        if (buyerName != null && buyerName.isNotEmpty) 'buyerName': buyerName,
        if (buyerAddress != null && buyerAddress.isNotEmpty)
          'buyerAddress': buyerAddress,
        if (buyerStateCode != null && buyerStateCode.isNotEmpty)
          'buyerStateCode': buyerStateCode,
      };
      final order = await _backend.api.createParcelOrder(orderData);
      _orders.insert(0, order);
      notifyListeners();
      _refreshHistoryIfLoaded(storeId);
      return order;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return null;
    }
  }

  Future<Order?> updateOrder({
    required String orderId,
    List<Map<String, dynamic>>? items,
    double? totalAmount,
    double? taxAmount,
    String? tableId,
    int? tableNumber,
    String? customerName,
    String? customerMobile,
  }) async {
    try {
      final orderData = {
        if (items != null) 'items': items,
        if (totalAmount != null) 'totalAmount': totalAmount,
        if (taxAmount != null) 'taxAmount': taxAmount,
        if (tableId != null) 'tableId': tableId,
        if (tableNumber != null) 'tableNumber': tableNumber,
        if (customerName != null) 'customerName': customerName,
        if (customerMobile != null) 'customerMobile': customerMobile,
      };

      final order = await _backend.api.updateOrder(orderId, orderData);

      final index = _orders.indexWhere((o) => o.id == orderId);
      if (index >= 0) {
        _orders[index] = order;
      }
      notifyListeners();
      return order;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return null;
    }
  }

  Future<bool> completeOrder(String orderId, {String? paymentMethod}) async {
    try {
      await _backend.api.completeOrder(orderId, paymentMethod: paymentMethod);

      final index = _orders.indexWhere((o) => o.id == orderId);
      String? storeId;
      if (index >= 0) {
        storeId = _orders[index].storeId;
        _orders[index] = Order(
          id: _orders[index].id,
          storeId: _orders[index].storeId,
          tableId: _orders[index].tableId,
          tableNumber: _orders[index].tableNumber,
          tableName: _orders[index].tableName,
          items: _orders[index].items,
          status: 'completed',
          orderType: _orders[index].orderType,
          totalAmount: _orders[index].totalAmount,
          taxAmount: _orders[index].taxAmount,
          discountAmount: _orders[index].discountAmount,
          paymentMethod: paymentMethod,
          paymentStatus: 'paid',
          customerName: _orders[index].customerName,
          customerMobile: _orders[index].customerMobile,
          orderSource: _orders[index].orderSource,
          createdAt: _orders[index].createdAt,
          updatedAt: DateTime.now(),
          createdBy: _orders[index].createdBy,
        );
      }
      notifyListeners();
      if (storeId != null) {
        _refreshHistoryIfLoaded(storeId);
      }
      return true;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return false;
    }
  }

  Future<bool> cancelOrder(String orderId, {String? reason}) async {
    try {
      final order = _orders.firstWhere(
        (o) => o.id == orderId,
        orElse: () => _historyOrders.firstWhere((o) => o.id == orderId),
      );

      await _backend.api.cancelOrder(orderId, reason: reason);

      // Reload orders from backend to ensure perfect sync
      await loadOrders(order.storeId);
      _refreshHistoryIfLoaded(order.storeId);
      return true;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return false;
    }
  }

  Future<bool> moveOrderToTable(
      String orderId, String newTableId, int newTableNumber) async {
    try {
      final order = _orders.firstWhere((o) => o.id == orderId);

      await _backend.api.updateOrder(orderId, {
        'tableId': newTableId,
        'tableNumber': newTableNumber,
        'items': order.items
            .map((i) => {
                  'itemId': i.itemId,
                  'quantity': i.quantity,
                  'item': i.item.toJson(),
                })
            .toList(),
        'totalAmount': order.totalAmount,
        'taxAmount': order.taxAmount,
      });

      // Reload orders from the backend to ensure perfect state synchronization
      await loadOrders(order.storeId);
      return true;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return false;
    }
  }

  /// Combines the order of another occupied table ([mergeOrderId]) into
  /// [orderId]. The absorbed order is marked 'merged' server-side and its
  /// table is freed; the returned order carries the combined items/totals.
  Future<Order?> mergeOrders(String orderId, String mergeOrderId) async {
    try {
      final order = _orders.firstWhere((o) => o.id == orderId);

      final merged = await _backend.api.mergeOrders(orderId, mergeOrderId);

      // Reload orders from the backend to pick up the absorbed order's
      // 'merged' status and the expanded primary order.
      await loadOrders(order.storeId);
      return merged;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return null;
    }
  }

  Future<String> getNextInvoiceNo(String storeId) async {
    return await _backend.api.getNextInvoiceNo(storeId);
  }

  // Server-side bill computation preview — returns the same tax/invoice
  // structure the backend will issue, without writing anything.
  Future<Map<String, dynamic>?> previewBill(Map<String, dynamic> body) async {
    try {
      return await _backend.api.previewBill(body);
    } catch (e) {
      _error = e.toString();
      return null;
    }
  }

  Future<Bill?> fetchBill(String id) async {
    try {
      return await _backend.api.getBill(id);
    } catch (e) {
      _error = e.toString();
      return null;
    }
  }

  Future<Map<String, dynamic>?> fetchGstMeta() async {
    try {
      return await _backend.api.getGstMeta();
    } catch (e) {
      _error = e.toString();
      return null;
    }
  }

  Future<Bill?> createBill(Map<String, dynamic> billData) async {
    try {
      final bill = await _backend.api.createBill(billData);
      _bills.insert(0, bill);
      notifyListeners();
      return bill;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return null;
    }
  }

  Future<bool> enqueueBill(Map<String, dynamic> billData) async {
    try {
      await _backend.api.enqueueBill(billData);
      return true;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return false;
    }
  }

  Future<List<Map<String, dynamic>>> fetchBillQueue(String storeId) async {
    try {
      return await _backend.api.getBillQueue(storeId);
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return [];
    }
  }

  void clearError() {
    _error = null;
    notifyListeners();
  }

  Future<bool> silentUpdateTablesAndOrders(String storeId) async {
    try {
      final newTables = await _backend.api.getTables(storeId);
      final newSections = await _backend.api.getTableSections(storeId);
      final newOrders = await _backend.api.getOrders(storeId, status: 'active');

      bool tablesChanged = false;
      if (newTables.length != _tables.length) {
        tablesChanged = true;
      } else {
        for (int i = 0; i < newTables.length; i++) {
          if (!_areTablesEqual(newTables[i], _tables[i])) {
            tablesChanged = true;
            break;
          }
        }
      }

      bool ordersChanged = false;
      if (newOrders.length != _orders.length) {
        ordersChanged = true;
      } else {
        for (int i = 0; i < newOrders.length; i++) {
          if (!_areOrdersEqual(newOrders[i], _orders[i])) {
            ordersChanged = true;
            break;
          }
        }
      }

      bool sectionsChanged = false;
      if (newSections.length != _tableSections.length) {
        sectionsChanged = true;
      } else {
        for (int i = 0; i < newSections.length; i++) {
          final a = newSections[i];
          final b = _tableSections[i];
          if (a.id != b.id || a.name != b.name || a.isDefault != b.isDefault) {
            sectionsChanged = true;
            break;
          }
        }
      }

      if (tablesChanged || sectionsChanged || ordersChanged) {
        _tables = newTables;
        _tableSections = newSections;
        _orders = newOrders;
        notifyListeners();
        return true;
      }
    } catch (e, stack) {
      debugPrint('Silent update failed: $e');
      debugPrintStack(stackTrace: stack);
    }
    return false;
  }

  bool _areTablesEqual(TableModel a, TableModel b) {
    return a.id == b.id &&
        a.storeId == b.storeId &&
        a.number == b.number &&
        a.name == b.name &&
        a.seats == b.seats &&
        a.isActive == b.isActive &&
        a.section == b.section;
  }

  bool _areOrdersEqual(Order a, Order b) {
    if (a.id != b.id ||
        a.storeId != b.storeId ||
        a.tableId != b.tableId ||
        a.tableNumber != b.tableNumber ||
        a.tableName != b.tableName ||
        a.status != b.status ||
        a.totalAmount != b.totalAmount ||
        a.taxAmount != b.taxAmount ||
        a.discountAmount != b.discountAmount ||
        a.paymentMethod != b.paymentMethod ||
        a.paymentStatus != b.paymentStatus ||
        a.createdBy != b.createdBy ||
        a.orderSource != b.orderSource ||
        a.items.length != b.items.length ||
        a.customerName != b.customerName ||
        a.customerMobile != b.customerMobile) {
      return false;
    }

    for (int i = 0; i < a.items.length; i++) {
      final itemA = a.items[i];
      final itemB = b.items[i];
      if (itemA.itemId != itemB.itemId ||
          itemA.quantity != itemB.quantity ||
          itemA.unitPrice != itemB.unitPrice ||
          itemA.taxPercent != itemB.taxPercent ||
          itemA.notes != itemB.notes ||
          itemA.item.name != itemB.item.name ||
          itemA.item.price != itemB.item.price) {
        return false;
      }
    }

    return true;
  }

  Future<void> loadAppUpdate({String platform = 'mobile'}) async {
    try {
      _appUpdate = await _backend.api.getAppUpdate(platform: platform);
      notifyListeners();
    } catch (e) {
      _error = e.toString();
      notifyListeners();
    }
  }

  Future<AppUpdate?> updateAppUpdate({
    required String platform,
    required bool enabled,
    required String version,
    required String downloadUrl,
    String? releaseNotes,
  }) async {
    try {
      final update = await _backend.api.updateAppUpdate({
        'platform': platform,
        'enabled': enabled,
        'version': version,
        'downloadUrl': downloadUrl,
        'releaseNotes': releaseNotes ?? '',
      });
      _appUpdate = update;
      notifyListeners();
      return update;
    } catch (e) {
      _error = e.toString();
      notifyListeners();
      return null;
    }
  }
}
