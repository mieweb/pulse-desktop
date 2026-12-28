import { useEffect, useState } from 'react';
import { FolderOpen, Smartphone, X } from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useRecording } from './hooks/useRecording';
import { useSettings } from './hooks/useSettings';
import { useProjects } from './hooks/useProjects';
import { isMac, isWindows, useCapture } from './hooks/useCapture';
import { ScreenRecordingAccess } from './components/ScreenRecordingAccess';
import { SettingsPanel } from './components/SettingsPanel';
import WindowsDevices from './components/WindowsDevices';
import { PhoneRemote } from './components/PhoneRemote';
import { RegionOverlay } from './components/RegionOverlay';
import { ProjectPanel } from './components/ProjectPanel';
import { ProjectNameModal } from './components/ProjectNameModal';
import ClipsList from './components/ClipsList';
import DebugControls from './components/DebugControls';
import type { CaptureRegion } from './types';
import './App.css';

const params = new URLSearchParams(window.location.search);
const selector = params.get('mode') === 'region-selector';
if (selector) document.documentElement.classList.add('region-selector-mode');

function RegionSelector() {
  const ratio = params.get('aspectRatio');
  const [error, setError] = useState('');
  const close = () => invoke('close_region_selector').catch(err => setError(String(err)));
  const choose = async (region: CaptureRegion) => {
    try {
      await invoke('set_capture_region', { ...region });
      await close();
    } catch (err) { setError(String(err)); }
  };
  return (
    <>
      <RegionOverlay isVisible aspectRatio={ratio === '16:9' || ratio === '9:16' ? ratio : 'none'}
        onRegionSelected={choose} onCancel={close} />
      {error && <p className="region-error" role="alert">{error}</p>}
    </>
  );
}

