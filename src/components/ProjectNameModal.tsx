import { useState } from 'react';
import { Sheet } from './Sheet';

interface ProjectNameModalProps {
  onSubmit: (name: string) => Promise<void>;
  onCancel: () => void;
}

export function ProjectNameModal({ onSubmit, onCancel }: ProjectNameModalProps) {
  const [name, setName] = useState('');
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);
  const cancel = () => { if (!saving) onCancel(); };

  return (
    <Sheet title="New project" onClose={cancel}>
      <form onSubmit={async (event) => {
        event.preventDefault();
        if (!name.trim() || saving) return;
        setSaving(true);
        try {
          await onSubmit(name.trim());
          onCancel();
        } catch (err) {
          setError(String(err));
          setSaving(false);
        }
      }}>
        <label>Project name
          <input data-initial-focus value={name} onChange={e => setName(e.target.value)}
            maxLength={50} required placeholder="Untitled project" />
        </label>
        {error && <p role="alert">{error}</p>}
        <footer>
          <button type="button" onClick={cancel} disabled={saving}>Cancel</button>
          <button className="primary-action" disabled={saving || !name.trim()}>Create project</button>
        </footer>
      </form>
    </Sheet>
  );
}
