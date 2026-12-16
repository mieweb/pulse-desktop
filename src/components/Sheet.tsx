import { useEffect, useId, useRef, type ReactNode } from 'react';
import { X } from 'lucide-react';

interface SheetProps {
  title: string;
  onClose: () => void;
  children: ReactNode;
}

export function Sheet({ title, onClose, children }: SheetProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => {
    const el = ref.current!;
    el.showModal();
    el.querySelector<HTMLElement>('[data-initial-focus]')?.focus();
    return () => el.close();
  }, []);
  return (
    <dialog className="sheet" ref={ref} aria-labelledby={titleId}
      onCancel={(event) => { event.preventDefault(); onClose(); }}
      onClick={(event) => { if (event.target === ref.current) onClose(); }}>
      <div className="sheet-content">
        <header>
          <h2 id={titleId}>{title}</h2>
          <button className="circle" aria-label="Close" onClick={onClose}><X size={17} /></button>
        </header>
        {children}
      </div>
    </dialog>
  );
}
