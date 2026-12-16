import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Film } from 'lucide-react';

interface ClipThumbnailProps {
  projectName: string | null;
  filename: string | null;
}

// Decode only visible items. Never hand the webview a file URL or a whole video.
export function ClipThumbnail({ projectName, filename }: ClipThumbnailProps) {
  const ref = useRef<HTMLSpanElement>(null);
  const [source, setSource] = useState<string | null>(null);

  useEffect(() => {
    setSource(null);
    if (!ref.current || !projectName || !filename || !navigator.platform.includes('Mac')) return;
    let mounted = true;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      void invoke<string | null>('clip_thumbnail', { projectName, filename })
        .then((src) => { if (mounted) setSource(src); })
        .catch(() => { /* Missing or unreadable media keeps its film glyph. */ });
    });
    observer.observe(ref.current);
    return () => { mounted = false; observer.disconnect(); };
  }, [projectName, filename]);

  return (
    <span ref={ref} className="thumbnail-content" aria-hidden="true">
      {source ? <img src={source} alt="" /> : <Film size={20} />}
    </span>
  );
}
