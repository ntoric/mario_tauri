import React, { useEffect } from 'react';
import { Loader2, RefreshCw, WifiOff } from 'lucide-react';
import { Empty } from './gr';
import { usePageHeader } from '../contexts/PageHeaderContext';
import { useCloudConnection } from '../hooks/useCloudConnection';

/** "You are not connected" notice for features that are served by the cloud. */
export const OfflineNotice: React.FC<{
  text: string;
  checking: boolean;
  onRetry: () => void;
  bare?: boolean;
}> = ({ text, checking, onRetry, bare }) => {
  const body = (
    <Empty
      icon={<WifiOff />}
      title="You are not connected"
      text={text}
      action={
        <button className="gr-btn" onClick={onRetry} disabled={checking}>
          {checking ? <Loader2 size={16} className="animate-spin" /> : <RefreshCw size={16} />}
          {checking ? 'Checking…' : 'Try again'}
        </button>
      }
    />
  );
  if (bare) return body;
  return (
    <div className="gr-card">
      <div className="gr-card__body">{body}</div>
    </div>
  );
};

/**
 * Renders its children only while the cloud is reachable; otherwise shows
 * the offline notice (and its own page header, since the child page that
 * would set one isn't mounted). The children mount — and load — once the
 * connection is back.
 */
const OnlineOnly: React.FC<{ title: string; text: string; children: React.ReactNode }> = ({ title, text, children }) => {
  const { connected, checking, retry } = useCloudConnection();
  const { setHeaderContent } = usePageHeader();

  useEffect(() => {
    if (!connected) setHeaderContent({ title, subtitle: 'Needs an internet connection' });
  }, [connected, title, setHeaderContent]);

  if (!connected) return <OfflineNotice text={text} checking={checking} onRetry={() => void retry()} />;
  return <>{children}</>;
};

export default OnlineOnly;
