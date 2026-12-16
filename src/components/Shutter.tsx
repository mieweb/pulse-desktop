import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Crop, QrCode, Smartphone } from 'lucide-react';
import { isMac, type Capture } from '../hooks/useCapture';
import type { RecordingStatus } from '../types';

interface ShutterProps {
  capture: Capture;
  status: RecordingStatus;
  disabled: boolean;
  onPair: () => void;
  onError: (message: string) => void;
}

export function Shutter({ capture, status, disabled, onPair, onError }: ShutterProps) {
  const { remoteActive, phase, aspect, refresh } = capture;
  const held = useRef<Promise<void> | null>(null);
  const [pressed, setPressed] = useState(false);

  const press = () => {
    if (held.current || remoteActive || disabled || status === 'recording' || status === 'saving') return;
    setPressed(true);
    const start = invoke<void>('start_recording');
    held.current = start;
    void start.catch(err => {
      if (held.current === start) {
        held.current = null;
        setPressed(false);
      }
      onError(String(err));
    });
  };

  // Release is ordered after acceptance even for a tap during native startup.
  const release = useCallback(() => {
    const start = held.current;
    if (!start) return;
    held.current = null;
    setPressed(false);
    void start.then(() => invoke('stop_recording').catch(err => onError(String(err))), () => {});
  }, [onError]);

  useEffect(() => {
    window.addEventListener('blur', release);
    window.addEventListener('pagehide', release);
    return () => {
      release();
      window.removeEventListener('blur', release);
      window.removeEventListener('pagehide', release);
    };
  }, [release]);

  // A returning phone must not replace the button that owns a local press.
  if (remoteActive && !pressed && status !== 'recording' && status !== 'saving') {
    const recording = phase === 'recording';
    const needsFrame = phase === 'paired' && aspect !== '9:16';
    const label = recording ? 'Stop take' : needsFrame ? 'Choose 9:16 frame' : phase === 'paired'
      ? 'iPhone connected' : phase === 'approval' ? 'Review request' : 'Show QR code';
    return (
      <div className="shutter-wrap">
        <button className={recording ? 'shutter active' : 'remote-shutter'} aria-label={label}
          onClick={async () => {
            try {
              if (recording) { await invoke('remote_stop_take'); await refresh(); }
              else if (needsFrame) await invoke('open_region_selector', { aspectRatio: '9:16', scaleToPreset: false });
              else onPair();
            } catch (err) { onError(String(err)); }
          }}>
          {recording ? <span /> : needsFrame ? <Crop /> : phase === 'inviting' ? <QrCode /> : <Smartphone />}
        </button>
        <span role="status">{label}</span>
      </div>
    );
  }

  const recording = status === 'recording' || pressed;
  const shortcut = isMac ? '⌘⇧R' : 'Ctrl+Shift+R';
  return (
    <div className="shutter-wrap">
      <button className={'shutter' + (recording ? ' active' : '')}
        disabled={!pressed && (disabled || status === 'saving' || status === 'recording')}
        aria-label={pressed ? 'Release to save' : 'Hold to record'}
        aria-keyshortcuts={isMac ? 'Meta+Shift+R' : 'Control+Shift+R'}
        title={'Hold to record, or hold ' + shortcut}
        onPointerDown={event => {
          if (!event.isPrimary || event.button !== 0) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          press();
        }}
        onPointerUp={release} onPointerCancel={release} onLostPointerCapture={release}
        onBlur={release}
        onKeyDown={event => {
          if (event.key === ' ' || event.key === 'Enter') {
            event.preventDefault();
            if (!event.repeat) press();
          }
        }}
        onKeyUp={event => {
          if (event.key === ' ' || event.key === 'Enter') {
            event.preventDefault();
            release();
          }
        }}
        onClick={event => {
          // VoiceOver sends a click without pointer or key events.
          if (event.detail === 0) held.current ? release() : press();
        }}
      ><span /></button>
      <span role="status">{status === 'saving' ? 'Saving…' : recording ? 'Recording · Release to save' :
        <>Hold to record <kbd>{shortcut}</kbd></>}</span>
    </div>
  );
}
