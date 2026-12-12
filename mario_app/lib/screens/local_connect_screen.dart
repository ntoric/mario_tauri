import 'dart:async';

import 'package:flutter/material.dart';
import 'package:provider/provider.dart';

import '../providers/auth_provider.dart';
import '../providers/data_provider.dart';
import '../providers/theme_provider.dart';
import '../services/local_server_service.dart';
import '../utils/constants.dart';
import '../widgets/powered_by_gooseroot.dart';
import 'home_screen.dart';
import 'login_screen.dart';
import 'qr_scan_screen.dart';

/// Finds Mario desktops on this Wi-Fi and connects to one — no login.
///
/// With [autoConnect], the last-used desktop is connected as soon as it
/// shows up (used at startup); after "Change desktop" the user picks.
class LocalConnectScreen extends StatefulWidget {
  final bool autoConnect;
  final String? message;

  const LocalConnectScreen({super.key, this.autoConnect = true, this.message});

  @override
  State<LocalConnectScreen> createState() => _LocalConnectScreenState();
}

class _LocalConnectScreenState extends State<LocalConnectScreen> {
  final LocalServerService _service = LocalServerService();
  StreamSubscription<List<LocalServer>>? _scan;
  Timer? _scanTimeout;
  List<LocalServer> _servers = [];
  LocalServer? _saved;
  bool _scanning = false;
  bool _autoTried = false;
  String? _connectingId;

  @override
  void initState() {
    super.initState();
    _service.savedServer().then((s) {
      if (mounted) setState(() => _saved = s);
    });
    _startScan();
  }

  @override
  void dispose() {
    _stopScan();
    super.dispose();
  }

  void _startScan() {
    _stopScan();
    setState(() {
      _scanning = true;
      _servers = [];
    });
    _scan = _service.scan().listen((list) {
      if (!mounted) return;
      setState(() => _servers = list);
      final saved = _saved;
      if (widget.autoConnect && !_autoTried && saved != null) {
        for (final s in list) {
          if (s.id == saved.id) {
            _autoTried = true;
            // Only reconnect silently when this phone is already paired.
            _service.token(s.id).then((t) {
              if (t != null && mounted) _connect(s);
            });
            break;
          }
        }
      }
    });
    // Keep listening briefly; the list stays on screen afterwards.
    _scanTimeout = Timer(const Duration(seconds: 12), () {
      _stopScan();
      if (mounted) setState(() => _scanning = false);
    });
  }

  void _stopScan() {
    _scanTimeout?.cancel();
    _scan?.cancel();
    _scan = null;
  }

  /// Connect; the first time (or after the desktop removed this phone) ask
  /// for the 6-digit code shown on the desktop. A scanned QR code supplies it.
  Future<void> _connect(LocalServer server, {String? code}) async {
    if (_connectingId != null) return;
    setState(() => _connectingId = server.id);
    final auth = context.read<AuthProvider>();
    var ok = await auth.connectLocal(server, code: code);
    String? codeError;
    if (!ok && code != null && auth.lastLinkCode == 'pairing_code_invalid') {
      codeError = auth.localMessage; // e.g. an old QR code: type the new one
    }
    while (!ok &&
        mounted &&
        (auth.codeRequiredFor == server.id || codeError != null)) {
      final entered = await showDialog<String>(
        context: context,
        barrierDismissible: false,
        builder: (_) => _PairCodeDialog(serverName: server.name, error: codeError),
      );
      if (entered == null || !mounted) break;
      ok = await auth.connectLocal(server, code: entered);
      codeError = !ok && auth.lastLinkCode == 'pairing_code_invalid'
          ? auth.localMessage
          : null;
    }
    if (!mounted) return;
    if (ok) {
      _stopScan();
      await context.read<DataProvider>().loadAllData(auth);
      if (!mounted) return;
      Navigator.of(context).pushAndRemoveUntil(
        MaterialPageRoute(builder: (_) => const HomeScreen()),
        (route) => false,
      );
      return;
    }
    setState(() => _connectingId = null);
  }

