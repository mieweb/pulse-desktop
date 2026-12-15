import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import type { RecordingStatus, ErrorEvent } from '../types';

export function useRecording() {
  const [status, setStatus] = useState<RecordingStatus>('idle');
  const [error, setError] = useState('');
  useEffect(() => {
    const subscriptions = [
      listen<RecordingStatus>('recording-status', event => {
        setStatus(event.payload);
        if (event.payload === 'recording') setError('');
      }),
      listen<ErrorEvent>('recording-error', event => setError(event.payload.message)),
    ];
    return () => subscriptions.forEach(p => void p.then(unlisten => unlisten()));
  }, []);
  return { status, error, setError };
}
