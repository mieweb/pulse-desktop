import { ArrowUpRight, MonitorSmartphone, Moon, Plus, RefreshCw, Sun, UsersRound } from 'lucide-react';
import type { Project } from '../types';
import { formatDuration } from '../formatDuration';
import { ClipThumbnail } from './ClipThumbnail';
import { SoftwareUpdates } from './SoftwareUpdates';
import './ProjectPanel.css';

interface ProjectPanelProps {
  projects: Project[];
  currentProject: string | null;
  loading: boolean;
  locked: boolean;
  dark: boolean;
  onToggleTheme: () => void;
  onNewProject: () => void;
  onOpenShared?: () => void;
  onOpenDevices?: () => void;
  onSelect: (name: string) => void;
  onRefresh: () => void;
}

const projectDate = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' });

export function ProjectPanel({ projects, currentProject, loading, locked, dark,
  onToggleTheme, onNewProject, onOpenShared, onOpenDevices, onSelect, onRefresh }: ProjectPanelProps) {
  const themeLabel = dark ? 'Switch to light mode' : 'Switch to dark mode';
  return (
    <aside className="library">
      <div className="library-heading">
        <h1>Pulse</h1>
        <SoftwareUpdates locked={locked} />
        <button className="circle" title={themeLabel} aria-label={themeLabel} onClick={onToggleTheme}>
          {dark ? <Sun size={17} /> : <Moon size={17} />}
        </button>
      </div>
      {onOpenDevices && (
        <button type="button" className="shared-pulses" onClick={onOpenDevices}
          title="Link a phone or tablet and manage remote recording">
          <MonitorSmartphone size={18} aria-hidden="true" />My Devices
          <ArrowUpRight size={15} aria-hidden="true" />
        </button>
      )}
      {onOpenShared && (
        <button type="button" className="shared-pulses" onClick={onOpenShared} disabled={locked}
          title="Open the Shared Pulses window to join or edit a project">
          <UsersRound size={18} aria-hidden="true" />Shared Pulses
          <ArrowUpRight size={15} aria-hidden="true" />
        </button>
      )}
      <div className="library-tools">
        <h2>Projects</h2>
        <button title="Refresh projects" aria-label="Refresh projects" disabled={loading || locked}
          onClick={onRefresh}><RefreshCw size={14} /></button>
      </div>
      <nav aria-label="Projects" aria-busy={loading}>
        {!projects.length && <p>{loading ? 'Loading projects…' : 'No projects yet'}</p>}
        {projects.map(project => {
          const date = new Date(project.lastModified);
          const duration = formatDuration(project.durationMs);
          return (
            <button className="project-row" key={project.name} title={project.name}
              onClick={() => onSelect(project.name)} disabled={locked}
              aria-current={currentProject === project.name ? 'true' : undefined}>
              <span className="project-cover">
                <ClipThumbnail projectName={project.name} filename={project.coverFilename} />
              </span>
              <span className="project-summary">
                <strong>{project.name}</strong>
                <span>{project.videoCount} {project.videoCount === 1 ? 'clip' : 'clips'}
                  {duration && ' · ' + duration}
                  {!isNaN(date.valueOf()) && <> · {projectDate.format(date)}</>}
                </span>
              </span>
            </button>
          );
        })}
      </nav>
      <button className="new-project" onClick={onNewProject} disabled={locked}>
        <span><Plus size={21} strokeWidth={2.4} /></span>New project
      </button>
    </aside>
  );
}
