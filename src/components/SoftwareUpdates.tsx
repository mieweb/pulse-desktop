import { useCallback, useEffect, useRef, useState } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ArrowUpRight, Download, RefreshCw } from 'lucide-react';
import { checkReleases, installerFor, releasesPage, type Update } from '../updates';
import { Sheet } from './Sheet';
import './SoftwareUpdates.css';

const automaticKey = 'pulse.updates.automatic';
const installer = installerFor(import.meta.env.TAURI_ENV_PLATFORM, import.meta.env.TAURI_ENV_ARCH);

export function SoftwareUpdates({ locked }: { locked: boolean }) {
  const [open, setOpen] = useState(false);
  const [automatic, setAutomatic] = useState(() => localStorage.getItem(automaticKey) === 'true');
  const [installed, setInstalled] = useState('');
  const [update, setUpdate] = useState<Update | null>(null);
  const [status, setStatus] = useState<'idle' | 'checking' | 'checked' | 'failed'>('idle');
  const [browserError, setBrowserError] = useState(false);
  const pending = useRef<AbortController | null>(null);

  const check = useCallback(async () => {
    if (!installer || pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    const timeout = window.setTimeout(() => controller.abort(), 15000);
    setBrowserError(false);
    setStatus('checking');
    try {
      const version = await getVersion();
      setInstalled(version);
      // A failed refresh must leave the last verified release and its links intact.
      setUpdate(await checkReleases(version, installer.suffix, controller.signal));
      setStatus('checked');
    } catch {
      setStatus('failed');
    } finally {
      clearTimeout(timeout);
      pending.current = null;
    }
  }, []);

  useEffect(() => () => pending.current?.abort(), []);
  useEffect(() => {
    if (!automatic || status === 'checking') return;
    // Leave startup free for the recorder. A manual check also resets the daily timer.
    const next = window.setTimeout(check, status === 'idle' ? 1500 : 24 * 60 * 60 * 1000);
    return () => clearTimeout(next);
  }, [automatic, status, check]);

  function show() {
    setOpen(true);
    setBrowserError(false);
    void check();
  }

  async function visit(url: string) {
    setBrowserError(false);
    try { await openUrl(url); }
    catch { setBrowserError(true); }
  }

  const label = update ? `Pulse Desktop ${update.version} available` : 'Check for updates';
  return (
    <>
      <button type="button" className="circle updates-button" aria-label={label} title={label}
        aria-haspopup="dialog" disabled={locked} onClick={show}>
        <Download size={17} aria-hidden="true" />
        {update && <span className="update-badge" />}
      </button>
      <span className="update-announcement" role="status" aria-live="polite" aria-atomic="true">
        {update && label}
      </span>
      {open && <Sheet title="Software updates" onClose={() => setOpen(false)}>
        <div className="update-summary" role="status">
          <img src="/favicon.png" width="48" height="48" alt="" />
          <div>
            <strong>{!installer ? 'Check releases on GitHub' :
              update ? `Version ${update.version} is available` :
              status === 'checking' ? 'Checking GitHub…' :
              status === 'failed' ? 'Couldn’t check for updates' : 'No newer version found'}</strong>
            <p>Pulse Desktop {installed}{installer && ` · ${installer.name}`}</p>
          </div>
        </div>
        {update && <p>{installer?.suffix.endsWith('.dmg')
          ? 'Open the disk image from GitHub. Quit Pulse and drag Pulse Desktop into Applications.'
          : 'Download from GitHub in your browser. When you’re ready, quit Pulse and run the installer.'}</p>}
        {status === 'failed' && <p role="status">{update
          ? 'Couldn’t refresh. Showing the last update Pulse found.'
          : 'Try again later or view releases on GitHub.'}</p>}
        {installer && <div className="update-preference">
          <label className="check-row">
            <input type="checkbox" checked={automatic} aria-describedby="update-privacy"
              onChange={event => {
                const enabled = event.currentTarget.checked;
                localStorage.setItem(automaticKey, String(enabled));
                setAutomatic(enabled);
              }} />
            Check automatically
          </label>
          <p id="update-privacy">Check GitHub at launch and once a day. Pulse never sends your clips or project names during checks.</p>
        </div>}
        {browserError && <p role="alert">Couldn’t open your browser. Visit github.com/mieweb/pulse-desktop/releases.</p>}
        <footer className="update-actions">
          <button onClick={() => visit(update?.notes ?? releasesPage)}>
            {update ? 'Release notes' : 'View releases'} <ArrowUpRight size={15} aria-hidden="true" />
          </button>
          {update ? <button className="primary-action" onClick={() => visit(update.download)}>
            <Download size={16} aria-hidden="true" /> Download update
          </button> : installer && <button className="primary-action" onClick={check} disabled={status === 'checking'}>
            <RefreshCw size={15} aria-hidden="true" /> Check again
          </button>}
        </footer>
      </Sheet>}
    </>
  );
}
