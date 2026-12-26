import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Film, FolderPlus, GripVertical, Mic, Play, Plus, Redo2, Trash2, Undo2, UsersRound } from 'lucide-react';
import type { ProjectTimeline, TimelineEntry } from '../types';
import { useUndoRedo } from '../hooks/useUndoRedo';
import { useActivity } from '../hooks/useActivity';
import { formatDuration } from '../formatDuration';
import { ClipThumbnail } from './ClipThumbnail';
import './ClipsList.css';

interface ClipsListProps {
  projectName: string | null;
  outputFolder: string;
  refreshKey?: string | number;
  onNewProject?: () => void;
  onShareClip?: (clip: { project: string; filename: string }) => void;
  shareDisabled?: boolean;
  onClipsUpdate: () => void;
  debugDragDrop?: boolean;
  debugAriaFocus?: boolean;
}

const dateFormat = new Intl.DateTimeFormat(undefined, {
  month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit',
});
const dayFormat = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
const timeFormat = new Intl.DateTimeFormat(undefined, { timeStyle: 'medium' });
const remoteFile = /^remote-[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}\.mp4$/i;

function clipName(clip: TimelineEntry) {
  if (clip.label) return clip.label;
  if (remoteFile.test(clip.filename)) {
    const date = new Date(clip.recordedAt);
    return Number.isFinite(date.getTime()) ? `iPhone take · ${timeFormat.format(date)}` : 'iPhone take';
  }
  return clip.filename.replace(/^recording-(\d+)\.mp4$/i, 'Recording $1');
}

// Rust currently sends a mix of camelCase and snake_case. Preserve the original
// fields for round trips, including native-only metadata.
function ClipMetadata({ clip }: { clip: TimelineEntry & { mic_enabled?: boolean; aspect_ratio?: string } }) {
  const duration = formatDuration(clip.durationMs);
  const recordedAt = new Date(clip.recordedAt);
  const formatter = !clip.label && remoteFile.test(clip.filename) ? dayFormat : dateFormat;
  const reconciled = clip.notes === 'Added during timeline reconciliation';
  const aspect = clip.aspect_ratio ?? clip.aspectRatio;
  const mic = clip.mic_enabled ?? clip.micEnabled;
  // Reconciliation guesses the capture settings. New recordings with aspect
  // "none" also contain a placeholder resolution.
  const showSize = !reconciled && aspect && aspect !== 'none' && clip.resolution.width > 0 && clip.resolution.height > 0;

  return (
    <div className="clip-metadata">
      {duration && <span title={reconciled ? 'Approximate duration' : 'Duration'}>{reconciled && '≈'}{duration}</span>}
      {showSize && <span>{clip.resolution.width}×{clip.resolution.height} · {aspect}</span>}
      {Number.isFinite(recordedAt.getTime()) && (
        <time dateTime={clip.recordedAt} title={recordedAt.toLocaleString()}>{formatter.format(recordedAt)}</time>
      )}
      {!reconciled && mic && <Mic size={13} role="img" aria-label="Microphone enabled" />}
    </div>
  );
}

export default function ClipsList(props: ClipsListProps) {
  if (!props.projectName) {
    return (
      <section className="clips-list" aria-label="Clips">
        <div className="clips-empty">
          <FolderPlus size={34} strokeWidth={1.5} aria-hidden="true" />
          <strong>Choose a project</strong>
          <p>Select or create a project to start recording.</p>
          {props.onNewProject && (
            <button className="primary-action" type="button" onClick={props.onNewProject}>
              <Plus size={16} aria-hidden="true" /> New project
            </button>
          )}
        </div>
      </section>
    );
  }

  // Editing state and undo history belong to one project only.
  return <ProjectClips key={`${props.outputFolder}/${props.projectName}`} {...props} projectName={props.projectName} />;
}

