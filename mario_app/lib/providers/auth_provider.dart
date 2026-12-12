import 'package:flutter/foundation.dart';
import 'package:shared_preferences/shared_preferences.dart';
import '../backend/backend_service.dart';
import '../models/user.dart';
import '../services/local_realtime.dart';
import '../services/local_server_service.dart';

class AuthProvider extends ChangeNotifier {
  final BackendService _backend = BackendService();

  User? _user;
  Store? _currentStore;
  bool _isLoading = false;
  String? _error;
  bool _isAuthenticated = false;
  bool _isBackendConnected = false;

  // ---- Local-network mode: connected to the desktop app, no login.
  final LocalServerService _localService = LocalServerService();
  final LocalRealtime _realtime = LocalRealtime();
  bool _initializing = true;
  bool _isLocal = false;
  LocalServer? _localServer;
  bool _showLocalPicker = false;
  String? _localMessage;
  String? _connectingTo;
  // Desktop that asked for its pairing code (first connection / removed).
  String? _codeRequiredFor;
  String? _lastLinkCode;

  /// Set by the app shell: reload data when the desktop reports changes.
  void Function(List<String> entities)? onRemoteChanges;

  /// Set by the app shell: the desktop dropped this phone (blocked/removed,
  /// mobile connections turned off, desktop signed out).
  void Function(String message)? onLocalLost;

  bool get isInitializing => _initializing;
  bool get isLocal => _isLocal;
  LocalServer? get localServer => _localServer;
  bool get showLocalPicker => _showLocalPicker;
  String? get localMessage => _localMessage;
  String? get connectingTo => _connectingTo;

  /// Id of the desktop waiting for its 6-digit pairing code, if any.
  String? get codeRequiredFor => _codeRequiredFor;

  /// The desktop's reason for the last refused connection, e.g.
  /// `pairing_code_invalid`, `pairing_locked`, `lan_blocked`.
  String? get lastLinkCode => _lastLinkCode;
  ValueListenable<bool> get localLive => _realtime.connected;

  User? get user => _user;
  Store? get currentStore => _currentStore;
  bool get isLoading => _isLoading;
  String? get error => _error;
  bool get isAuthenticated => _isAuthenticated;
  bool get isBackendConnected => _isBackendConnected;
  BackendService get backend => _backend;

  bool get canViewStats =>
    _user?.role == 'superadmin' || _user?.role == 'business_owner' || _user?.role == 'business_admin';

  Store? _resolveCurrentStore(User user) {
    final stores = user.stores;
    if (stores == null || stores.isEmpty) return null;

    if (user.storeId != null) {
      for (final store in stores) {
        if (store.id == user.storeId) {
          return store;
        }
      }
    }

    return stores.first;
  }

  Future<void> initialize() async {
    await _backend.initialize();

    // Default (and last used): the desktop on the local network. Reconnect
    // automatically when it's reachable; otherwise show the desktop picker,
    // which offers the cloud sign-in at the bottom.
    if (await _localService.isLocalMode(
        hasCloudSession: _backend.currentToken != null)) {
      final saved = await _localService.savedServer();
      if (saved != null) {
        _connectingTo = saved.name;
        notifyListeners();
        final reached = await _localService.reachSaved();
        if (reached != null) {
          try {
            await _connectLocal(reached);
          } catch (e) {
            _localMessage = _describe(e);
          }
        } else {
          _localMessage =
              "Couldn't find “${saved.name}”. Make sure the Mario desktop app is open and on the same Wi-Fi.";
        }
      }
      _connectingTo = null;
      _showLocalPicker = !_isAuthenticated;
      _initializing = false;
      notifyListeners();
      return;
    }
    await _initializeCloud();
    _initializing = false;
    notifyListeners();
  }

  Future<void> _initializeCloud() async {

    // Try to load saved base URL and check connection
    final prefs = await SharedPreferences.getInstance();
    final savedUrl = prefs.getString('api_url');

    if (savedUrl != null) {
      try {
        final connected = await _backend.connectToBackend(savedUrl);
        _isBackendConnected = connected;
      } catch (e) {
        _isBackendConnected = false;
        print('Backend connection error on startup: $e');
      }
    }

    // A token restored from secure storage is only useful while the backend
    // is reachable, so validate it with /auth/me before marking the user
    // authenticated. Only a definitive 401 ends the session — transient
    // failures (radio still reconnecting after wake, timeouts, 5xx) keep the
    // stored token so a later launch can restore the session. Retry a couple
    // of times because a cold start right after the screen wakes routinely
    // races the network coming back up.
    if (_backend.currentToken != null) {
      var validation = await _backend.validateToken();
      for (var attempt = 0;
          attempt < 2 && validation == TokenValidation.unreachable;
          attempt++) {
        await Future.delayed(const Duration(seconds: 2));
        validation = await _backend.validateToken();
      }
      if (validation == TokenValidation.valid &&
          _backend.currentUser != null) {
        _user = User.fromJson(_backend.currentUser!);
        _isAuthenticated = true;
        _currentStore = _resolveCurrentStore(_user!);
      } else if (validation == TokenValidation.invalid) {
        _backend.logout();
      }
    }

    notifyListeners();
  }

