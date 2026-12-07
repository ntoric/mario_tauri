import React, { useEffect, useState } from 'react';
import { Cloud, CloudOff, RefreshCw, AlertTriangle } from 'lucide-react';
import { Ic } from './gr';
import { getLocalDbStatus, getSyncStatus, onSyncStatus, syncNow, type LocalDbStatus, type SyncStatus } from '../services/nativeSync';

function timeAgo(iso?: string | null): string {
  if (!iso) return 'never';
  const secs = Math.max(0, Math.round((Date.now() - new Date(iso).getTime()) / 1000));
  if (secs < 60) return 'just now';
  if (secs < 3600) return `${Math.round(secs / 60)} min ago`;
  return new Date(iso).toLocaleTimeString('en-IN', { hour: '2-digit', minute: '2-digit' });
}

// Small header pill showing the native background sync state (desktop only).
// Click to sync now.
const SyncStatusIndicator: React.FC = () => {
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [dbStatus, setDbStatus] = useState<LocalDbStatus | null>(null);
  const [, tick] = useState(0);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let alive = true;
    void getSyncStatus().then((s) => alive && s && setStatus(s)).catch(() => {});
    void getLocalDbStatus().then((s) => alive && setDbStatus(s));
    void onSyncStatus((s) => setStatus(s)).then((u) => {
      if (alive) unlisten = u;
      else u();
    });
    // Keep the "x min ago" text fresh.
    const t = setInterval(() => tick((n) => n + 1), 30000);
    return () => {
      alive = false;
      unlisten?.();
      clearInterval(t);
    };
  }, []);

  // Local DB couldn't be opened anywhere (e.g. no write permission): the app
  // still works, but only online. Make that visible instead of silent.
  if (dbStatus && !dbStatus.available) {
    return (
      <span
        className="gr-badge gr-badge--danger"
        style={{ display: 'inline-flex', alignItems: 'center', gap: 6, whiteSpace: 'nowrap' }}
        title={`Offline mode is unavailable — the local database could not be opened.\n\n${dbStatus.error || ''}\n\nCheck that your user account can write to the app data folder, then restart the app.`}
        role="status"
      >
        <Ic icon={AlertTriangle} size={14} />
        <span>Offline mode unavailable</span>
      </span>
    );
  }

  if (!status || status.state === 'idle') return null;

  const pending = status.pending > 0 ? ` · ${status.pending} pending` : '';
  let icon = <Ic icon={Cloud} size={14} />;
  let label = 'Synced';
  let variant = 'success';
  switch (status.state) {
    case 'syncing': {
      icon = <Ic icon={RefreshCw} size={14} className="spin" />;
      const progress = status.total > 0 ? ` ${Math.min(status.done, status.total)}/${status.total}` : '';
      label = `${status.phase || 'Syncing'}…${progress}`;
      variant = 'neutral';
      break;
    }
    case 'offline':
      icon = <Ic icon={CloudOff} size={14} />;
      label = `Offline${pending}`;
      variant = 'neutral';
      break;
    case 'error':
      icon = <Ic icon={AlertTriangle} size={14} />;
      label = status.failed > 0 ? `${status.failed} not synced` : 'Sync issue';
      variant = 'danger';
      break;
    default:
      label = `Synced${pending}`;
  }

  const title = [
    status.message,
    dbStatus?.fallback && dbStatus.path ? `Local data stored at ${dbStatus.path} (default folder not writable)` : null,
    `Last synced: ${timeAgo(status.lastSyncedAt)}`,
    status.pending > 0 ? `${status.pending} local change(s) waiting to upload` : null,
    'Click to sync now',
  ].filter(Boolean).join('\n');

  return (
    <button
      type="button"
      className={`gr-badge gr-badge--${variant}`}
      style={{ display: 'inline-flex', alignItems: 'center', gap: 6, border: 'none', cursor: 'pointer', whiteSpace: 'nowrap' }}
      title={title}
      aria-label={`Sync status: ${label}. Click to sync now.`}
      aria-live="polite"
      onClick={() => { void syncNow().catch(() => {}); }}
      disabled={status.state === 'syncing'}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
};

export default SyncStatusIndicator;
