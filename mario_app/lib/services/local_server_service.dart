import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:bonsoir/bonsoir.dart';
import 'package:device_info_plus/device_info_plus.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:http/http.dart' as http;
import 'package:shared_preferences/shared_preferences.dart';
import 'package:uuid/uuid.dart';

import 'api_service.dart';

/// A Mario desktop app serving phones on the local network.
class LocalServer {
  /// Stable id of the desktop (survives IP changes).
  final String id;

  /// Human name, e.g. "Mario Juicy - MG Road" (the store and branch).
  final String name;
  final String host;
  final int port;

  const LocalServer({
    required this.id,
    required this.name,
    required this.host,
    required this.port,
  });

  String get _hostPart => host.contains(':') ? '[$host]' : host;
  String get baseUrl => 'http://$_hostPart:$port/api';
  String wsUrl(String token) =>
      'ws://$_hostPart:$port/api/local/ws?token=${Uri.encodeQueryComponent(token)}';

  LocalServer copyWith({String? name, String? host, int? port}) => LocalServer(
        id: id,
        name: name ?? this.name,
        host: host ?? this.host,
        port: port ?? this.port,
      );

  Map<String, dynamic> toJson() =>
      {'id': id, 'name': name, 'host': host, 'port': port};

  factory LocalServer.fromJson(Map<String, dynamic> j) => LocalServer(
        id: j['id'] as String,
        name: (j['name'] as String?) ?? 'Mario desktop',
        host: j['host'] as String,
        port: (j['port'] as num).toInt(),
      );
}

/// Finds Mario desktops on the local network and pairs this phone with one.
///
/// Discovery uses mDNS/DNS-SD (`_mario-pos._tcp`, Android NSD) and, in
/// parallel, a UDP broadcast probe answered by the desktop — some routers
/// drop multicast, so either path alone is enough.
class LocalServerService {
  static final LocalServerService _instance = LocalServerService._internal();
  factory LocalServerService() => _instance;
  LocalServerService._internal();

  static const String serviceType = '_mario-pos._tcp';
  static const int discoveryPort = 47801;
  static const String _probe = 'MARIO_DISCOVER_V1';
  static const int defaultPort = 47800;

  static const String _kServer = 'local_server';
  static const String _kMode = 'connection_mode';
  static const String _kDeviceId = 'local_device_id';
  static const FlutterSecureStorage _secure = FlutterSecureStorage();

  final http.Client _http = http.Client();

  // ------------------------------------------------------------ discovery

  /// Emits the desktops found so far (deduplicated by id) until cancelled.
  Stream<List<LocalServer>> scan() {
    final found = <String, LocalServer>{};
    late StreamController<List<LocalServer>> controller;
    BonsoirDiscovery? mdns;
    StreamSubscription? mdnsSub;
    final udp = <(RawDatagramSocket, InternetAddress)>[];
    Timer? probeTimer;

    void add(LocalServer s) {
      if (controller.isClosed) return;
      found[s.id] = s;
      final list = found.values.toList()
        ..sort((a, b) => a.name.toLowerCase().compareTo(b.name.toLowerCase()));
      controller.add(list);
    }

    Future<void> startMdns() async {
      try {
        final d = BonsoirDiscovery(type: serviceType);
        mdns = d;
        await d.initialize();
        mdnsSub = d.eventStream?.listen((event) {
          final service = event.service;
          if (service == null) return;
          switch (event) {
            case BonsoirDiscoveryServiceFoundEvent():
              d.serviceResolver.resolveService(service);
            case BonsoirDiscoveryServiceResolvedEvent():
            case BonsoirDiscoveryServiceUpdatedEvent():
              final host = service.host;
              final id = service.attributes['id'];
              if (host == null || host.isEmpty || id == null) return;
              add(LocalServer(
                id: id,
                name: service.attributes['name'] ?? service.name,
                host: host.endsWith('.') ? host.substring(0, host.length - 1) : host,
                port: service.port,
              ));
            default:
              break;
          }
        });
        await d.start();
      } catch (_) {
        // mDNS unavailable — UDP discovery still runs.
      }
    }

    Future<void> startUdp() async {
      // One socket per broadcast target: a send to an address without a
      // route (e.g. 255.255.255.255 on some systems) closes its socket, and
      // must not take the working subnet probe down with it.
      for (final target in await _broadcastTargets()) {
        try {
          final sock = await RawDatagramSocket.bind(InternetAddress.anyIPv4, 0);
          sock.broadcastEnabled = true;
          final probe = (sock, target);
          udp.add(probe);
          sock.listen((ev) {
            if (ev == RawSocketEvent.closed) {
              udp.remove(probe);
              return;
            }
            if (ev != RawSocketEvent.read) return;
            final dg = sock.receive();
            if (dg == null) return;
            try {
              final j = jsonDecode(utf8.decode(dg.data)) as Map<String, dynamic>;
              add(LocalServer(
                id: j['serverId'] as String,
                name: (j['name'] as String?) ?? 'Mario desktop',
                host: dg.address.address,
                port: (j['port'] as num).toInt(),
              ));
            } catch (_) {}
          }, onError: (_) => udp.remove(probe));
        } catch (_) {}
      }
      void sendProbes() {
        for (final (sock, target) in List.of(udp)) {
          try {
            sock.send(utf8.encode(_probe), target, discoveryPort);
          } catch (_) {}
        }
      }

      sendProbes();
      probeTimer = Timer.periodic(const Duration(seconds: 2), (_) => sendProbes());
    }

    controller = StreamController<List<LocalServer>>(
      onListen: () {
        startMdns();
        startUdp();
      },
      onCancel: () async {
        probeTimer?.cancel();
        for (final (sock, _) in udp) {
          sock.close();
        }
        udp.clear();
        await mdnsSub?.cancel();
        try {
          await mdns?.stop();
        } catch (_) {}
      },
    );
    return controller.stream;
  }

