import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Sheet } from './Sheet';
import { windowsStrings as text } from '../strings/windows';
import './WindowsDevices.css';

type Peer = { id: string; name: string; connected: boolean; allowRemote: boolean };
type Snapshot = {
  phase: 'idle' | 'offering' | 'request' | 'linking' | 'offline';
  devices: Peer[];
  code?: string;
  request?: string;
  name?: string;
  error?: string;
};

export default function WindowsDevices({ onClose }: { onClose: () => void }) {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [name, setName] = useState(text.defaultName);
  const [error, setError] = useState('');
  const [removing, setRemoving] = useState<string>();
  const [busy, setBusy] = useState(false);
  const phase = snapshot?.phase;

  useEffect(() => {
    let active = true;
    let timer: number;
    async function poll() {
      try {
        const current = await invoke<Snapshot | null>('devices_snapshot');
        if (active) setSnapshot(current);
      } catch (err) {
        if (active) setError(String(err));
      }
      if (active) timer = window.setTimeout(poll, 500);
    }
    void poll();
    return () => { active = false; window.clearTimeout(timer); };
  }, []);

  async function act(op: string, fields = {}) {
    setError('');
    setBusy(true);
    try {
      await invoke('devices_action', { action: { op, ...fields } });
      setRemoving(undefined);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  function close() {
    // Cover a close immediately after Show, before its first status poll.
    if (phase !== 'offline') void act('cancelDevice');
    onClose();
  }

  return (
    <Sheet title={text.title} onClose={close}>
      {!snapshot && !error && <p role="status">{text.opening}</p>}
      {phase === 'idle' && (
        <form onSubmit={event => { event.preventDefault(); void act('showDevice', { name: name.trim() }); }}>
          <label>{text.pcName}
            <input data-initial-focus maxLength={60} value={name} onChange={event => setName(event.target.value)} />
          </label>
          <p>{text.offerHint}</p>
          <button type="submit" className="primary-action" disabled={!name.trim() || busy}>{text.offer}</button>
        </form>
      )}
      {(phase === 'offering' || phase === 'linking') && <>
        <p role="status">{phase === 'offering'
          ? text.offering
          : text.waiting}</p>
        <button className="secondary-action" disabled={busy} onClick={() => act('cancelDevice')}>{text.cancel}</button>
      </>}
      {snapshot?.phase === 'request' && snapshot.code && (
        <section className="device-approval" aria-live="polite">
          <strong>{text.link(snapshot.name ?? '')}</strong>
          <p>{text.compare}</p>
          <output aria-label={text.code(snapshot.code)}>{snapshot.code}</output>
          <p>{text.access}</p>
          <footer>
            <button disabled={busy} onClick={() => act('cancelDevice')}>{text.decline}</button>
            <button className="primary-action" disabled={busy} onClick={() => act('confirmDevice', { request: snapshot.request })}>{text.confirm}</button>
          </footer>
        </section>
      )}
      {(error || snapshot?.error) && <p role="alert">{error || snapshot?.error}</p>}
      {snapshot && phase !== 'offline' && <>
        <strong>{text.devices}</strong>
        {!snapshot.devices.length && <p>{text.empty}</p>}
        {snapshot.devices.map(peer => (
          <section className="device-peer" key={peer.id}>
            <strong>{peer.name}</strong>
            {removing === peer.id ? <>
              <p>{text.confirmUnlink}</p>
              <footer>
                <button disabled={busy} onClick={() => setRemoving(undefined)}>{text.cancel}</button>
                <button className="primary-action" disabled={busy} onClick={() => act('unlinkDevice', { id: peer.id })}>{text.unlink}</button>
              </footer>
            </> : <>
              <p role="status" aria-label={peer.name} aria-atomic="true">
                {peer.connected ? text.connected : text.offline}
              </p>
              <footer>
                <label className="check-row">
                  <input type="checkbox" aria-label={text.remoteLabel(peer.name)}
                    checked={peer.allowRemote} disabled={busy}
                    onChange={e => act('setDeviceRemote', { id: peer.id, enabled: e.target.checked })} />
                  {text.remote}
                </label>
                <button aria-label={text.unlinkLabel(peer.name)} onClick={() => setRemoving(peer.id)}>{text.showUnlink}</button>
              </footer>
            </>}
          </section>
        ))}
        <p>{text.instructions}</p>
      </>}
    </Sheet>
  );
}
