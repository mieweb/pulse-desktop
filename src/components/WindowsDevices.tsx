import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Sheet } from './Sheet';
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
  const [name, setName] = useState('My PC');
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
    <Sheet title="My Devices" onClose={close}>
      {!snapshot && !error && <p role="status">Opening My Devices…</p>}
      {phase === 'idle' && (
        <form onSubmit={event => { event.preventDefault(); void act('showDevice', { name: name.trim() }); }}>
          <label>PC name
            <input data-initial-focus maxLength={60} value={name} onChange={event => setName(event.target.value)} />
          </label>
          <p>Show this name for two minutes to nearby devices on this network.</p>
          <button type="submit" className="primary-action" disabled={!name.trim() || busy}>Show this PC</button>
        </form>
      )}
      {(phase === 'offering' || phase === 'linking') && <>
        <p role="status">{phase === 'offering'
          ? 'Visible for two minutes. In Pulse on your phone, choose + → Browse devices → Link device → Find device.'
          : 'Waiting for confirmation on both devices…'}</p>
        <button className="secondary-action" disabled={busy} onClick={() => act('cancelDevice')}>Cancel</button>
      </>}
      {snapshot?.phase === 'request' && snapshot.code && (
        <section className="device-approval" aria-live="polite">
          <strong>Link {snapshot.name}?</strong>
          <p>Compare all six digits on both devices.</p>
          <output aria-label={'Code ' + snapshot.code.split('').join(' ')}>{snapshot.code}</output>
          <p>Only link devices you own. Linked devices can introduce one another and preview or record the selected frame with audio.</p>
          <footer>
            <button disabled={busy} onClick={() => act('cancelDevice')}>Decline</button>
            <button className="primary-action" disabled={busy} onClick={() => act('confirmDevice', { request: snapshot.request })}>Codes match</button>
          </footer>
        </section>
      )}
      {(error || snapshot?.error) && <p role="alert">{error || snapshot?.error}</p>}
      {snapshot && phase !== 'offline' && <>
        <strong>Linked devices</strong>
        {!snapshot.devices.length && <p>No linked devices yet</p>}
        {snapshot.devices.map(peer => (
          <section className="device-peer" key={peer.id}>
            <strong>{peer.name}</strong>
            {removing === peer.id ? <>
              <p>Unlink this device and stop its remote access? Your saved recordings stay on this PC.</p>
              <footer>
                <button disabled={busy} onClick={() => setRemoving(undefined)}>Cancel</button>
                <button className="primary-action" disabled={busy} onClick={() => act('unlinkDevice', { id: peer.id })}>Unlink</button>
              </footer>
            </> : <>
              <p>{peer.connected ? 'Connected' : 'Offline'}</p>
              <footer>
                <label className="check-row">
                  <input type="checkbox" aria-label={'Remote recording for ' + peer.name}
                    checked={peer.allowRemote} disabled={busy}
                    onChange={e => act('setDeviceRemote', { id: peer.id, enabled: e.target.checked })} />
                  Remote recording
                </label>
                <button aria-label={'Unlink ' + peer.name} onClick={() => setRemoving(peer.id)}>Unlink…</button>
              </footer>
            </>}
          </section>
        ))}
        <p>Choose a 9:16 frame on the PC. On your phone, open a project and choose + → Mac display. The phone uses that label for Windows too.</p>
      </>}
    </Sheet>
  );
}