  Future<void> refreshUser() async {
    if (!_isAuthenticated) return;

    if (_isLocal) {
      try {
        _user = await _backend.api.getMe();
        _currentStore = _resolveCurrentStore(_user!);
        notifyListeners();
      } on LocalLinkException catch (e) {
        await _lostLocal(_describe(e));
      } catch (_) {
        // Desktop briefly unreachable; the live connection reconnects.
      }
      return;
    }

    try {
      final meData = Map<String, dynamic>.from(_backend.currentUser!);
      final stores = await _backend.api.getStores();
      meData['stores'] = stores.map((s) => s.toJson()).toList();

      _user = User.fromJson(meData);
      _currentStore = _resolveCurrentStore(_user!);
      notifyListeners();
    } on SessionExpiredException {
      // The server-side session is gone — drop back to the login screen
      // rather than leaving a shell whose requests all 401.
      await logout();
    } catch (e) {
      print('Failed to refresh user: $e');
    }
  }

  Future<bool> connectBackend(String baseUrl) async {
    _isLoading = true;
    _error = null;
    notifyListeners();

    try {
      final connected = await _backend.connectToBackend(baseUrl);
      _isBackendConnected = connected;

      if (!connected) {
        _error = 'Failed to connect to backend. Please check the URL.';
      }

      _isLoading = false;
      notifyListeners();
      return connected;
    } catch (e) {
      _error = 'Backend connection error: ${e.toString()}';
      _isLoading = false;
      notifyListeners();
      return false;
    }
  }

  Future<bool> login(String username, String password) async {
    if (!_isBackendConnected) {
      _error = 'Backend not connected. Please configure backend URL first.';
      notifyListeners();
      return false;
    }

    _isLoading = true;
    _error = null;
    notifyListeners();

    try {
      final success = await _backend.login(username, password);

      if (success) {
        await _localService.setLocalMode(false);
        _user = User.fromJson(_backend.currentUser!);
        _isAuthenticated = true;
        _currentStore = _resolveCurrentStore(_user!);
      } else {
        _error = 'Invalid username or password';
      }

      _isLoading = false;
      notifyListeners();
      return success;
    } catch (e) {
      // Preserve the error message from the backend
      final errorMessage = e.toString().replaceFirst('Exception: ', '');
      _error = errorMessage;
      _isLoading = false;
      notifyListeners();
      return false;
    }
  }

  Future<void> logout() async {
    if (_isLocal) {
      await disconnectLocal();
      return;
    }
    // Invalidate the server-side session, then clear local state.
    await _backend.api.logout();
    _backend.logout();
    _user = null;
    _currentStore = null;
    _isAuthenticated = false;

    notifyListeners();
  }

  Future<void> switchStore(Store store) async {
    try {
      final result = await _backend.api.switchStore(store.id);
      _currentStore = result;
      notifyListeners();
    } catch (e) {
      _error = e.toString();
      notifyListeners();
    }
  }

  Future<bool> changePassword(String currentPassword, String newPassword) async {
    _isLoading = true;
    _error = null;
    notifyListeners();

    try {
      await _backend.api.changePassword(currentPassword, newPassword);
      _isLoading = false;
      notifyListeners();
      return true;
    } catch (e) {
      _error = e.toString();
      _isLoading = false;
      notifyListeners();
      return false;
    }
  }

  // ------------------------------------------------------- local network

  String _describe(Object e) {
    if (e is LocalLinkException) {
      switch (e.code) {
        case 'lan_blocked':
          return 'This phone has been blocked on the desktop. Ask the manager to unblock it in Settings → Mobile Devices.';
        case 'lan_disabled':
          return 'Mobile connections are turned off on the desktop (Settings → Mobile Devices).';
        case 'desktop_signed_out':
          return 'The desktop app is not signed in. Sign in on the desktop, then try again.';
        case 'pairing_code_required':
          return 'Enter the 6-digit code shown on the desktop (Settings → Business Settings → Mobile Devices).';
      }
      return e.message;
    }
    return "Couldn't reach the desktop. Make sure it's on the same Wi-Fi.";
  }

