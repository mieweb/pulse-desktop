import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { AppSettings } from '../types';
import { useActivity } from './useActivity';

const DEFAULT_OUTPUT_FOLDER = navigator.platform.startsWith('Win') ? '~/Videos/PushToHold' : '~/Movies/PushToHold';

/**
 * Hook to manage app settings
 */
export function useSettings() {
  const { updateActivity } = useActivity();
  
  const [settings, setSettings] = useState<AppSettings>({
    outputFolder: DEFAULT_OUTPUT_FOLDER,
    micEnabled: true,
  });

  useEffect(() => {
    void invoke<string>('get_output_folder')
      .then(outputFolder => setSettings(current => ({ ...current, outputFolder })))
      .catch(error => console.warn('Could not load the output folder', error));
  }, []);

  const updateSettings = (partial: Partial<AppSettings>) => {
    updateActivity();
    setSettings((prev) => ({ ...prev, ...partial }));
  };

  return { settings, updateSettings };
}
