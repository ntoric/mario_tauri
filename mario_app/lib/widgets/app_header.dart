import 'package:flutter/material.dart';
import 'package:provider/provider.dart';
import '../models/user.dart';
import '../providers/auth_provider.dart';
import '../providers/data_provider.dart';
import '../providers/theme_provider.dart';
import '../screens/settings_screen.dart';
import '../utils/constants.dart';
import 'store_logo.dart';

class AppHeader extends StatelessWidget implements PreferredSizeWidget {
  final String title;
  final List<Widget>? actions;
  final PreferredSizeWidget? bottom;
  final bool showStoreName;
  final bool automaticallyImplyLeading;
  final bool showSettingsAction;

  const AppHeader({
    super.key,
    required this.title,
    this.actions,
    this.bottom,
    this.showStoreName = true,
    this.automaticallyImplyLeading = true,
    this.showSettingsAction = true,
  });

  static void showStoreSwitcher(BuildContext context) {
    final auth = context.read<AuthProvider>();
    final stores = auth.user?.stores ?? [];
    if (stores.isEmpty) return;

    final screenContext = context;
    final navigator = Navigator.of(screenContext);
    final scaffoldMessenger = ScaffoldMessenger.of(screenContext);

    showModalBottomSheet(
      context: screenContext,
      backgroundColor: Colors.transparent,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(28)),
      ),
      builder: (sheetContext) {
        return SafeArea(
          child: Container(
            margin: const EdgeInsets.fromLTRB(16, 0, 16, 16),
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
            decoration: ClayStyles.surface(radiusValue: 28),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                Container(
                  width: 42,
                  height: 6,
                  decoration: BoxDecoration(
                    color: AppColors.gray400.withOpacity(0.7),
                    borderRadius: BorderRadius.circular(100),
                  ),
                ),
                const SizedBox(height: 20),
                Text(
                  'Switch Store',
                  style: TextStyle(
                    fontSize: 22,
                    fontWeight: FontWeight.w800,
                    color: AppColors.dark,
                    letterSpacing: -0.3,
                  ),
                ),
                const SizedBox(height: 8),
                Text(
                  'Select a storefront to manage',
                  style: TextStyle(
                    fontSize: 14,
                    color: AppColors.gray500,
                  ),
                ),
                const SizedBox(height: 16),
                Flexible(
                  child: ListView.builder(
                    shrinkWrap: true,
                    itemCount: stores.length,
                    itemBuilder: (itemBuilderContext, index) {
                      final store = stores[index];
                      final isCurrent = auth.currentStore?.id == store.id;

                      return Container(
                        margin: const EdgeInsets.only(bottom: 12),
                        decoration: isCurrent
                            ? ClayStyles.accent(
                                accent: AppColors.primary,
                                radiusValue: 24,
                                opacity: 0.12,
                              )
                            : ClayStyles.surface(radiusValue: 24),
                        child: ListTile(
                          contentPadding: const EdgeInsets.symmetric(
                              horizontal: 18, vertical: 8),
                          leading: _HeaderIconShell(
                            icon: Icons.storefront,
                            color: isCurrent
                                ? AppColors.primary
                                : AppColors.gray600,
                            accentColor: isCurrent
                                ? AppColors.primarySoft
                                : AppColors.gray200,
                            size: 44,
                          ),
                          title: Text(
                            store.name,
                            style: TextStyle(
                              fontWeight:
                                  isCurrent ? FontWeight.w700 : FontWeight.w600,
                              color: AppColors.dark,
                              fontSize: 16,
                            ),
                          ),
                          subtitle: Text(
                            store.branch ?? store.location ?? 'Main Branch',
                            style: TextStyle(
                              fontSize: 13,
                              color: AppColors.gray500,
                            ),
                          ),
                          trailing: isCurrent
                              ? const Icon(Icons.check_circle_rounded,
                                  color: AppColors.success)
                              : Icon(Icons.chevron_right_rounded,
                                  color: AppColors.gray500),
                          onTap: () async {
                            navigator.pop();

                            showDialog(
                              context: navigator.context,
                              barrierDismissible: false,
                              builder: (loadingContext) => const Center(
                                child: CircularProgressIndicator(),
                              ),
                            );

                            try {
                              await auth.switchStore(store);
                              final data = screenContext.read<DataProvider>();
                              data.clearData();
                              await data.loadAllData(auth);

                              navigator.pop();

                              scaffoldMessenger.showSnackBar(
                                SnackBar(
                                  content:
                                      Text('Switched to ${store.displayName}'),
                                  backgroundColor: AppColors.success,
                                ),
                              );
                            } catch (e) {
                              navigator.pop();
                              scaffoldMessenger.showSnackBar(
                                SnackBar(
                                  content: Text('Error switching store: $e'),
                                  backgroundColor: AppColors.danger,
                                ),
                              );
                            }
                          },
                        ),
                      );
                    },
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  @override
  Size get preferredSize {
    final bottomHeight = bottom?.preferredSize.height ?? 0;
    return Size.fromHeight(72 + bottomHeight);
  }

  @override
  Widget build(BuildContext context) {
    final auth = context.watch<AuthProvider>();
    // Rebuild when the theme/mode changes so AppColors-driven decorations
    // (logo tile, store icon shell) never keep stale colors.
    context.watch<ThemeProvider>();

    final titleWidget = showStoreName && auth.currentStore != null
        ? Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                title,
                style: TextStyle(
                  fontSize: 20,
                  fontWeight: FontWeight.w700,
                  color: AppColors.dark,
                  letterSpacing: -0.3,
                ),
              ),
              const SizedBox(height: 2),
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Flexible(
                    child: Text(
                      auth.currentStore!.displayName,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w500,
                        color: AppColors.gray500,
                      ),
                    ),
                  ),
                  if (auth.isLocal) const _LocalLinkBadge(),
                ],
              ),
            ],
          )
        : Text(
            title,
            style: TextStyle(
              fontSize: 20,
              fontWeight: FontWeight.w700,
              color: AppColors.dark,
              letterSpacing: -0.3,
            ),
          );