  Future<void> _enterAddress() async {
    final controller = TextEditingController();
    final address = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Desktop address'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              'Shown on the desktop in Settings → Business Settings → Mobile Devices.',
              style: TextStyle(fontSize: 13, color: AppColors.muted),
            ),
            const SizedBox(height: 12),
            TextField(
              controller: controller,
              autofocus: true,
              keyboardType: TextInputType.url,
              decoration: const InputDecoration(hintText: '192.168.1.20:47800'),
              onSubmitted: (v) => Navigator.pop(ctx, v),
            ),
          ],
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          ElevatedButton(
            onPressed: () => Navigator.pop(ctx, controller.text),
            child: const Text('Connect'),
          ),
        ],
      ),
    );
    if (address == null || address.trim().isEmpty || !mounted) return;
    final server = await _service.byAddress(address);
    if (!mounted) return;
    if (server == null) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('No Mario desktop answered at that address'),
          behavior: SnackBarBehavior.floating,
        ),
      );
      return;
    }
    await _connect(server);
  }

  Future<void> _scanQr() async {
    final raw = await Navigator.of(context).push<String>(
      MaterialPageRoute(builder: (_) => const QrScanScreen()),
    );
    if (raw == null || !mounted) return;
    final link = LocalServerService.parsePairLink(raw);
    if (link == null) return;
    var server = link.server;
    // The desktop may have more than one address: prefer the one in the
    // code, else wherever discovery found the same desktop.
    final info = await _service.info(server.host, server.port);
    if (!mounted) return;
    if (info == null || info['serverId'] != server.id) {
      final found = _servers.where((s) => s.id == server.id).toList();
      if (found.isEmpty) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text("Can't reach “${server.name}”. Make sure this phone is on the same Wi-Fi as the desktop."),
            behavior: SnackBarBehavior.floating,
          ),
        );
        return;
      }
      server = found.first;
    } else {
      server = server.copyWith(name: info['name'] as String?);
    }
    await _connect(server, code: link.code);
  }

  Future<void> _useCloud() async {
    _stopScan();
    await context.read<AuthProvider>().useCloudLogin();
    if (!mounted) return;
    Navigator.of(context).pushAndRemoveUntil(
      MaterialPageRoute(builder: (_) => const LoginScreen()),
      (route) => false,
    );
  }

  @override
  Widget build(BuildContext context) {
    final auth = context.watch<AuthProvider>();
    context.watch<ThemeProvider>();
    final message = auth.localMessage ?? widget.message;
    final isWide = ResponsiveHelper.isTablet(context) || ResponsiveHelper.isDesktop(context);

    return Scaffold(
      backgroundColor: AppColors.background,
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.symmetric(horizontal: 24),
            child: ConstrainedBox(
              constraints: BoxConstraints(maxWidth: isWide ? 440 : double.infinity),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  const SizedBox(height: 40),
                  Container(
                    width: 92,
                    height: 92,
                    decoration: ClayStyles.surface(radiusValue: 20),
                    child: Icon(Icons.desktop_windows_outlined, size: 40, color: AppColors.primary),
                  ),
                  const SizedBox(height: 26),
                  Text(
                    'Connect to your desktop',
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontSize: 24,
                      fontWeight: FontWeight.w700,
                      color: AppColors.heading,
                      letterSpacing: -0.48,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Text(
                    'Works on the same Wi-Fi as the Mario desktop app — no internet or login needed.',
                    textAlign: TextAlign.center,
                    style: TextStyle(fontSize: 14, color: AppColors.muted),
                  ),
                  const SizedBox(height: 24),
                  SizedBox(
                    width: double.infinity,
                    height: 52,
                    child: ElevatedButton.icon(
                      onPressed: _connectingId == null ? _scanQr : null,
                      icon: const Icon(Icons.qr_code_scanner),
                      label: const Text(
                        'Scan QR code',
                        style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
                      ),
                      style: ElevatedButton.styleFrom(
                        backgroundColor: AppColors.primary,
                        foregroundColor: Colors.white,
                        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(14)),
                      ),
                    ),
                  ),
                  const SizedBox(height: 8),
                  Text(
                    'First time? Scan the QR code, or pick your desktop below and enter its 6-digit code.',
                    textAlign: TextAlign.center,
                    style: TextStyle(fontSize: 12, color: AppColors.muted),
                  ),
                  const SizedBox(height: 18),
                  Container(
                    padding: const EdgeInsets.all(20),
                    decoration: ClayStyles.surface(radiusValue: 28),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        if (message != null) ...[
                          _Notice(message),
                          const SizedBox(height: 16),
                        ],
                        Row(
                          children: [
                            Expanded(
                              child: Text(
                                'Desktops on this network',
                                style: TextStyle(
                                  fontSize: 13,
                                  fontWeight: FontWeight.w600,
                                  color: AppColors.heading,
                                ),
                              ),
                            ),
                            if (_scanning)
                              const SizedBox(
                                width: 16,
                                height: 16,
                                child: CircularProgressIndicator(strokeWidth: 2),
                              )
                            else
                              TextButton.icon(
                                onPressed: _startScan,
                                icon: const Icon(Icons.refresh, size: 18),
                                label: const Text('Search again'),
                              ),
                          ],
                        ),
                        const SizedBox(height: 12),
                        if (_servers.isEmpty)
                          Padding(
                            padding: const EdgeInsets.symmetric(vertical: 12),
                            child: Text(
                              _scanning
                                  ? 'Searching…'
                                  : 'No desktop found. Make sure the Mario desktop app is open and signed in, on the same Wi-Fi, '
                                      'and that mobile connections are on (Settings → Business Settings → Mobile Devices).',
                              style: TextStyle(fontSize: 13, color: AppColors.muted, height: 1.4),
                            ),
                          )
                        else
                          ..._servers.map((s) => _ServerTile(
                                server: s,
                                lastUsed: s.id == _saved?.id,
                                connecting: _connectingId == s.id,
                                enabled: _connectingId == null,
                                onTap: () => _connect(s),
                              )),
                        const SizedBox(height: 4),
                        Align(
                          alignment: Alignment.centerLeft,
                          child: TextButton.icon(
                            onPressed: _connectingId == null ? _enterAddress : null,
                            icon: const Icon(Icons.edit_outlined, size: 18),
                            label: const Text('Enter address manually'),
                          ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(height: 22),
                  Row(
                    children: [
                      Expanded(child: Divider(color: AppColors.muted.withValues(alpha: 0.3))),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        child: Text('or', style: TextStyle(fontSize: 12, color: AppColors.muted)),
                      ),
                      Expanded(child: Divider(color: AppColors.muted.withValues(alpha: 0.3))),
                    ],
                  ),
                  const SizedBox(height: 16),
                  SizedBox(
                    width: double.infinity,
                    height: 50,
                    child: OutlinedButton.icon(
                      onPressed: _connectingId == null ? _useCloud : null,
                      icon: const Icon(Icons.cloud_outlined, size: 20),
                      label: const Text(
                        'Sign in to cloud account',
                        style: TextStyle(fontWeight: FontWeight.w600),
                      ),
                      style: OutlinedButton.styleFrom(
                        foregroundColor: AppColors.primary,
                        side: BorderSide(color: AppColors.primary),
                        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(14)),
                      ),
                    ),
                  ),
                  const SizedBox(height: 20),
                  const Center(child: PoweredByGooseroot()),
                  const SizedBox(height: 32),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _ServerTile extends StatelessWidget {
  final LocalServer server;
  final bool lastUsed;
  final bool connecting;
  final bool enabled;
  final VoidCallback onTap;

  const _ServerTile({
    required this.server,
    required this.lastUsed,
    required this.connecting,
    required this.enabled,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: Material(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(16),
        child: InkWell(
          borderRadius: BorderRadius.circular(16),
          onTap: enabled ? onTap : null,
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 14),
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(16),
              border: Border.all(color: lastUsed ? AppColors.primary : AppColors.lineStrong),
            ),
            child: Row(
              children: [
                Container(
                  width: 40,
                  height: 40,
                  decoration: BoxDecoration(
                    color: AppColors.primarySoft.withOpacity(0.7),
                    borderRadius: BorderRadius.circular(12),
                  ),
                  child: Icon(Icons.storefront, color: AppColors.primary, size: 20),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        server.name,
                        style: TextStyle(
                          fontSize: 15,
                          fontWeight: FontWeight.w600,
                          color: AppColors.heading,
                        ),
                      ),
                      if (lastUsed)
                        Padding(
                          padding: const EdgeInsets.only(top: 2),
                          child: Text(
                            'Last used',
                            style: TextStyle(fontSize: 12, color: AppColors.primary),
                          ),
                        ),
                    ],
                  ),
                ),
                if (connecting)
                  const SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2))
                else
                  Icon(Icons.chevron_right, color: AppColors.muted),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _Notice extends StatelessWidget {
  final String text;
  const _Notice(this.text);

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: AppColors.dangerTint,
        borderRadius: BorderRadius.circular(14),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Icon(Icons.info_outline, color: AppColors.danger, size: 20),
          const SizedBox(width: 12),
          Expanded(
            child: Text(
              text,
              style: const TextStyle(color: AppColors.danger, fontSize: 13, fontWeight: FontWeight.w500),
            ),
          ),
        ],
      ),
    );
  }
}