  /// Connect to a desktop on the local network (no login). The first time,
  /// [code] must be the 6-digit pairing code shown on the desktop; if it's
  /// missing, this returns false with [codeRequiredFor] set.
  Future<bool> connectLocal(LocalServer server, {String? code}) async {
    _isLoading = true;
    _localMessage = null;
    _codeRequiredFor = null;
    _lastLinkCode = null;
    _connectingTo = server.name;
    notifyListeners();
    try {
      await _connectLocal(server, code: code);
      return true;
    } on LocalLinkException catch (e) {
      _lastLinkCode = e.code;
      if (e.code == 'pairing_code_required') {
        _codeRequiredFor = server.id;
        _localMessage = null;
      } else {
        _localMessage = _describe(e);
      }
      return false;
    } catch (e) {
      _localMessage = _describe(e);
      return false;
    } finally {
      _isLoading = false;
      _connectingTo = null;
      notifyListeners();
    }
  }

  static const _codeRequired = LocalLinkException(
      'Enter the pairing code shown on the desktop',
      code: 'pairing_code_required');

  Future<void> _connectLocal(LocalServer server, {String? code}) async {
    // A code means "pair now" (first connection or scanned QR).
    String? token =
        code != null ? null : await _localService.token(server.id);
    User? me;
    for (var attempt = 0; attempt < 2 && me == null; attempt++) {
      if (token == null) {
        if (code == null) throw _codeRequired;
        token = await _localService.pair(server, code);
        code = null; // single use
      }
      _backend.api.useLocal(server.baseUrl, token);
      try {
        me = await _backend.api.getMe();
      } on LocalLinkException catch (e) {
        // The desktop removed this phone: it must pair again with a code.
        if (e.code == 'lan_unpaired' && attempt == 0) {
          await _localService.forgetToken(server.id);
          await _backend.api.useCloud();
          throw _codeRequired;
        }
        await _backend.api.useCloud();
        rethrow;
      } catch (_) {
        await _backend.api.useCloud();
        rethrow;
      }
    }
    _user = me;
    _currentStore = _resolveCurrentStore(me!);
    _isAuthenticated = true;
    _isLocal = true;
    _localServer = server;
    _showLocalPicker = false;
    _localMessage = null;
    _codeRequiredFor = null;
    _error = null;
    await _localService.setLocalMode(true);
    await _localService.save(server, token!);
    _realtime.start(
      server,
      token,
      onChanged: (entities) => onRemoteChanges?.call(entities),
      onEnded: (reason) => _lostLocal(reason == 'disabled'
          ? 'Mobile connections were turned off on the desktop.'
          : 'This phone was disconnected from the desktop.'),
    );
    notifyListeners();
  }

  Future<void> _lostLocal(String message) async {
    if (!_isLocal) return;
    await disconnectLocal(message: message);
    onLocalLost?.call(message);
  }

  /// Leave the desktop (e.g. to pick another one). Local mode stays the
  /// default, so the next launch looks for a desktop again.
  Future<void> disconnectLocal({String? message}) async {
    _realtime.stop();
    await _backend.api.useCloud();
    _user = null;
    _currentStore = null;
    _isAuthenticated = false;
    _isLocal = false;
    _showLocalPicker = true;
    _localMessage = message;
    notifyListeners();
  }

  /// Show the desktop picker instead of the cloud login.
  void openLocalPicker() {
    _showLocalPicker = true;
    _localMessage = null;
    notifyListeners();
  }

  /// Switch from the desktop picker to the cloud sign-in.
  Future<void> useCloudLogin() async {
    await _localService.setLocalMode(false);
    await _backend.api.useCloud();
    // Startup skipped the cloud check while in local mode.
    if (!_isBackendConnected) {
      try {
        _isBackendConnected =
            await _backend.connectToBackend(ApiService.cloudUrl);
      } catch (_) {}
    }
    _showLocalPicker = false;
    _localMessage = null;
    notifyListeners();
  }

  void clearError() {
    _error = null;
    notifyListeners();
  }

  void setBaseUrl(String url) {
    // Not used in local backend mode
  }

  String get baseUrl => _backend.api.baseUrl;
}