  /// 255.255.255.255 plus each Wi-Fi subnet's broadcast address (assuming
  /// the common /24), since some phones don't deliver the global one.
  Future<List<InternetAddress>> _broadcastTargets() async {
    final targets = <String>{'255.255.255.255'};
    try {
      final ifaces = await NetworkInterface.list(
          type: InternetAddressType.IPv4, includeLoopback: false);
      for (final i in ifaces) {
        for (final a in i.addresses) {
          final p = a.address.split('.');
          if (p.length == 4) targets.add('${p[0]}.${p[1]}.${p[2]}.255');
        }
      }
    } catch (_) {}
    return targets.map(InternetAddress.new).toList();
  }

  // ------------------------------------------------------------ server calls

  /// The desktop's identity and readiness, or null when unreachable.
  Future<Map<String, dynamic>?> info(String host, int port) async {
    final server = LocalServer(id: '', name: '', host: host, port: port);
    try {
      final r = await _http
          .get(Uri.parse('${server.baseUrl}/local/info'))
          .timeout(const Duration(seconds: 3));
      if (r.statusCode != 200) return null;
      return jsonDecode(r.body) as Map<String, dynamic>;
    } catch (_) {
      return null;
    }
  }

  /// A desktop entered by address ("192.168.1.20" or "192.168.1.20:47800").
  Future<LocalServer?> byAddress(String address) async {
    final a = address.trim();
    if (a.isEmpty) return null;
    var host = a;
    var port = defaultPort;
    final m = RegExp(r'^(.+):(\d+)$').firstMatch(a);
    if (m != null && !a.startsWith('[')) {
      host = m.group(1)!;
      port = int.parse(m.group(2)!);
    }
    final i = await info(host, port);
    if (i == null) return null;
    return LocalServer(
        id: i['serverId'] as String,
        name: (i['name'] as String?) ?? host,
        host: host,
        port: port);
  }

  /// Pair this phone using the 6-digit [code] shown on the desktop (first
  /// connection only; afterwards the returned device token is used).
  Future<String> pair(LocalServer s, String code) async {
    final r = await _http
        .post(
          Uri.parse('${s.baseUrl}/local/pair'),
          headers: {'Content-Type': 'application/json'},
          body: jsonEncode({
            'deviceId': await deviceId(),
            'deviceName': await deviceName(),
            'code': code,
          }),
        )
        .timeout(const Duration(seconds: 5));
    final body = r.body.isEmpty ? <String, dynamic>{} : jsonDecode(r.body);
    if (r.statusCode == 200 && body['token'] != null) {
      return body['token'] as String;
    }
    throw LocalLinkException(
      (body['error'] as String?) ?? 'Could not connect to the desktop',
      code: body['code'] as String?,
      status: r.statusCode,
    );
  }