/// Asks for the 6-digit pairing code shown on the desktop.
class _PairCodeDialog extends StatefulWidget {
  final String serverName;
  final String? error;
  const _PairCodeDialog({required this.serverName, this.error});

  @override
  State<_PairCodeDialog> createState() => _PairCodeDialogState();
}

class _PairCodeDialogState extends State<_PairCodeDialog> {
  final _controller = TextEditingController();

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  bool get _complete => _controller.text.length == 6;

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Enter pairing code'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            'Type the 6-digit code shown on “${widget.serverName}” under Settings → Business Settings → Mobile Devices. You only need it the first time.',
            style: TextStyle(fontSize: 13, color: AppColors.muted, height: 1.4),
          ),
          const SizedBox(height: 16),
          TextField(
            controller: _controller,
            autofocus: true,
            keyboardType: TextInputType.number,
            maxLength: 6,
            textAlign: TextAlign.center,
            style: const TextStyle(fontSize: 28, fontWeight: FontWeight.w700, letterSpacing: 10),
            decoration: InputDecoration(
              counterText: '',
              hintText: '••••••',
              errorText: widget.error,
              errorMaxLines: 3,
            ),
            onChanged: (v) {
              final digits = v.replaceAll(RegExp(r'[^0-9]'), '');
              if (digits != v) {
                _controller.value = TextEditingValue(
                  text: digits,
                  selection: TextSelection.collapsed(offset: digits.length),
                );
              }
              setState(() {});
              if (digits.length == 6) Navigator.pop(context, digits);
            },
          ),
        ],
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        ElevatedButton(
          onPressed: _complete ? () => Navigator.pop(context, _controller.text) : null,
          child: const Text('Connect'),
        ),
      ],
    );
  }
}
