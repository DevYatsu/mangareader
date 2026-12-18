function parseTimestamp(dt: string): number {
  if (!dt) return Number.NaN;
  const trimmed = dt.trim();
  if (!trimmed) return Number.NaN;
  if (/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}(\.\d+)?$/.test(trimmed)) {
    return Date.parse(trimmed.replace(' ', 'T') + 'Z');
  }
  if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?$/.test(trimmed)) {
    return Date.parse(trimmed + 'Z');
  }
  return Date.parse(trimmed);
}

export function relativeTime(dt: string): string {
  const ts = parseTimestamp(dt);
  if (Number.isNaN(ts)) return dt;
  const diff = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diff < 60) return 'just now';
  if (diff < 3600) {
    const mins = Math.floor(diff / 60);
    return mins === 1 ? '1 min ago' : `${mins} min ago`;
  }
  if (diff < 86400) {
    const hours = Math.floor(diff / 3600);
    return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
  }
  if (diff < 604800) {
    const days = Math.floor(diff / 86400);
    return days === 1 ? '1 day ago' : `${days} days ago`;
  }
  if (diff < 2592000) {
    const weeks = Math.floor(diff / 604800);
    return weeks === 1 ? '1 week ago' : `${weeks} weeks ago`;
  }
  if (diff < 31536000) {
    const months = Math.floor(diff / 2592000);
    return months === 1 ? '1 month ago' : `${months} months ago`;
  }
  const years = Math.floor(diff / 31536000);
  return years === 1 ? '1 year ago' : `${years} years ago`;
}

export function formatAbsoluteDate(dt: string): string {
  const ts = parseTimestamp(dt);
  if (Number.isNaN(ts)) return dt;
  return new Intl.DateTimeFormat('en-US', {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(new Date(ts));
}

export function formatChapter(num: number): string {
  return Number.isInteger(num) ? String(num) : String(num);
}

export function chapterCountLabel(count: number): string {
  return count === 1 ? '1 Ch.' : `${count} Chs.`;
}
