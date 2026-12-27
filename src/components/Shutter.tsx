import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Crop, MousePointer2, QrCode, Smartphone } from 'lucide-react';
import { canCapture, isMac, type Capture } from '../hooks/useCapture';
import type { RecordingStatus } from '../types';

interface ShutterProps {
  capture: Capture;
  status: RecordingStatus;
  disabled: boolean;
  onPair: () => void;
  onError: (message: string) => void;
}

type Mode = 'hold' | 'hands-free';
type Take = { start: Promise<void>; readonly mode: Mode; stopping: boolean };

export function Shutter({ capture, status, disabled, onPair, onError }: ShutterProps) {
  const { remoteActive, phase, aspect, refresh } = capture;
  const held = useRef<Take | null>(null);
  const [mode, setMode] = useState<Mode | null>(null);
  const pressed = mode !== null;
  const canPan = canCapture && capture.frame !== null;

  const clear = useCallback(() => {
    held.current = null;
    setMode(null);
  }, []);

  const press = (mode: Mode) => {
    if (held.current || remoteActive || disabled || status === 'recording' || status === 'saving') return;
    const start = invoke<void>('start_recording', { handsFree: mode === 'hands-free' });
    const take = { start, mode, stopping: false };
    held.current = take;
    setMode(mode);
    void take.start.catch(err => {
      if (held.current === take) clear();
      onError(String(err));
    });
  };

  // Release is ordered after acceptance even for a tap during native startup.
  const release = useCallback(() => {
    const take = held.current;
    if (!take || take.stopping) return;
    take.stopping = true;
    void take.start.then(async () => {
      if (held.current !== take) return;
      try {
        await invoke('stop_recording', { handsFree: take.mode === 'hands-free' });
        if (held.current === take) clear();
      } catch (err) {
        if (held.current !== take) return;
        // Offer a retry button but keep the original native shutter owner.
        take.stopping = false;
        setMode('hands-free');
        onError(String(err));
      }
    }, () => {});
  }, [clear, onError]);

  const releaseHold = useCallback(() => {
    if (held.current?.mode === 'hold') release();
  }, [release]);

  useEffect(() => {
    if (status === 'idle' || status === 'error' || status === 'saving') clear();
  }, [status, clear]);

  useEffect(() => {
    window.addEventListener('blur', releaseHold);
    window.addEventListener('pagehide', release);
    return () => {
      release();
      window.removeEventListener('blur', releaseHold);
      window.removeEventListener('pagehide', release);
    };
  }, [release, releaseHold]);

  if (mode === 'hands-free') {
    return (
      <div className="shutter-wrap">
        <button key="stop" type="button" className="hands-free-stop" onClick={release} autoFocus>
          <span className="shutter active"><span /></span>
          Stop and save
        </button>
        <span role="status">{canPan ? 'Recording · Drag to pan' : 'Recording'}</span>
      </div>
    );
  }

  // A returning phone must not replace the button that owns a local press.
  if (remoteActive && !pressed && status !== 'recording' && status !== 'saving') {
    const recording = phase === 'recording';
    const needsFrame = phase === 'paired' && aspect !== '9:16';
    const label = recording ? 'Stop take' : needsFrame ? 'Choose 9:16 frame' : phase === 'paired'
      ? capture.remote?.linked ? 'Device connected' : 'iPhone connected'
      : phase === 'approval' ? 'Review request' : 'Show QR code';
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
          press('hold');
        }}
        onPointerUp={releaseHold} onPointerCancel={releaseHold} onLostPointerCapture={releaseHold}
        onBlur={releaseHold}
        onKeyDown={event => {
          if (event.key === ' ' || event.key === 'Enter') {
            event.preventDefault();
            if (!event.repeat) press('hold');
          }
        }}
        onKeyUp={event => {
          if (event.key === ' ' || event.key === 'Enter') {
            event.preventDefault();
            releaseHold();
          }
        }}
        onClick={event => {
          // VoiceOver sends a click without pointer or key events.
          if (event.detail === 0) held.current ? releaseHold() : press('hold');
        }}
      ><span /></button>
      <span role="status">{status === 'saving' ? 'Saving…' : recording ? 'Recording · Release to save' :
        <>Hold to record <kbd>{shortcut}</kbd></>}</span>
      {canPan && <button type="button" className="hands-free-start"
        disabled={disabled || recording || status === 'saving'}
        title="Start recording, then drag the frame border or grip to pan"
        onClick={() => press('hands-free')}>
        <MousePointer2 size={14} aria-hidden="true" /> Start hands-free
      </button>}
    </div>
  );
}
