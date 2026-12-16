import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import type { RecordingStatus, ErrorEvent, PreInitStatus } from '../types';

export function useRecording() {
  const [status, setStatus] = useState<RecordingStatus>('idle');
  const [error, setFailure] = useState<ErrorEvent | null>(null);
  const setError = useCallback((message: string) => {
    setFailure(message ? { code: 'desktop', message } : null);
  }, []);
  useEffect(() => {
    const subscriptions = [
      listen<RecordingStatus>('recording-status', event => {
        setStatus(event.payload);
        if (event.payload === 'recording') setFailure(null);
      }),
      listen<ErrorEvent>('recording-error', event => setFailure(event.payload)),
      listen<PreInitStatus>('pre-init-status-changed', event => {
        if (event.payload === 'Ready') {
          setFailure(previous => previous?.code === 'screen-capture-permission' ? null : previous);
        }
      }),
    ];
    return () => subscriptions.forEach(p => void p.then(unlisten => unlisten()));
  }, []);
  return { status, error, setError };
}
