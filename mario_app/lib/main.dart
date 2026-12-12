import 'package:flutter/material.dart';
import 'package:provider/provider.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'providers/auth_provider.dart';
import 'providers/data_provider.dart';
import 'providers/theme_provider.dart';
import 'utils/constants.dart';
import 'screens/splash_screen.dart';
import 'screens/login_screen.dart';
import 'screens/home_screen.dart';
import 'screens/local_connect_screen.dart';

final RouteObserver<PageRoute> routeObserver = RouteObserver<PageRoute>();

/// Lets app-level events (e.g. the desktop dropping this phone) navigate
/// regardless of which screen is open.
final GlobalKey<NavigatorState> rootNavigatorKey = GlobalKey<NavigatorState>();

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  // Read the last-used appearance before the first frame so the app never
  // flashes the OS theme while per-user preferences load.
  final prefs = await SharedPreferences.getInstance();
  runApp(MarioApp(initialPrefs: prefs));
}

class MarioApp extends StatelessWidget {
  final SharedPreferences? initialPrefs;

  const MarioApp({super.key, this.initialPrefs});

  @override
  Widget build(BuildContext context) {
    return MultiProvider(
      providers: [
        ChangeNotifierProvider(create: (_) => AuthProvider()),
        ChangeNotifierProvider(create: (_) => DataProvider()),
        ChangeNotifierProxyProvider<AuthProvider, ThemeProvider>(
          create: (_) => ThemeProvider(initialPrefs: initialPrefs),
          update: (_, auth, themeProvider) {
            final provider =
                themeProvider ?? ThemeProvider(initialPrefs: initialPrefs);
            provider.syncForUser(auth.user?.id);
            return provider;
          },
        ),
      ],
      child: Consumer<ThemeProvider>(
        builder: (context, themeProvider, _) {
          // ThemeProvider is the single source of truth for the AppColors
          // statics; this keeps them aligned on every provider rebuild.
          final isDark = themeProvider.isDarkMode();
          AppColors.apply(themeProvider.currentTheme);
          AppColors.setDarkMode(isDark);
          return MaterialApp(
            title: AppConstants.appName,
            debugShowCheckedModeBanner: false,
            theme: themeProvider.lightTheme,
            darkTheme: themeProvider.darkTheme,
            // Resolve the mode ourselves so MaterialApp and the AppColors
            // statics can never disagree about light vs dark.
            themeMode: isDark ? ThemeMode.dark : ThemeMode.light,
            // AppColors flips instantly; a lerped Theme would leave widgets
            // briefly mixing both palettes.
            themeAnimationDuration: Duration.zero,
            navigatorKey: rootNavigatorKey,
            navigatorObservers: [routeObserver],
            builder: (context, child) {
              // User-configurable text scale (Settings → Appearance).
              final mediaQuery = MediaQuery.of(context);
              return MediaQuery(
                data: mediaQuery.copyWith(
                  textScaler: TextScaler.linear(themeProvider.fontScale),
                ),
                // Screens use transparent Scaffolds; pushed routes have no
                // AnimatedGradientBackground behind them, so paint the themed
                // page colour under the Navigator (otherwise it's black).
                child: ColoredBox(
                  color: Theme.of(context).scaffoldBackgroundColor,
                  child: PaletteRebuilder(
                    signature: '$isDark|${themeProvider.currentThemeId}'
                        '|${themeProvider.accentColor?.toARGB32()}',
                    child: child ?? const SizedBox.shrink(),
                  ),
                ),
              );
            },
            home: const AppInitializer(),
          );
        },
      ),
    );
  }
}

/// Many widgets read the static `AppColors.*` getters instead of
/// `Theme.of(context)`, so they don't depend on the theme and wouldn't
/// rebuild on a light/dark or accent change (const widgets, open dialogs,
/// screens that don't watch ThemeProvider). When the palette signature
/// changes, mark every descendant element dirty so the whole tree —
/// including routes and overlays — repaints with the new colours in the
/// same frame.
class PaletteRebuilder extends StatefulWidget {
  final String signature;
  final Widget child;

  const PaletteRebuilder({
    super.key,
    required this.signature,
    required this.child,
  });

  @override
  State<PaletteRebuilder> createState() => _PaletteRebuilderState();
}

class _PaletteRebuilderState extends State<PaletteRebuilder> {
  @override
  void didUpdateWidget(PaletteRebuilder oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.signature != widget.signature) {
      void markAll(Element element) {
        element.markNeedsBuild();
        element.visitChildren(markAll);
      }

      (context as Element).visitChildren(markAll);
    }
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class AppInitializer extends StatefulWidget {
  const AppInitializer({super.key});

  @override
  State<AppInitializer> createState() => _AppInitializerState();
}

class _AppInitializerState extends State<AppInitializer> {
  bool _isInitStarted = false;
  bool _isDataLoaded = false;
  bool _isDataLoading = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_isInitStarted) {
      _isInitStarted = true;
      _initializeApp();
    }
  }

  Future<void> _initializeApp() async {
    final auth = context.read<AuthProvider>();
    final data = context.read<DataProvider>();
    // Local-network mode: the desktop pushes changes; reload what changed.
    auth.onRemoteChanges = (entities) => data.applyRemoteChanges(auth, entities);
    // The desktop dropped this phone: back to the desktop picker.
    auth.onLocalLost = (message) {
      data.clearData();
      rootNavigatorKey.currentState?.pushAndRemoveUntil(
        MaterialPageRoute(
          builder: (_) => LocalConnectScreen(autoConnect: false, message: message),
        ),
        (route) => false,
      );
    };
    await auth.initialize();
  }

  @override
  Widget build(BuildContext context) {
    final auth = context.watch<AuthProvider>();

    if (auth.isInitializing) {
      return SplashScreen(
        status: auth.connectingTo != null
            ? 'Connecting to ${auth.connectingTo}…'
            : 'Starting…',
      );
    }

    // If database is not connected, show connecting splash screen
    // if (!auth.isDbConnected) {
    //   return const SplashScreen(status: 'Connecting to Database...');
    // }

    // Database is connected! Check if authenticated
    if (auth.isAuthenticated) {
      final dataProvider = context.watch<DataProvider>();

      // If tables are already loaded, mark data as loaded
      if (dataProvider.tables.isNotEmpty) {
        _isDataLoaded = true;
      }

      if (!_isDataLoaded && !_isDataLoading) {
        _isDataLoading = true;
        WidgetsBinding.instance.addPostFrameCallback((_) async {
          try {
            await context.read<DataProvider>().loadAllData(auth);
            if (mounted) {
              setState(() {
                _isDataLoaded = true;
                _isDataLoading = false;
              });
            }
          } catch (e) {
            if (mounted) {
              setState(() {
                _isDataLoading = false;
              });
            }
          }
        });
      }

      if (!_isDataLoaded) {
        return const SplashScreen(status: 'Loading Restaurant Data...');
      }
      return const HomeScreen();
    }

    // If not authenticated, reset data load states and show login (or the
    // desktop picker in local-network mode).
    _isDataLoaded = false;
    _isDataLoading = false;
    if (auth.showLocalPicker) return const LocalConnectScreen();
    return const LoginScreen();
  }
}
