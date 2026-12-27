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
  onOpenDevices?: () => void;
}

export function PhoneRemote({ capture, onClose, onOpenDevices }: PhoneRemoteProps) {
  const { phase, remote, frame, aspect, refresh } = capture;
  const [networks, setNetworks] = useState<Network[]>([]);
  const [address, setAddress] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [confirmForget, setConfirmForget] = useState(false);
  const portrait = aspect === '9:16';
  const newPair = !phase || phase === 'closed';
  const stopped = phase === 'paused' || phase === 'offline';
  const chooseNetwork = newPair || stopped;
  const inviting = phase === 'inviting' || phase === 'approval';
  const remembered = !newPair && !inviting;
  const recording = phase === 'recording';

  useEffect(() => {
    if (!chooseNetwork) return;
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
  }, [chooseNetwork]);

  async function act(command: string, args?: Record<string, unknown>) {
    setBusy(true);
    setError('');
    try {
      await invoke(command, args);
      await refresh();
      setConfirmForget(false);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  const linked = remote?.linked;
  if (confirmForget && remembered && !recording && !linked) {
    return (
      <Sheet title="Forget iPhone?" onClose={() => setConfirmForget(false)}>
        <p>This phone will need to scan a new code. Any unfinished transfers will stop. Saved recordings stay on the Mac.</p>
        {error && <p role="alert">{error}</p>}
        <footer>
          <button disabled={busy} onClick={() => setConfirmForget(false)}>Keep pairing</button>
          <button className="primary-action" disabled={busy} onClick={() => act('remote_forget')}>Forget iPhone</button>
        </footer>
      </Sheet>
    );
  }
  return (
    <Sheet title={linked ? 'My Devices remote' : remembered ? 'iPhone remote' : 'Pair iPhone'} onClose={onClose}>
      {onOpenDevices && (newPair || linked) && <>
        <p>{linked
          ? 'A linked device can preview and record this frame. Turn off Remote recording in My Devices to stop sharing with it.'
          : 'Already linked in My Devices? Choose + → Mac display in your project. No QR code is needed.'}</p>
        <button className="phone-frame" onClick={onOpenDevices}><Smartphone size={16} />My Devices</button>
      </>}
      {newPair && <p>Use the same local network on both devices. Your approved iPhone can reconnect to preview and record the selected frame while Pulse Desktop is open.</p>}
      {phase === 'paused' && <p role="status">Your iPhone is remembered. Resume to allow it to reconnect on this network.</p>}
      {phase === 'waiting' && <p role="status">In a Pulse project on your device, tap + and choose Mac display to preview and record this frame.</p>}
      {chooseNetwork && (
        <label>Local network
          <select value={address} disabled={busy || !networks.length} onChange={e => setAddress(e.target.value)}>
            {!networks.length && <option value="">Connect to Wi-Fi or Ethernet</option>}
            {networks.map(n => <option key={n.address} value={n.address}>{n.name} · {n.address}</option>)}
          </select>
        </label>
      )}
      {phase === 'inviting' && <>
        <p role="status">In Pulse Cam, open New project → Desktop remote → Scan Mac QR code. Scan within two minutes, then approve here.</p>
        {remote?.qr && <img className="pairing-code" src={'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(remote.qr)}
          alt="Scan to pair Pulse Cam with this Mac" />}
      </>}
      {phase === 'approval' && <p role="status">Remember the iPhone at {remote?.peer}? Approve only if you just scanned this code. This phone can preview and record the selected frame until you pause or forget it.</p>}
      {phase === 'paired' && !linked && <p role="status">{remote?.previewing
        ? 'Your iPhone is previewing the selected frame. Choose Pause remote to stop sharing.'
        : 'Your iPhone is connected. Hold the shutter in Pulse Cam to record.'}</p>}
      {recording && <p role="status">{remote?.previewing
        ? 'Recording the selected frame and sharing its preview with your device.'
        : 'Recording the selected frame.'}</p>}
      {!recording && !inviting && (
        <button className="phone-frame" disabled={busy} onClick={() => act('open_region_selector', {
          aspectRatio: '9:16', scaleToPreset: false,
        })}>
          <Crop size={16} />
          {portrait && frame ? 'Move or resize frame · ' + frame[2] + ' × ' + frame[3] : 'Choose 9:16 frame'}
        </button>
      )}
      {remembered && !recording && !linked && (
        <button className="phone-frame" disabled={busy} onClick={() => setConfirmForget(true)}>
          <Unplug size={16} />Forget iPhone
        </button>
      )}
      {(error || remote?.message) && <p role="alert">{error || remote?.message}</p>}
      <footer>
        {inviting && <button disabled={busy} onClick={() => act('remote_close')}>Cancel pairing</button>}
        {remembered && !recording && !linked && phase !== 'paused' && (
          <button disabled={busy} onClick={() => act('remote_pause')}>Pause remote</button>
        )}
        {chooseNetwork && (
          <button className="primary-action" disabled={busy || !address}
            onClick={() => act('remote_open', { address, resume: stopped })}>
            {stopped ? <><Smartphone size={16} />Resume remote</> : <><QrCode size={16} />Show QR code</>}
          </button>
        )}
        {phase === 'approval' && (
          <button className="primary-action" disabled={busy} onClick={() => act('remote_approve')}>
            <Smartphone size={16} />Approve iPhone
          </button>
        )}
        {recording && <button className="primary-action" disabled={busy}
          onClick={() => act('remote_stop_take')}>Stop take</button>}
        {remembered && !recording && !stopped && <button className="primary-action" onClick={onClose}>Done</button>}
      </footer>
    </Sheet>
  );
}
