import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { QrCode, KeyRound, Smartphone, Wifi, WifiOff } from 'lucide-react';
import { Ic, IconBtn, Badge } from './gr';
import { isTauri, nativeLan, onLanDevicesChanged, type LanStatus } from '../services/nativeSync';
import notify from '../utils/toast';

/**
 * Header QR button (desktop app only): opens a panel with the pairing QR code,
 * the one-time connection code and how many phones are connected.
 */
const MobileConnectButton: React.FC = () => {
  const navigate = useNavigate();
  const native = isTauri();
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [status, setStatus] = useState<LanStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const ref = useRef<HTMLSpanElement>(null);

  const load = useCallback(async () => {
    try {
      setStatus(await nativeLan.status());
      setError(null);
    } catch (e: any) {
      console.warn('[lan] status failed', e);
      setError(e?.message || String(e));
    }
  }, []);

  // Only poll while the panel is open (code rotates, connections come and go).
  useEffect(() => {
    if (!native || !open) return;
    let unlisten: (() => void) | undefined;
    let alive = true;
    void load();
    void onLanDevicesChanged(() => void load()).then((u) => (alive ? (unlisten = u) : u()));
    const t = setInterval(() => void load(), 5000);
    return () => {
      alive = false;
      unlisten?.();
      clearInterval(t);
    };
  }, [native, open, load]);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false);
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', esc);
    return () => {
      document.removeEventListener('mousedown', close);
      document.removeEventListener('keydown', esc);
    };
  }, [open]);

  const run = async (fn: () => Promise<void>, done?: string) => {
    setBusy(true);
    try {
      await fn();
      if (done) notify.success(done);
      await load();
    } catch (e: any) {
      notify.error(e?.message || 'Something went wrong');
    } finally {
      setBusy(false);
    }
  };

  if (!native) return null;

  const allowed = status?.devices.filter((d) => !d.blocked).length ?? 0;

  return (
    <span ref={ref} style={{ position: 'relative', display: 'inline-flex' }}>
      <IconBtn
        label="Connect mobile app"
        variant={open ? 'filled' : 'outline'}
        icon={<Ic icon={QrCode} />}
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => setOpen((v) => !v)}
      />
      {open && (
        <div
          role="dialog"
          aria-label="Connect mobile app"
          className="gr-menu"
          style={{
            position: 'absolute',
            top: 'calc(100% + 8px)',
            right: 0,
            zIndex: 100,
            width: 300,
            maxWidth: 'calc(100vw - 32px)',
            maxHeight: 'none',
            padding: 16,
            display: 'grid',
            gap: 12,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <strong>Connect mobile app</strong>
            {status && (
              <Badge variant={status.connected > 0 ? 'success' : 'neutral'}>
                {status.connected} connected
              </Badge>
            )}
          </div>

          {!status ? (
            <div style={{ color: error ? 'var(--danger, #dc2626)' : 'var(--gray-600)', fontSize: '0.85rem' }}>
              {error ? `Mobile connections unavailable: ${error}` : 'Loading…'}
            </div>
          ) : !status.enabled ? (
            <>
              <p style={{ margin: 0, fontSize: '0.85rem', color: 'var(--gray-600)' }}>
                Mobile connections are turned off on this computer.
              </p>
              <button
                className="gr-btn gr-btn--primary"
                disabled={busy}
                onClick={() => void run(() => nativeLan.setEnabled(true), 'Mobile connections turned on')}
              >
                <Wifi size={16} /> Turn on
              </button>
            </>
          ) : !status.available ? (
            <p style={{ margin: 0, fontSize: '0.85rem', color: 'var(--gray-600)', display: 'flex', gap: 8 }}>
              <WifiOff size={16} style={{ flex: '0 0 auto' }} />
              Phones can connect once you're signed in with a store open on this computer.
            </p>
          ) : (
            <>
              {status.pairQrSvg && (
                <div
                  aria-label="Pairing QR code"
                  style={{ width: 200, height: 200, padding: 8, background: '#fff', borderRadius: 12, justifySelf: 'center' }}
                  // SVG generated by the desktop app itself (not user content).
                  dangerouslySetInnerHTML={{
                    __html: status.pairQrSvg.replace(/<\?xml[^>]*>/, '').replace('<svg ', '<svg width="100%" height="100%" '),
                  }}
                />
              )}
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                <span
                  style={{
                    fontSize: '1.6rem',
                    fontWeight: 700,
                    letterSpacing: '0.3em',
                    fontVariantNumeric: 'tabular-nums',
                    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace',
                  }}
                  aria-label={`Connection code ${status.pairingCode.split('').join(' ')}`}
                >
                  {status.pairingCode.slice(0, 3)} {status.pairingCode.slice(3)}
                </span>
                <button
                  className="gr-btn gr-btn--secondary"
                  disabled={busy}
                  title="Generate a new code"
                  onClick={() => void run(() => nativeLan.newPairingCode())}
                >
                  <KeyRound size={16} /> New
                </button>
              </div>
              <span style={{ fontSize: '0.78rem', color: 'var(--gray-500)' }}>
                Scan in the Mario app, or pick “{status.name}” and enter the code.
                {status.codeExpiresIn > 0 && ` Changes in ${Math.max(1, Math.ceil(status.codeExpiresIn / 60))} min.`}
              </span>
            </>
          )}

          {status && (
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                paddingTop: 10,
                borderTop: '1px solid var(--line)',
                fontSize: '0.85rem',
              }}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, color: 'var(--gray-600)' }}>
                <Smartphone size={16} /> {allowed} paired · {status.connected} connected
              </span>
              <button
                className="gr-btn gr-btn--ghost"
                style={{ padding: '4px 8px' }}
                onClick={() => {
                  setOpen(false);
                  navigate('/business-settings?tab=mobile');
                }}
              >
                Manage
              </button>
            </div>
          )}
        </div>
      )}
    </span>
  );
};

export default MobileConnectButton;