function Workspace() {
  const recording = useRecording();
  const capture = useCapture();
  const library = useProjects();
  const { currentProject } = library;
  const { settings, updateSettings } = useSettings();
  const [debugDragDrop, setDebugDragDrop] = useState(false);
  const [debugAriaFocus, setDebugAriaFocus] = useState(false);
  const [sheet, setSheet] = useState<'new' | 'pair' | 'devices' | null>(null);
  const [sharedPulses, setSharedPulses] = useState<'unavailable' | 'ready' | 'opening'>('unavailable');
  const [dark, setDark] = useState(() => {
    const choice = localStorage.getItem('pulse.appearance');
    return choice ? choice === 'dark' : matchMedia('(prefers-color-scheme: dark)').matches;
  });
  const locked = recording.status === 'recording' || recording.status === 'saving' || capture.phase === 'recording';
  const error = recording.error?.message || library.error || capture.error ||
    (isWindows && capture.remote?.message);
  const needsScreenAccess = isMac && recording.error?.code === 'screen-capture-permission';
  const pairLabel = capture.remote?.linked
    ? capture.remote.previewing ? 'Live on linked device' : 'My Devices remote'
    : capture.phase === 'approval' ? 'Review iPhone' :
    capture.phase === 'inviting' ? 'Pairing…' :
    capture.phase === 'paused' ? 'Remote paused' :
    capture.phase === 'offline' ? 'Remote offline' :
    capture.remote?.previewing ? 'Live on iPhone' :
    capture.phase === 'waiting' ? 'iPhone remote' : capture.remoteActive ? 'iPhone paired' : 'Pair iPhone';

  useEffect(() => {
    const unsubscribe = listen('project-required', () => setSheet('new'));
    return () => { void unsubscribe.then(fn => fn()); };
  }, []);

  useEffect(() => {
    if (!isMac) return;
    let active = true;
    void invoke<boolean>('shared_pulses_available').then(available => {
      if (active && available) setSharedPulses('ready');
    }).catch(() => {
      // Recorder-only builds may not register the shared library commands.
    });
    return () => { active = false; };
  }, []);

  const openShared = async (clip?: { project: string; filename: string }) => {
    if (sharedPulses !== 'ready' || locked || library.loading) return;
    if (clip && clip.project !== currentProject) {
      recording.setError('The project changed. Choose the clip again.');
      return;
    }
    setSharedPulses('opening');
    try {
      if (clip) await invoke('share_recorded_clip', clip);
      else await invoke('open_shared_pulses');
    } catch (err) {
      recording.setError(String(err));
    } finally {
      setSharedPulses('ready');
    }
  };
  const libraryLocked = locked || library.loading || sharedPulses === 'opening';
  useEffect(() => {
    if (!isWindows || !capture.frame || sheet) return;
    const pan = (event: KeyboardEvent) => {
      if (!event.ctrlKey || !event.altKey || !['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
      if (event.defaultPrevented || !(event.target instanceof Element)) return;
      if (event.target.closest('input, textarea, select, [contenteditable], dialog, [role="dialog"]')) return;
      event.preventDefault();
      void invoke('pan_capture_frame', { direction: event.key }).catch(err => recording.setError(String(err)));
    };
    window.addEventListener('keydown', pan);
    return () => window.removeEventListener('keydown', pan);
  }, [capture.frame, sheet, recording.setError]);

  const openDevices = async () => {
    if (isWindows) {
      setSheet('devices');
      return;
    }
    try {
      await invoke('open_my_devices');
      setSheet(null);
    } catch (err) {
      recording.setError(String(err));
    }
  };
  const showFolder = async () => {
    try {
      const folder = await invoke<string>('get_output_folder');
      await invoke('open_folder', { path: currentProject ? folder + '/' + currentProject : folder });
    } catch (err) { recording.setError(String(err)); }
  };
  const onNewProject = () => setSheet('new');
  const onPair = () => setSheet(isWindows ? 'devices' : 'pair');

  return (
    <main className="workspace" data-theme={dark ? 'dark' : 'light'}>
      <ProjectPanel projects={library.projects} currentProject={currentProject} loading={library.loading}
        dark={dark} onToggleTheme={() => {
          setDark(!dark);
          localStorage.setItem('pulse.appearance', dark ? 'light' : 'dark');
        }}
        locked={libraryLocked} onNewProject={onNewProject}
        onOpenDevices={isWindows || sharedPulses !== 'unavailable' ? openDevices : undefined}
        onOpenShared={sharedPulses !== 'unavailable' ? () => openShared() : undefined}
        onSelect={name => { if (name !== currentProject) void library.select(name); }}
        onRefresh={library.refresh} />
      <section className="project-workspace" aria-label="Current project">
        <header className="project-header">
          <h2 title={currentProject ?? undefined}>{currentProject || 'Clips'}</h2>
          <button className="circle" title="Open project folder" aria-label="Open project folder" onClick={showFolder}>
            <FolderOpen size={17} />
          </button>
          {(isMac || (isWindows && capture.remote?.linked)) && <button className="pair-button" onClick={onPair} aria-label={pairLabel}
            disabled={!capture.remoteActive && (locked || (!currentProject && (!capture.phase || capture.phase === 'closed')))}>
            <Smartphone size={16} /><span role="status">{pairLabel}</span>
          </button>}
        </header>
        {error && <div role="alert" className="notice">
          {needsScreenAccess ? <ScreenRecordingAccess /> : <span>{error}</span>}
          {recording.error && <button className="circle" aria-label="Dismiss" onClick={() => recording.setError('')}>
            <X size={15} />
          </button>}
        </div>}
        <ClipsList projectName={currentProject} outputFolder={settings.outputFolder}
          debugDragDrop={debugDragDrop} debugAriaFocus={debugAriaFocus}
          onShareClip={sharedPulses !== 'unavailable' ? openShared : undefined} shareDisabled={libraryLocked}
          refreshKey={library.refreshKey} onClipsUpdate={library.updateSummaries} onNewProject={onNewProject} />
        <SettingsPanel settings={settings} onSettingsChange={updateSettings} capture={capture}
          status={recording.status} locked={locked} hasProject={!!currentProject}
          onPair={onPair} onError={recording.setError} />
      </section>
      {sheet === 'new' && <ProjectNameModal onCancel={() => setSheet(null)}
        onSubmit={name => library.select(name, true)} />}
      {sheet === 'devices' && <WindowsDevices onClose={() => setSheet(null)} />}
      {sheet === 'pair' && <PhoneRemote capture={capture} onClose={() => setSheet(null)}
        onOpenDevices={isWindows || sharedPulses !== 'unavailable' ? openDevices : undefined} />}
      {import.meta.env.DEV && <DebugControls dragDropEnabled={debugDragDrop} ariaFocusEnabled={debugAriaFocus}
        onDragDropChange={setDebugDragDrop} onAriaFocusChange={setDebugAriaFocus} />}
    </main>
  );
}

// The selector is a separate webview. It must never auto-select a project or run a second recorder UI.
export default function App() {
  return selector ? <RegionSelector /> : <Workspace />;
}
