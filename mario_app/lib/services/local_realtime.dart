import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import 'local_server_service.dart';

/// Live connection to the desktop: the desktop pushes `changed` events
/// (orders, bills, tables, menu…) the moment anything changes — on the
/// desktop itself, on another phone, or synced from the cloud.
class LocalRealtime {
  WebSocket? _ws;
  Timer? _retry;
  bool _stopped = true;
  int _delayMs = 1000;
  bool _everConnected = false;

  /// True while the live connection is up.
  final ValueNotifier<bool> connected = ValueNotifier(false);

  late LocalServer _server;
  late String _token;
  late void Function(List<String> entities) _onChanged;
  late void Function(String reason) _onEnded;

  /// [onChanged] gets the changed entity names (empty = reload everything).
  /// [onEnded] is called when the desktop removed this phone ("revoked") or
  /// turned mobile connections off ("disabled").
  void start(
    LocalServer server,
    String token, {
    required void Function(List<String> entities) onChanged,
    required void Function(String reason) onEnded,
  }) {
    stop();
    _server = server;
    _token = token;
    _onChanged = onChanged;
    _onEnded = onEnded;
    _stopped = false;
    _everConnected = false;
    _delayMs = 1000;
    _connect();
  }

  void stop() {
    _stopped = true;
    _retry?.cancel();
    _retry = null;
    _ws?.close();
    _ws = null;
    connected.value = false;
  }

  Future<void> _connect() async {
    if (_stopped) return;
    try {
      final ws = await WebSocket.connect(_server.wsUrl(_token))
          .timeout(const Duration(seconds: 5));
      if (_stopped) {
        ws.close();
        return;
      }
      _ws = ws;
      ws.pingInterval = const Duration(seconds: 15);
      connected.value = true;
      _delayMs = 1000;
      // After a drop, catch up on whatever changed while disconnected.
      if (_everConnected) _onChanged(const []);
      _everConnected = true;
      ws.listen(
        _handle,
        onDone: _dropped,
        onError: (_) => _dropped(),
        cancelOnError: true,
      );
    } catch (_) {
      _dropped();
    }
  }

  void _handle(dynamic data) {
    if (data is! String) return;
    try {
      final msg = jsonDecode(data) as Map<String, dynamic>;
      switch (msg['type']) {
        case 'changed':
          final entities = (msg['entities'] as List?)?.cast<String>() ?? const [];
          _onChanged(entities);
        case 'revoked':
        case 'disabled':
          final reason = msg['type'] as String;
          stop();
          _onEnded(reason);
      }
    } catch (_) {}
  }

  void _dropped() {
    _ws = null;
    connected.value = false;
    if (_stopped) return;
    // Back off 1s → 15s while the desktop is closed or out of range.
    _retry?.cancel();
    _retry = Timer(Duration(milliseconds: _delayMs), _connect);
    _delayMs = (_delayMs * 2).clamp(1000, 15000);
  }
}
