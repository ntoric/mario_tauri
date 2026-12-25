import 'dart:io';

/// The current time by the clock of the desktop this phone is connected to.
///
/// In local-network mode order timestamps come from the desktop's own clock.
/// Shop PCs are often minutes (or, with a wrong time zone, hours) off, so
/// comparing those timestamps with the phone's clock gives a wrong elapsed
/// time — stuck at 00:00:00 when the desktop is ahead. The difference is
/// measured from the `Date` header of the desktop's responses.
class ServerClock {
  ServerClock._();

  static Duration _offset = Duration.zero;

  /// `Date` only has whole seconds and arrives with network delay: smaller
  /// changes are noise, and following them would make running timers jump.
  static const Duration _tolerance = Duration(seconds: 2);

  static DateTime now() => DateTime.now().add(_offset);

  /// Back to the phone's own clock.
  static void reset() => _offset = Duration.zero;

  /// Update from a response's `Date` header; ignored if missing or invalid.
  static void sync(String? dateHeader) {
    if (dateHeader == null) return;
    final DateTime server;
    try {
      server = HttpDate.parse(dateHeader);
    } catch (_) {
      return;
    }
    final measured = server.difference(DateTime.now());
    if ((measured - _offset).abs() > _tolerance) _offset = measured;
  }
}
