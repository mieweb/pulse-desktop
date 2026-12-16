import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ArrowUpRight } from 'lucide-react';

export function ScreenRecordingAccess() {
  const [opening, setOpening] = useState(false);
  const [failed, setFailed] = useState(false);

  async function openSettings() {
    setOpening(true);
    setFailed(false);
    try {
      await invoke('open_screen_recording_settings');
    } catch {
      setFailed(true);
    } finally {
      setOpening(false);
    }
  }

  return (
    <div className="screen-access">
      <div>
        <strong>Screen recording permission needed</strong>
        <p>Allow pulse-desktop.app to record your screen, then reopen Pulse.</p>
        {failed && <p>Couldn’t open System Settings. Go to Privacy &amp; Security → Screen &amp; System Audio Recording.</p>}
      </div>
      <button className="secondary-action" onClick={openSettings} disabled={opening}>
        Open System Settings <ArrowUpRight size={15} aria-hidden="true" />
      </button>
    </div>
  );
}
