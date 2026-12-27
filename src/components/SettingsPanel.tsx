import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ChevronDown, Crop, Maximize, Mic, MicOff, Monitor, RectangleHorizontal, RectangleVertical, Volume2, VolumeX } from 'lucide-react';
import type { AppSettings, AspectRatio, AudioDevice, RecordingStatus } from '../types';
import { canCapture, isMac, isWindows, type Capture } from '../hooks/useCapture';
import { ScreenRecordingAccess } from './ScreenRecordingAccess';
import { Sheet } from './Sheet';
import { Shutter } from './Shutter';
import { StatusIndicator } from './StatusIndicator';
import './SettingsPanel.css';

interface SettingsPanelProps {
  settings: AppSettings;
  onSettingsChange: (settings: Partial<AppSettings>) => void;
  capture: Capture;
  status: RecordingStatus;
  locked: boolean;
  hasProject: boolean;
  onPair: () => void;
  onError: (message: string) => void;
}

const frames = [
  { ratio: '9:16', label: 'Portrait', Icon: RectangleVertical },
  { ratio: '16:9', label: 'Landscape', Icon: RectangleHorizontal },
  { ratio: 'none', label: 'Freeform', Icon: Maximize },
] as const;

export function SettingsPanel({ settings, onSettingsChange, capture, status, locked, hasProject,
  onPair, onError }: SettingsPanelProps) {
  const [sheet, setSheet] = useState<'frame' | 'audio' | null>(null);
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [screenAccess, setScreenAccess] = useState<boolean | null>(null);
  const { frame, label, aspect, remoteActive, refresh } = capture;
  const audioEnabled = settings.micEnabled;
  const selected = settings.selectedAudioDevice;
  const systemAudio = selected?.is_system_audio;
  const AudioIcon = systemAudio ? (audioEnabled ? Volume2 : VolumeX) : (audioEnabled ? Mic : MicOff);
  const defaultMic = devices.find(device => device.is_default);
  const missingInput = selected && !devices.some(device => device.id === selected.id);

  useEffect(() => {
    if (sheet !== 'audio') return;
    setDevices([]);
    let mounted = true;
    void invoke<AudioDevice[]>('get_audio_devices').then(list => {
      if (mounted) setDevices(list);
    }).catch(err => { if (mounted) setError(String(err)); });
    return () => { mounted = false; };
  }, [sheet]);

  function open(which: 'frame' | 'audio') {
    setError('');
    setScreenAccess(null);
    setSheet(which);
  }

  async function act(action: () => Promise<void>) {
    setBusy(true);
    setError('');
    setScreenAccess(null);
    try { await action(); }
    catch (err) { setError(String(err)); }
    finally { setBusy(false); }
  }

  const chooseRegion = (ratio: AspectRatio) => act(async () => {
    await invoke('open_region_selector', { aspectRatio: ratio, scaleToPreset: false });
    setSheet(null);
  });
  const toggleAudio = async () => {
    await invoke('set_mic_enabled', { enabled: !audioEnabled });
    onSettingsChange({ micEnabled: !audioEnabled });
  };
  const audioLabel = `${audioEnabled ? 'Mute' : 'Enable'} ${systemAudio ? 'system audio' : 'microphone'}`;

  return (
    <section className="capture-bar" aria-label="Capture">
      <button className="capture-option" disabled={locked} onClick={() => open('frame')}
        aria-label={'Capture area, ' + label} title="Choose capture area">
        {frame ? <Crop size={18} /> : <Monitor size={18} />} {label} <ChevronDown size={14} />
      </button>
      <Shutter capture={capture} status={status} disabled={!hasProject || !canCapture}
        onPair={onPair} onError={onError} />
      <div className="audio-option">
        <button disabled={busy || locked} aria-label={audioLabel} title={audioLabel}
          onClick={async () => {
            setBusy(true);
            try { await toggleAudio(); }
            catch (err) { onError(String(err)); }
            finally { setBusy(false); }
          }}>
          <AudioIcon size={18} /> {systemAudio ? 'System' : 'Mic'} {audioEnabled ? 'on' : 'off'}
        </button>
        <button disabled={locked} title="Audio settings" aria-label="Audio settings"
          onClick={() => open('audio')}><ChevronDown size={14} /></button>
      </div>
      {sheet === 'frame' && (
        <Sheet title="Capture area" onClose={() => setSheet(null)}>
          <p>{frame ? label + ' · ' + frame[2] + ' × ' + frame[3] + (isWindows ? ' px.' : ' pt.') : 'Full screen selected.'}
            {remoteActive ? ' The remote shutter needs a 9:16 frame.' : !frame && ' Choose a shape, then drag on your display.'}</p>
          <div className="frame-options">
            {frames.map(({ ratio, Icon, label: name }) => (
              <button key={ratio} disabled={busy || locked || (remoteActive && ratio !== '9:16')}
                aria-pressed={!!frame && aspect === ratio} onClick={() => chooseRegion(ratio)}>
                <Icon size={24} />{name}<small>{ratio === 'none' ? 'Any size' : ratio}</small>
              </button>
            ))}
          </div>
          {canCapture && <p>Drag the border or grip to pan. The frame is blue when ready and red while
            recording. Its size stays fixed during a take.</p>}
          {isWindows && <p>Capture uses the primary display. Press Ctrl+Alt and an arrow key in Pulse to pan.</p>}
          {!remoteActive && <button className="secondary-action" disabled={!frame || busy || locked}
            onClick={() => act(async () => {
              await invoke('clear_capture_region');
              await refresh();
              setSheet(null);
            })}><Monitor size={16} /> Use full screen</button>}
          <StatusIndicator locked={locked || remoteActive} />
          {isMac && <button className="secondary-action" disabled={busy || locked}
            onClick={() => act(async () => setScreenAccess(await invoke<boolean>('authorize_capture')))}>
            Check screen recording access
          </button>}
          {screenAccess === true && <p role="status">Screen recording is allowed.</p>}
          {screenAccess === false && <div role="alert"><ScreenRecordingAccess /></div>}
          {error && <p role="alert">{error}</p>}
        </Sheet>
      )}
      {sheet === 'audio' && (
        <Sheet title="Audio settings" onClose={() => setSheet(null)}>
          <label className="check-row"><input type="checkbox" checked={audioEnabled} disabled={busy || locked}
            onChange={() => act(toggleAudio)} />Record audio</label>
          <label>Audio source
            <select value={selected?.id ?? ''} disabled={busy || locked || (!devices.length && !missingInput)}
              aria-describedby={devices.some(d => d.is_system_audio) ? 'mac-audio-scope' : undefined}
              onChange={e => {
                const deviceId = e.target.value;
                void act(async () => {
                  await invoke('set_audio_device', { deviceId });
                  onSettingsChange({ selectedAudioDevice: devices.find(d => d.id === deviceId) });
                });
              }}>
              <option value="">{defaultMic ? `Default microphone · ${defaultMic.name}` : 'Default microphone'}</option>
              {missingInput && <option value={selected.id} disabled>Selected input unavailable</option>}
              {devices.map(d => <option key={d.id} value={d.id}>{d.name}</option>)}
            </select>
          </label>
          {devices.some(d => d.is_system_audio) && (
            <p id="mac-audio-scope">System audio records sound from apps across your computer, including apps outside the frame. It leaves the microphone off.</p>
          )}
          {canCapture && <p>Choosing the device microphone in Pulse Cam overrides this setting. You’ll hear your voice in the Pulse Cam project only.</p>}
          {error && <p role="alert">{error}</p>}
        </Sheet>
      )}
    </section>
  );
}
