import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { Project } from '../types';
import { useActivity } from './useActivity';

export function useProjects() {
  const [projects, setProjects] = useState<Project[]>([]);
  const [currentProject, setCurrentProject] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [refreshKey, setRefreshKey] = useState(0);
  const { updateActivity } = useActivity();
  const version = useRef(0);

  // The native project is the recording destination. Load both together and ignore
  // older responses if another selection or a filesystem update has overtaken us.
  const load = useCallback(async (reconcile: boolean) => {
    const request = ++version.current;
    setLoading(true);
    try {
      let name = await invoke<string | null>('get_current_project');
      if (name && reconcile) await invoke('reconcile_project_timeline', { projectName: name });
      const items = await invoke<Project[]>('get_projects');
      if (request !== version.current) return;
      if (!items.some(item => item.name === name)) {
        name = items[0]?.name ?? null;
        if (name) await invoke('set_current_project', { projectName: name });
      }
      if (request !== version.current) return;
      setProjects(items);
      setCurrentProject(name);
      setRefreshKey(key => key + 1);
      setError('');
    } catch (err) {
      if (request === version.current) setError(String(err));
    } finally {
      if (request === version.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
    // One file write can produce multiple watcher events and a clip-saved event.
    let timer: number;
    const schedule = () => {
      clearTimeout(timer);
      timer = window.setTimeout(() => void load(true), 300);
    };
    const subscriptions = [listen('filesystem-changed', schedule), listen('clip-saved', schedule)];
    return () => {
      ++version.current;
      clearTimeout(timer);
      subscriptions.forEach(p => void p.then(unlisten => unlisten()));
    };
  }, [load]);

  // Refresh sidebar metadata after edits without reloading the open clip list or clearing undo.
  const updateSummaries = useCallback(async () => {
    const request = version.current;
    try {
      const items = await invoke<Project[]>('get_projects');
      if (request === version.current) setProjects(items);
    } catch (err) {
      if (request === version.current) setError(String(err));
    }
  }, []);

  const select = async (name: string, create = false) => {
    void updateActivity();
    ++version.current;
    setLoading(true);
    try {
      if (create) await invoke('create_project', { projectName: name });
      await invoke('set_current_project', { projectName: name });
      setCurrentProject(name);
      await load(!create);
    } catch (err) {
      setLoading(false);
      if (create) throw err;
      setError(String(err));
    }
  };

  return { projects, currentProject, loading, error, refreshKey, select, updateSummaries, refresh: () => load(true) };
}
