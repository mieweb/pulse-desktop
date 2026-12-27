import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { AspectRatio } from '../types';

export const isMac = navigator.platform.includes('Mac');
export const isWindows = navigator.platform.startsWith('Win');
export const canCapture = isMac || isWindows;
export type RemoteStatus = {
  linked?: boolean;
  qr: string | null;
  phase: 'inviting' | 'approval' | 'paired' | 'recording' | 'closed' | 'waiting' | 'paused' | 'offline';
  peer: string | null;
  previewing: boolean;
  message: string | null;
};
type Frame = [number, number, number, number];

function ratioOf(frame: Frame | null): AspectRatio {
  if (!frame) return 'none';
  const [, , w, h] = frame;
  // Match the native portrait check, including rounding to integer display points.
  if (w >= 20 && h >= 20 && Math.abs(16 * w - 9 * h) <= 16) return '9:16';
  if (Math.abs(9 * w - 16 * h) <= 16) return '16:9';
  return 'none';
}

export function useCapture() {
  const [frame, setFrame] = useState<Frame | null>(null);
  const [remote, setRemote] = useState<RemoteStatus | null>(null);
  const [error, setError] = useState('');
  const request = useRef(0);
  const refresh = useCallback(async () => {
    const id = ++request.current;
    try {
      const [region, status] = await Promise.all([
        invoke<Frame | null>('get_capture_region'),
        canCapture ? invoke<RemoteStatus | null>('remote_status') : null,
      ]);
      if (request.current === id) {
        setFrame(region);
        setRemote(status);
        setError('');
      }
    } catch (err) {
      if (request.current === id) setError(String(err));
    }
  }, []);
  useEffect(() => {
    let disposed = false;
    let timer: number;
    const poll = async () => {
      await refresh();
      if (!disposed) timer = window.setTimeout(poll, 800);
    };
    void poll();
    window.addEventListener('focus', refresh);
    return () => {
      disposed = true;
      ++request.current;
      clearTimeout(timer);
      window.removeEventListener('focus', refresh);
    };
  }, [refresh]);
  const phase = remote?.phase;
  const remoteActive = phase === 'inviting' || phase === 'approval' || phase === 'paired' || phase === 'recording';
  const aspect = ratioOf(frame);
  const label = !frame ? 'Full screen' : aspect === 'none' ? 'Custom frame' : aspect + ' frame';
  return { frame, aspect, label, remote, phase, remoteActive, refresh, error };
}

export type Capture = ReturnType<typeof useCapture>;
