import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { usePreInitStatus } from '../hooks/usePreInitStatus';

// Warming the capturer is an optional setting, independent of the shutter state.
export function StatusIndicator({ locked }: { locked: boolean }) {
  const { status, loading } = usePreInitStatus();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const ready = status === 'Ready';
  return (
    <>
      <label className="check-row">
        <input type="checkbox" checked={ready || status === 'Initializing'}
          disabled={locked || busy || loading || status === 'Initializing' || status === 'ShuttingDown'}
          onChange={async () => {
            setBusy(true);
            setError('');
            try { await invoke('toggle_pre_init'); }
            catch (err) { setError(String(err)); }
            finally { setBusy(false); }
          }} />
        Prepare recorder for faster startup
      </label>
      {error && <p role="alert">{error}</p>}
    </>
  );
}