    final stores = auth.user?.stores ?? [];

    final allActions = <Widget>[
      // Store switching is a superadmin-only convenience at the top right.
      if (stores.isNotEmpty && auth.user?.isSuperAdmin == true && !auth.isLocal)
        PopupMenuButton<Store>(
          icon: _HeaderIconShell(
            icon: Icons.storefront,
            color: AppColors.primary,
          ),
          tooltip: 'Switch Store',
          position: PopupMenuPosition.under,
          shape: RoundedRectangleBorder(
            borderRadius: ClayStyles.radius(20),
          ),
          color: AppColors.gray100,
          onSelected: (store) async {
            if (store.id == auth.currentStore?.id) return;

            showDialog(
              context: context,
              barrierDismissible: false,
              builder: (ctx) => const Center(
                child: CircularProgressIndicator(),
              ),
            );

            try {
              await auth.switchStore(store);
              final data = context.read<DataProvider>();
              data.clearData();
              await data.loadAllData(auth);

              if (context.mounted) Navigator.pop(context);

              if (context.mounted) {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(
                    content: Text('Switched to ${store.displayName}'),
                    backgroundColor: AppColors.success,
                    behavior: SnackBarBehavior.floating,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(12),
                    ),
                  ),
                );
              }
            } catch (e) {
              if (context.mounted) Navigator.pop(context);
              if (context.mounted) {
                ScaffoldMessenger.of(context).showSnackBar(
                  SnackBar(
                    content: Text('Error switching store: $e'),
                    backgroundColor: AppColors.danger,
                    behavior: SnackBarBehavior.floating,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(12),
                    ),
                  ),
                );
              }
            }
          },
          itemBuilder: (context) {
            return stores.map((store) {
              final isCurrent = auth.currentStore?.id == store.id;
              return PopupMenuItem<Store>(
                value: store,
                child: Row(
                  children: [
                    Icon(
                      Icons.storefront,
                      size: 20,
                      color: isCurrent ? AppColors.primary : AppColors.gray600,
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        store.displayName,
                        style: TextStyle(
                          fontWeight:
                              isCurrent ? FontWeight.bold : FontWeight.normal,
                          color: AppColors.dark,
                        ),
                      ),
                    ),
                    if (isCurrent)
                      const Icon(Icons.check,
                          color: AppColors.success, size: 20),
                  ],
                ),
              );
            }).toList();
          },
        ),
      ...?actions,
      if (showSettingsAction)
        IconButton(
          tooltip: 'Settings',
          icon: _HeaderIconShell(
            icon: Icons.settings_outlined,
            color: AppColors.primary,
          ),
          onPressed: () {
            Navigator.push(
              context,
              MaterialPageRoute(builder: (_) => const SettingsScreen()),
            );
          },
        ),
    ];

    return AppBar(
      toolbarHeight: 72,
      leadingWidth: 72,
      automaticallyImplyLeading: automaticallyImplyLeading,
      leading: Padding(
        padding: const EdgeInsets.only(left: 16.0),
        child: Center(
          child: SizedBox.square(
            dimension: 40,
            child: Container(
              decoration: ClayStyles.surface(
                radiusValue: 12,
                boxShadow: ClayStyles.shadowXs,
              ),
              child: Padding(
                padding: const EdgeInsets.all(7),
                child: StoreLogo(auth.currentStore),
              ),
            ),
          ),
        ),
      ),
      title: titleWidget,
      actions: allActions
          .map((action) => Padding(
                padding: const EdgeInsets.only(right: 8),
                child: action,
              ))
          .toList(),
      bottom: bottom,
    );
  }
}

class _HeaderIconShell extends StatelessWidget {
  final IconData icon;
  final Color color;
  final Color? accentColor;
  final double size;

  const _HeaderIconShell({
    required this.icon,
    required this.color,
    this.accentColor,
    this.size = 48,
  });

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: accentColor ?? AppColors.tint,
        borderRadius: ClayStyles.radius(14),
      ),
      child: Icon(icon, color: color, size: 22),
    );
  }
}


/// "● Desktop" while live-connected to the desktop, "● Reconnecting…" when not.
class _LocalLinkBadge extends StatelessWidget {
  const _LocalLinkBadge();

  @override
  Widget build(BuildContext context) {
    final auth = context.read<AuthProvider>();
    return ValueListenableBuilder<bool>(
      valueListenable: auth.localLive,
      builder: (context, live, _) {
        final color = live ? AppColors.success : const Color(0xFFB45309);
        return Padding(
          padding: const EdgeInsets.only(left: 8),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Container(
                width: 7,
                height: 7,
                decoration: BoxDecoration(color: color, shape: BoxShape.circle),
              ),
              const SizedBox(width: 4),
              Text(
                live ? 'Desktop' : 'Reconnecting…',
                style: TextStyle(fontSize: 12, fontWeight: FontWeight.w600, color: color),
              ),
            ],
          ),
        );
      },
    );
  }
}
