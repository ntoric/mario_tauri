import { useCallback, useEffect, useState } from 'react';
import { getSyncStatus, onSyncStatus, syncNow, type SyncStatus } from '../services/nativeSync';

/**
 * Whether the cloud can be reached, for screens that only work online.
 * Browser: the browser's online/offline state. Desktop: additionally the
 * native sync engine's view (it probes the server, so a network without
 * internet, or a server that's down, also counts as not connected).
 */
export function useCloudConnection() {
  const [browserOnline, setBrowserOnline] = useState(() => (typeof navigator === 'undefined' ? true : navigator.onLine));
  const [syncState, setSyncState] = useState<SyncStatus['state'] | null>(null);
  const [checking, setChecking] = useState(false);

  useEffect(() => {
    const up = () => setBrowserOnline(true);
    const down = () => setBrowserOnline(false);
    window.addEventListener('online', up);
    window.addEventListener('offline', down);

    let alive = true;
    let unlisten: (() => void) | undefined;
    void getSyncStatus().then((s) => alive && s && setSyncState(s.state)).catch(() => {});
    void onSyncStatus((s) => setSyncState(s.state)).then((u) => {
      if (alive) unlisten = u;
      else u();
    });
    return () => {
      alive = false;
      unlisten?.();
      window.removeEventListener('online', up);
      window.removeEventListener('offline', down);
    };
  }, []);

  /** Check again now (desktop: runs a sync, which probes the server). */
  const retry = useCallback(async () => {
    setChecking(true);
    try {
      setBrowserOnline(navigator.onLine);
      const s = await syncNow().catch(() => null);
      if (s) setSyncState(s.state);
    } finally {
      setChecking(false);
    }
  }, []);

  return { connected: browserOnline && syncState !== 'offline', checking, retry };
}
