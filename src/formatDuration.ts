export function formatDuration(ms: number) {
  if (!Number.isFinite(ms) || ms <= 0) return null;
  if (ms < 1000) return '<1s';
  const seconds = Math.round(ms / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}