function ProjectClips({
  projectName, outputFolder, refreshKey, onClipsUpdate, onShareClip, shareDisabled, debugAriaFocus, debugDragDrop,
}: ClipsListProps & { projectName: string }) {
  const { updateActivity } = useActivity();
  const { state: clips, setState: setClips, canUndo, canRedo, undo, redo, clearHistory } = useUndoRedo<TimelineEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [drag, setDrag] = useState<{ from: number; to: number } | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editLabel, setEditLabel] = useState('');
  const [pendingShare, setPendingShare] = useState<TimelineEntry | null>(null);
  const visibleClips = clips.filter(clip => !clip.deleted);
  const duration = formatDuration(visibleClips.reduce((total, clip) => total + clip.durationMs, 0));
  const previousClips = useRef(clips);
  const writes = useRef(Promise.resolve(true));

  useEffect(() => {
    let cancelled = false;
    async function loadClips() {
      try {
        const pending = writes.current;
        await pending;
        const timeline = await invoke<ProjectTimeline>('get_project_timeline', { projectName });
        if (cancelled || pending !== writes.current) return;
        writes.current = Promise.resolve(true);
        // Native recording appends to the timeline. Display the latest take first.
        const entries = [...timeline.entries].reverse();
        previousClips.current = entries;
        setClips(entries, false);
        clearHistory();
        setDrag(null);
        setEditingId(null);
        setError(null);
      } catch (err) {
        if (cancelled) return;
        console.error('Failed to load clips:', err);
        setError('Couldn’t load clips. Refresh the project to try again.');
      } finally {
        if (!cancelled) setLoading(false);
      }
    }
    void loadClips();
    return () => { cancelled = true; };
  }, [projectName, refreshKey, clearHistory, setClips]);

  // Serialize edits, including undo/redo. A new recording can arrive while the
  // user edits a label. Never replace the timeline with a stale set of files.
  useEffect(() => {
    if (clips === previousClips.current) return;
    previousClips.current = clips;
    writes.current = writes.current.then(async () => {
      const timeline = await invoke<ProjectTimeline>('get_project_timeline', { projectName });
      const byId = new Map(timeline.entries.map(clip => [clip.id, clip]));
      if (clips.length !== byId.size || clips.some(clip => byId.get(clip.id)?.filename !== clip.filename)) {
        setError('The project changed. Refresh it before editing clips.');
        return false;
      }
      timeline.entries = [...clips].reverse();
      await invoke('save_project_timeline', { projectName, timeline });
      onClipsUpdate();
      setError(null);
      return true;
    }).catch(err => {
      console.error('Failed to save timeline:', err);
      setError('Couldn’t save clip changes. Refresh the project to try again.');
      return false;
    });
  }, [clips, projectName, onClipsUpdate]);

  // Native sharing checks the saved timeline. Undo can make a clip visible
  // before its removal has been cleared on disk.
  useEffect(() => {
    if (!pendingShare) return;
    if (shareDisabled || !clips.includes(pendingShare)) {
      setPendingShare(null);
      return;
    }
    let cancelled = false;
    void writes.current.then(saved => {
      if (cancelled) return;
      setPendingShare(null);
      if (saved) onShareClip?.({ project: projectName, filename: pendingShare.filename });
    });
    return () => { cancelled = true; };
  }, [pendingShare, clips, projectName, onShareClip, shareDisabled]);

  function moveClip(from: number, to: number) {
    if (from === to || to < 0 || to >= visibleClips.length) return;
    updateActivity();
    if (debugDragDrop) console.debug('Reordering clip', { from, to });
    const reordered = [...visibleClips];
    const [moved] = reordered.splice(from, 1);
    reordered.splice(to, 0, moved);
    let index = 0;
    setClips(clips.map(clip => clip.deleted ? clip : reordered[index++]));
  }

  function finishDrag() {
    if (drag) moveClip(drag.from, drag.to);
    setDrag(null);
  }

  function saveLabel(clip: TimelineEntry) {
    setEditingId(null);
    const label = editLabel.trim();
    if (label === clipName(clip)) return;
    updateActivity();
    setClips(clips.map(item => item.id === clip.id ? { ...item, label } : item));
  }

  function deleteClip(clip: TimelineEntry) {
    if (!confirm(`Remove ${clipName(clip)} from this project? The file stays on disk.`)) return;
    updateActivity();
    setClips(clips.map(item => item.id === clip.id
      ? { ...item, deleted: true, deletedAt: new Date().toISOString() }
      : item));
  }

  async function openClip(clip: TimelineEntry) {
    updateActivity();
    try {
      await invoke('open_file', { path: `${outputFolder}/${projectName}/${clip.filename}` });
    } catch (err) {
      console.error('Failed to open clip:', err);
      setError(`Couldn’t open ${clipName(clip)}.`);
    }
  }

  function onRowKeyDown(event: React.KeyboardEvent<HTMLLIElement>, clip: TimelineEntry, index: number) {
    if (event.target !== event.currentTarget) return;
    if (debugAriaFocus) console.debug('Clip keyboard navigation', { index, key: event.key });
    const { key } = event;
    if (key === 'ArrowDown' || key === 'ArrowUp') {
      event.preventDefault();
      const next = index + (key === 'ArrowDown' ? 1 : -1);
      if (event.metaKey || event.ctrlKey) {
        moveClip(index, next);
      } else {
        const row = key === 'ArrowDown' ? event.currentTarget.nextElementSibling : event.currentTarget.previousElementSibling;
        if (row instanceof HTMLElement) row.focus();
      }
    } else if (key === 'Enter') {
      event.preventDefault();
      void openClip(clip);
    } else if (key === ' ') {
      event.preventDefault();
      event.currentTarget.focus();
    } else if (key === 'Delete' || key === 'Backspace') {
      event.preventDefault();
      deleteClip(clip);
    }
  }

  return (
    <section className="clips-list" aria-label="Clips">
      {error && <p className="clips-error" role="alert">{error}</p>}
      {(visibleClips.length > 0 || canUndo || canRedo) && (
        <div className="clips-header">
          <span className="clips-count" aria-live="polite">
            {visibleClips.length} {visibleClips.length === 1 ? 'clip' : 'clips'}{duration && ' · ' + duration}
          </span>
          <div className="clip-actions" role="group" aria-label="Clip history">
            <button
              type="button" className="clip-button" onClick={() => { updateActivity(); undo(); }}
              disabled={!canUndo} title="Undo" aria-label="Undo clip change" aria-keyshortcuts="Meta+Z Control+Z"
            >
              <Undo2 size={16} aria-hidden="true" />
            </button>
            <button
              type="button" className="clip-button" onClick={() => { updateActivity(); redo(); }}
              disabled={!canRedo} title="Redo" aria-label="Redo clip change" aria-keyshortcuts="Meta+Y Control+Y"
            >
              <Redo2 size={16} aria-hidden="true" />
            </button>
          </div>
        </div>
      )}
      {loading ? (
        <div className="clips-empty" role="status">Loading clips…</div>
      ) : visibleClips.length === 0 ? (
        !error && (
          <div className="clips-empty" role="status">
            <Film size={36} strokeWidth={1.4} aria-hidden="true" />
            <strong>No clips yet</strong>
            <p>Hold the shutter here or on your paired iPhone to record.</p>
          </div>
        )
      ) : (
        <>
          <p id="clips-instructions" className="clips-instructions">
            Use the arrow keys to navigate, Command or Control and an arrow to reorder, Enter to play, and Delete to remove.
          </p>
          <ol className="clips-container" role="list" aria-label="Project clips" onMouseUp={finishDrag} onMouseLeave={finishDrag}>
            {visibleClips.map((clip, index) => {
              const name = clipName(clip);
              const drop = drag?.to === index && drag.from !== index
                ? drag.from < index ? 'drop-after' : 'drop-before'
                : '';
              return (
                <li
                  key={clip.id}
                  className={`clip-row ${drag?.from === index ? 'dragging' : ''} ${drop}`}
                  tabIndex={0}
                  aria-label={`Clip ${index + 1}, ${name}`}
                  aria-describedby="clips-instructions"
                  onKeyDown={event => onRowKeyDown(event, clip, index)}
                  onMouseDown={event => {
                    if (event.button !== 0 || (event.target as Element).closest('input, button')) return;
                    event.preventDefault();
                    event.currentTarget.focus();
                    updateActivity();
                    setDrag({ from: index, to: index });
                  }}
                  onMouseEnter={() => {
                    if (drag) setDrag({ ...drag, to: index });
                  }}
                >
                  <GripVertical className="clip-grip" size={15} aria-hidden="true" />
                  <div className="clip-thumbnail" aria-hidden="true">
                    <ClipThumbnail projectName={projectName} filename={clip.filename} />
                  </div>
                  <div className="clip-details">
                    {editingId === clip.id ? (
                      <input
                        type="text"
                        className="clip-label-input"
                        aria-label="Clip name"
                        value={editLabel}
                        onChange={event => setEditLabel(event.target.value)}
                        onKeyDown={event => {
                          event.stopPropagation();
                          if (event.key === 'Enter') event.currentTarget.blur();
                          if (event.key === 'Escape') setEditingId(null);
                        }}
                        onBlur={() => saveLabel(clip)}
                        autoFocus
                      />
                    ) : (
                      <button
                        type="button" className="clip-label"
                        title={`Rename ${name}`} aria-label={`Rename ${name}`}
                        onClick={() => {
                          updateActivity();
                          setEditingId(clip.id);
                          setEditLabel(name);
                        }}
                      >
                        {name}
                      </button>
                    )}
                    <ClipMetadata clip={clip} />
                  </div>
                  <div className="clip-actions">
                    <button
                      type="button" className="clip-button" onClick={() => openClip(clip)}
                      title="Open in system player" aria-label={`Play ${name}`}
                    >
                      <Play size={16} aria-hidden="true" />
                    </button>
                    {onShareClip && (
                      <button
                        type="button" className="clip-button" disabled={shareDisabled || !!pendingShare}
                        onClick={() => {
                          updateActivity();
                          setPendingShare(clip);
                        }}
                        title="Add to shared Pulse…" aria-label={`Add ${name} to shared Pulse…`}
                        aria-haspopup="dialog"
                      >
                        <UsersRound size={16} aria-hidden="true" />
                      </button>
                    )}
                    <button
                      type="button" className="clip-button clip-delete" onClick={() => deleteClip(clip)}
                      title="Remove clip" aria-label={`Remove ${name}`}
                    >
                      <Trash2 size={16} aria-hidden="true" />
                    </button>
                  </div>
                </li>
              );
            })}
          </ol>
        </>
      )}
    </section>
  );
}
