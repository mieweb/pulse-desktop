import { useCallback, useEffect, useRef, useState } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ArrowUpRight, Download, RefreshCw } from 'lucide-react';
import { checkReleases, installerFor, releasesPage, type Update } from '../updates';
import { updateStrings as copy } from '../strings/updates';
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

  const label = update ? copy.availableLabel(update.version) : copy.check;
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
      {open && <Sheet title={copy.title} onClose={() => setOpen(false)}>
        <div className="update-summary" role="status">
          <img src="/favicon.png" width="48" height="48" alt="" />
          <div>
            <strong>{!installer ? copy.unsupported :
              update ? copy.available(update.version) :
              status === 'checking' ? copy.checking :
              status === 'failed' ? copy.checkFailed : copy.current}</strong>
            <p>{copy.installed(installed, installer ? copy.platforms[installer.platform] : undefined)}</p>
          </div>
        </div>
        {update && <p>{installer?.platform === 'windowsX64' ? copy.installWindows : copy.installMac}</p>}
        {status === 'failed' && <p role="status">{update ? copy.refreshFailed : copy.retryLater}</p>}
        {installer && <div className="update-preference">
          <label className="check-row">
            <input type="checkbox" checked={automatic} aria-describedby="update-privacy"
              onChange={event => {
                const enabled = event.currentTarget.checked;
                localStorage.setItem(automaticKey, String(enabled));
                setAutomatic(enabled);
              }} />
            {copy.automatic}
          </label>
          <p id="update-privacy">{copy.privacy}</p>
        </div>}
        {browserError && <p role="alert">{copy.browserError(releasesPage.replace('https://', ''))}</p>}
        <footer className="update-actions">
          <button onClick={() => visit(update?.notes ?? releasesPage)}>
            {update ? copy.notes : copy.releases} <ArrowUpRight size={15} aria-hidden="true" />
          </button>
          {update ? <button className="primary-action" onClick={() => visit(update.download)}>
            <Download size={16} aria-hidden="true" /> {copy.download}
          </button> : installer && <button className="primary-action" onClick={check} disabled={status === 'checking'}>
            <RefreshCw size={15} aria-hidden="true" /> {copy.retry}
          </button>}
        </footer>
      </Sheet>}
    </>
  );
}
