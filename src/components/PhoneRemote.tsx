import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Crop, QrCode, Smartphone, Unplug } from 'lucide-react';
import { Sheet } from './Sheet';
import type { Capture } from '../hooks/useCapture';
import './PhoneRemote.css';

type Network = { name: string; address: string };
interface PhoneRemoteProps {
  capture: Capture;
  onClose: () => void;
}

export function PhoneRemote({ capture, onClose }: PhoneRemoteProps) {
  const { phase, remote, remoteActive, frame, aspect, refresh } = capture;
  const [networks, setNetworks] = useState<Network[]>([]);
  const [address, setAddress] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const portrait = aspect === '9:16';

  useEffect(() => {
    if (remoteActive) return;
    let mounted = true;
    async function readNetworks() {
      try {
        const items = await invoke<Network[]>('remote_networks');
        if (!mounted) return;
        setNetworks(items);
        setAddress(previous => items.some(n => n.address === previous) ? previous : items[0]?.address ?? '');
      } catch (err) {
        if (mounted) setError(String(err));
      }
    }
    void readNetworks();
    const timer = window.setInterval(readNetworks, 3000);
    return () => { mounted = false; clearInterval(timer); };
  }, [remoteActive]);

  async function act(command: string, args?: Record<string, unknown>) {
    setBusy(true);
    setError('');
    try {
      await invoke(command, args);
      await refresh();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  const paired = phase === 'paired' || phase === 'recording';
  return (
    <Sheet title={paired ? 'iPhone remote' : 'Pair iPhone'} onClose={onClose}>
      {!remoteActive && <>
        <p>Connect your iPhone to the same local network as this Mac. Choose a portrait frame for the phone shutter.</p>
        <label>Local network
          <select value={address} disabled={busy || !networks.length} onChange={e => setAddress(e.target.value)}>
            {!networks.length && <option value="">Connect to Wi-Fi or Ethernet</option>}
            {networks.map(n => <option key={n.address} value={n.address}>{n.name} · {n.address}</option>)}
          </select>
        </label>
      </>}
      {phase === 'inviting' && <>
        <p role="status">Scan with your iPhone camera within two minutes, then approve the connection here.</p>
        {remote?.qr && <img className="pairing-code" src={'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(remote.qr)}
          alt="Scan to pair Pulse Cam with this Mac" />}
      </>}
      {phase === 'approval' && <p role="status">Approve the request from {remote?.peer} only if you just scanned the code.</p>}
      {paired && <p role="status">{phase === 'recording' ? 'Recording the selected frame.' :
        'Your iPhone is connected. Hold the shutter in Pulse Cam to record. Choose iPhone narration there to use its microphone.'}</p>}
      {phase !== 'recording' && phase !== 'inviting' && phase !== 'approval' && (
        <button className="phone-frame" disabled={busy} onClick={() => act('open_region_selector', {
          aspectRatio: '9:16', scaleToPreset: false,
        })}>
          <Crop size={16} />
          {portrait && frame ? 'Move or resize frame · ' + frame[2] + ' × ' + frame[3] : 'Choose 9:16 frame'}
        </button>
      )}
      {(error || remote?.message) && <p role="alert">{error || remote?.message}</p>}
      <footer>
        {remoteActive && phase !== 'recording' && (
          <button disabled={busy} onClick={() => act('remote_close')}>
            {paired && <Unplug size={15} />}{paired ? 'Disconnect' : 'Cancel pairing'}
          </button>
        )}
        {!remoteActive && (
          <button className="primary-action" disabled={busy || !address} onClick={() => act('remote_open', { address })}>
            <QrCode size={16} />Show QR code
          </button>
        )}
        {phase === 'approval' && (
          <button className="primary-action" disabled={busy} onClick={() => act('remote_approve')}>
            <Smartphone size={16} />Approve iPhone
          </button>
        )}
        {phase === 'recording' && <button className="primary-action" disabled={busy}
          onClick={() => act('remote_stop_take')}>Stop take</button>}
        {phase === 'paired' && <button className="primary-action" onClick={onClose}>Done</button>}
      </footer>
    </Sheet>
  );
}