  /// Parse the desktop's pairing QR code:
  /// `mario-pos://pair?v=1&id=..&name=..&host=..&port=..&code=..`.
  static ({LocalServer server, String code})? parsePairLink(String raw) {
    final uri = Uri.tryParse(raw.trim());
    if (uri == null || uri.scheme != 'mario-pos' || uri.host != 'pair') {
      return null;
    }
    final q = uri.queryParameters;
    final id = q['id'], host = q['host'], code = q['code'];
    final port = int.tryParse(q['port'] ?? '');
    if (id == null || host == null || code == null || port == null) return null;
    return (
      server: LocalServer(
          id: id, name: q['name'] ?? 'Mario desktop', host: host, port: port),
      code: code,
    );
  }

  // ------------------------------------------------------------ identity

  Future<String> deviceId() async {
    final prefs = await SharedPreferences.getInstance();
    var id = prefs.getString(_kDeviceId);
    if (id == null) {
      id = const Uuid().v4();
      await prefs.setString(_kDeviceId, id);
    }
    return id;
  }

  /// Shown on the desktop's device list, e.g. "Samsung Galaxy A51".
  Future<String> deviceName() async {
    try {
      final info = DeviceInfoPlugin();
      if (Platform.isAndroid) {
        final a = await info.androidInfo;
        final brand = a.manufacturer.isEmpty
            ? ''
            : '${a.manufacturer[0].toUpperCase()}${a.manufacturer.substring(1)} ';
        return '$brand${a.model}'.trim();
      }
      if (Platform.isIOS) {
        final i = await info.iosInfo;
        return i.name;
      }
    } catch (_) {}
    return 'Phone';
  }

  // ------------------------------------------------------------ saved state

  /// Local (desktop on this network) is the default: only an explicit
  /// choice of the cloud sign-in turns it off. Installs from before this
  /// default that already hold a cloud session ([hasCloudSession]) and
  /// never stored a mode stay on the cloud.
  Future<bool> isLocalMode({bool hasCloudSession = false}) async {
    final prefs = await SharedPreferences.getInstance();
    final mode = prefs.getString(_kMode);
    if (mode == null) return !hasCloudSession;
    return mode == 'local';
  }

  Future<void> setLocalMode(bool local) async {
    final prefs = await SharedPreferences.getInstance();
    await prefs.setString(_kMode, local ? 'local' : 'cloud');
  }

  Future<LocalServer?> savedServer() async {
    final prefs = await SharedPreferences.getInstance();
    final raw = prefs.getString(_kServer);
    if (raw == null) return null;
    try {
      return LocalServer.fromJson(jsonDecode(raw) as Map<String, dynamic>);
    } catch (_) {
      return null;
    }
  }

  Future<void> save(LocalServer s, String token) async {
    final prefs = await SharedPreferences.getInstance();
    await prefs.setString(_kServer, jsonEncode(s.toJson()));
    await _secure.write(key: 'local_token_${s.id}', value: token);
  }

  Future<String?> token(String serverId) =>
      _secure.read(key: 'local_token_$serverId');

  Future<void> forgetToken(String serverId) =>
      _secure.delete(key: 'local_token_$serverId');

  /// Find the last-used desktop: at its last address first (instant), else
  /// by scanning for its id (it may have a new IP). Null if not found.
  Future<LocalServer?> reachSaved(
      {Duration scanFor = const Duration(seconds: 6)}) async {
    final saved = await savedServer();
    if (saved == null) return null;
    final i = await info(saved.host, saved.port);
    if (i != null && i['serverId'] == saved.id) {
      return saved.copyWith(name: i['name'] as String?);
    }
    final completer = Completer<LocalServer?>();
    late StreamSubscription sub;
    sub = scan().listen((list) {
      for (final s in list) {
        if (s.id == saved.id && !completer.isCompleted) completer.complete(s);
      }
    });
    final timer = Timer(scanFor, () {
      if (!completer.isCompleted) completer.complete(null);
    });
    final result = await completer.future;
    timer.cancel();
    await sub.cancel();
    return result;
  }
}
