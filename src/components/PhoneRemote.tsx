import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import './PhoneRemote.css';

type Network = { name: string; address: string };
type Status = { qr: string | null; phase: 'inviting' | 'approval' | 'paired' | 'recording' | 'closed'; peer: string | null; message: string | null };

export function PhoneRemote() {
  const [networks, setNetworks] = useState<Network[]>([]);
  const [address, setAddress] = useState('');
  const [status, setStatus] = useState<Status | null>(null);
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState(false);
  const [region, setRegion] = useState<[number, number, number, number] | null>(null);
  useEffect(() => {
    let mounted = true;
    let polling = false;
    const refresh = async () => {
      if (polling) return;
      polling = true;
      try {
        const [current, frame, interfaces] = await Promise.all([
          invoke<Status | null>('remote_status'),
          invoke<[number, number, number, number] | null>('get_capture_region'),
          invoke<Network[]>('remote_networks'),
        ]);
        if (mounted) {
          setStatus(current);
          setRegion(frame);
          setNetworks(interfaces);
          setAddress((prev) => interfaces.some((n) => n.address === prev) ? prev : interfaces[0]?.address ?? '');
        }
      } catch (e) {
        if (mounted) setMessage(String(e));
      } finally {
        polling = false;
      }
    };
    void refresh();
    const timer = window.setInterval(refresh, 800);
    return () => { mounted = false; window.clearInterval(timer); };
  }, []);
  const act = async (action: () => Promise<void>) => {
    setMessage('');
    setBusy(true);
    try { await action(); }
    catch (e) { setMessage(String(e)); }
    finally { setBusy(false); }
  };
  const phase = status?.phase;
  const active = phase && phase !== 'closed';
  const open = () => act(async () => {
    setStatus(await invoke<Status>('remote_open', { address }));
  });
  return (
    <section className="phone-remote" aria-label="iPhone remote">
      <h2>iPhone remote</h2>
      <div className="remote-controls">
        <button disabled={busy || phase === 'recording'} onClick={() => act(async () => {
          await invoke('open_region_selector', { aspectRatio: '9:16', scaleToPreset: false });
        })}>{region ? 'Move or resize frame' : 'Choose 9:16 frame'}</button>
        {!active && <>
          <select aria-label="Pairing network" value={address} onChange={(e) => setAddress(e.target.value)}>
            {networks.map((n) => <option key={n.address} value={n.address}>{n.name} · {n.address}</option>)}
          </select>
          <button disabled={busy || !address} onClick={open}>Pair iPhone</button>
        </>}
        {phase === 'approval' && <button disabled={busy} onClick={() => act(async () => {
          await invoke('remote_approve');
        })}>Approve iPhone</button>}
        {phase === 'recording' && <button disabled={busy} onClick={() => act(async () => {
          await invoke('remote_stop_take');
        })}>Stop take</button>}
        {active && <button disabled={busy} onClick={() => act(async () => {
          await invoke('remote_close'); setStatus(null);
        })}>End pairing session</button>}
      </div>
      {phase === 'inviting' && status?.qr && <img src={'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(status.qr)} width="248" height="248" alt="Scan to pair Pulse Cam with this Mac" />}
      <p role="status">{phase === 'inviting' ? 'Scan the code with your iPhone camera within two minutes.'
        : phase === 'approval' ? 'Approve the pairing request from ' + status?.peer + '.'
        : phase === 'recording' ? 'Recording the selected frame.'
        : phase === 'paired' ? 'iPhone paired. Hold the shutter on your phone to record.'
        : !networks.length ? 'Connect to a Wi-Fi or Ethernet LAN to pair.'
        : 'Pair on the same LAN. Use the Mac microphone or choose iPhone narration in Pulse Cam.'}</p>
      {region && <small>Frame {region[2]} × {region[3]} at ({region[0]}, {region[1]})</small>}
      <button className="remote-permission" disabled={busy} onClick={() => act(async () => {
        setMessage(await invoke<string>('authorize_capture'));
      })}>Check screen recording access</button>
      {(message || status?.message) && <p role="status">{message || status?.message}</p>}
    </section>
  );
}
