import React, { useCallback, useEffect, useState } from 'react';
import { Smartphone, Wifi, WifiOff, ShieldOff, Shield, Trash2, RefreshCw, KeyRound } from 'lucide-react';
import { Badge, Empty } from './gr';
import { hasNativeCatalog, nativeLan, onLanDevicesChanged, type LanStatus } from '../services/nativeSync';
import notify from '../utils/toast';

function ago(iso?: string | null): string {
  if (!iso) return 'never';
  const t = Date.parse(iso.endsWith('Z') ? iso : `${iso}Z`);
  if (Number.isNaN(t)) return iso;
  const s = Math.max(0, Math.round((Date.now() - t) / 1000));
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return new Date(t).toLocaleDateString();
}

/**
 * Settings → Mobile devices: the local-network server phones running the
 * Mario app connect to (no internet or phone login needed).
 */
const MobileDevices: React.FC = () => {
  const [native, setNative] = useState<boolean | null>(null);
  const [status, setStatus] = useState<LanStatus | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setStatus(await nativeLan.status());
    } catch (e: any) {
      console.warn('[lan] status failed', e);
    }
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let alive = true;
    void hasNativeCatalog().then((ok) => {
      if (!alive) return;
      setNative(ok);
      if (!ok) return;
      void load();
      void onLanDevicesChanged(() => void load()).then((u) => (alive ? (unlisten = u) : u()));
    });
    // Keep the code, "connected" counts and last-seen times fresh.
    const t = setInterval(() => void load(), 5000);
    return () => {
      alive = false;
      unlisten?.();
      clearInterval(t);
    };
  }, [load]);

  const run = async (key: string, fn: () => Promise<void>, done?: string) => {
    setBusy(key);
    try {
      await fn();
      if (done) notify.success(done);
      await load();
    } catch (e: any) {
      notify.error(e?.message || 'Something went wrong');
    } finally {
      setBusy(null);
    }
  };

  if (native === false) {
    return (
      <Empty
        icon={<Smartphone />}
        title="Desktop app only"
        text="Phones connect to the Mario desktop app over your local network. Open this page in the desktop app to manage them."
      />
    );
  }
  if (!status) {
    return <div className="gr-card"><div className="gr-card__body">Loading…</div></div>;
  }

  return (
    <div style={{ display: 'grid', gap: '1rem' }}>
      <div className="gr-card">
        <div className="gr-card__body" style={{ display: 'grid', gap: '0.75rem' }}>
          <label className="gr-switch" style={{ margin: 0 }}>
            <input
              type="checkbox"
              checked={status.enabled}
              disabled={busy === 'toggle'}
              onChange={(e) => {
                const on = e.target.checked;
                void run('toggle', () => nativeLan.setEnabled(on), on ? 'Mobile connections turned on' : 'Mobile connections turned off');
              }}
            />
            <span style={{ fontWeight: 600 }}>Allow phones on this network to connect</span>
          </label>
          <p style={{ fontSize: '0.85rem', color: 'var(--gray-600)', margin: 0 }}>
            Phones with the Mario app on the same Wi-Fi find this computer by name and take orders and bills through it —
            no internet and no login on the phone. Everything they do appears here instantly and syncs to the cloud from this computer.
          </p>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.75rem', alignItems: 'center' }}>
            {status.available ? <Wifi size={18} color="var(--success, #16a34a)" /> : <WifiOff size={18} color="var(--gray-500)" />}
            <span>
              {status.available ? 'Visible to phones as ' : 'Not visible to phones'}
              {status.available && <strong>“{status.name}”</strong>}
            </span>
            {status.available && status.connected > 0 && (
              <Badge variant="success">{status.connected} connected now</Badge>
            )}
            {status.address && status.port && (
              <span style={{ color: 'var(--gray-500)', fontSize: '0.8rem' }}>
                {status.address}:{status.port}
              </span>
            )}
          </div>
          {!status.available && status.enabled && (
            <p style={{ fontSize: '0.85rem', color: 'var(--gray-600)', margin: 0 }}>
              Phones can connect once you're signed in with a store open on this computer.
            </p>
          )}
        </div>
      </div>

      {status.available && (
        <div className="gr-card">
          <header className="gr-card__head">
            <h3 className="gr-h3">Connect a new phone</h3>
          </header>
          <div className="gr-card__body" style={{ display: 'flex', flexWrap: 'wrap', gap: '1.5rem', alignItems: 'center' }}>
            {status.pairQrSvg && (
              <div
                aria-label="Pairing QR code"
                style={{ width: 200, height: 200, padding: 8, background: '#fff', borderRadius: 12, flex: '0 0 auto' }}
                // SVG generated by the desktop app itself (not user content).
                dangerouslySetInnerHTML={{ __html: status.pairQrSvg.replace(/<\?xml[^>]*>/, '').replace('<svg ', '<svg width="100%" height="100%" ') }}
              />
            )}
            <div style={{ display: 'grid', gap: '0.6rem', minWidth: 220, flex: '1 1 240px' }}>
              <ol style={{ margin: 0, paddingLeft: '1.2rem', color: 'var(--gray-700)', lineHeight: 1.6 }}>
                <li>Open the Mario app on the phone and choose <strong>Connect to desktop on this network</strong>.</li>
                <li>Tap <strong>Scan QR code</strong> and point it here — or pick “{status.name}” and enter the code.</li>
              </ol>
              <div style={{ display: 'flex', alignItems: 'center', gap: '0.75rem', flexWrap: 'wrap' }}>
                <span
                  style={{
                    fontSize: '2rem',
                    fontWeight: 700,
                    letterSpacing: '0.35em',
                    fontVariantNumeric: 'tabular-nums',
                    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
                  }}
                  aria-label={`Pairing code ${status.pairingCode.split('').join(' ')}`}
                >
                  {status.pairingCode.slice(0, 3)} {status.pairingCode.slice(3)}
                </span>
                <button
                  className="gr-btn gr-btn--secondary"
                  disabled={busy === 'code'}
                  onClick={() => void run('code', () => nativeLan.newPairingCode())}
                >
                  <KeyRound size={16} /> New code
                </button>
              </div>
              <span style={{ fontSize: '0.8rem', color: 'var(--gray-500)' }}>
                One-time code · changes after each phone connects and every 10 minutes
                {status.codeExpiresIn > 0 && ` (next change in ${Math.max(1, Math.ceil(status.codeExpiresIn / 60))} min)`}.
                Phones that connected before don't need it again.
              </span>
            </div>
          </div>
        </div>
      )}

      <div className="gr-card">
        <header className="gr-card__head" style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <h3 className="gr-h3">Paired phones</h3>
          <button className="gr-btn gr-btn--secondary" onClick={() => void load()}>
            <RefreshCw size={16} /> Refresh
          </button>
        </header>
        {status.devices.length === 0 ? (
          <div className="gr-card__body">
            <Empty
              compact
              icon={<Smartphone />}
              title="No phones yet"
              text="Use the code or QR code above to connect the first phone."
            />
          </div>
        ) : (
          <div className="gr-tablewrap">
            <table className="gr-table">
              <thead>
                <tr>
                  <th>Phone</th>
                  <th>Last active</th>
                  <th>Status</th>
                  <th style={{ textAlign: 'right' }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {status.devices.map((d) => (
                  <tr key={d.id}>
                    <td>
                      <strong>{d.name || 'Unnamed phone'}</strong>
                    </td>
                    <td>{ago(d.lastSeen || d.pairedAt)}</td>
                    <td>{d.blocked ? <Badge variant="danger">Blocked</Badge> : <Badge variant="success">Allowed</Badge>}</td>
                    <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                      <button
                        className="gr-btn gr-btn--secondary"
                        disabled={busy === d.id}
                        onClick={() =>
                          void run(d.id, () => nativeLan.setBlocked(d.id, !d.blocked), d.blocked ? 'Phone unblocked' : 'Phone blocked and disconnected')
                        }
                      >
                        {d.blocked ? <Shield size={16} /> : <ShieldOff size={16} />}
                        {d.blocked ? 'Unblock' : 'Block'}
                      </button>{' '}
                      <button
                        className="gr-btn gr-btn--secondary"
                        disabled={busy === d.id}
                        title="Disconnect and remove; the phone can connect again"
                        onClick={() => void run(d.id, () => nativeLan.forget(d.id), 'Phone removed')}
                      >
                        <Trash2 size={16} /> Remove
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
};

export default MobileDevices;
