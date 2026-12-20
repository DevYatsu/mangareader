// Moves reading data stored in localStorage into the signed-in user's account.
// `mangaread_device_owner` ensures one person's reading never lands in another
// account on a shared device. On failure nothing changes and the transfer is
// retried on the next page load.

const PROGRESS_PREFIX = 'mangaread_read_';
const BOOKMARKS_KEY = 'mangaread_bookmarks';
const OWNER_KEY = 'mangaread_device_owner';
const SYNCED_AT_KEY = 'mangaread_synced_at';
const MAX_PROGRESS_PER_REQUEST = 500;

interface LocalChapterProgress {
  status?: unknown;
  page?: unknown;
  updated?: unknown;
}

interface MigrateProgressEntry {
  chapter_id: number;
  page: number;
  status: string;
  updated_at: string;
}

// POST /api/migrate requires UTC timestamps formatted as `YYYY-MM-DD HH:MM:SS`.
function toApiTimestamp(date: Date): string {
  const pad = (n: number): string => String(n).padStart(2, '0');
  const day = `${date.getUTCFullYear()}-${pad(date.getUTCMonth() + 1)}-${pad(date.getUTCDate())}`;
  const time = `${pad(date.getUTCHours())}:${pad(date.getUTCMinutes())}:${pad(date.getUTCSeconds())}`;
  return `${day} ${time}`;
}

function collectProgress(sinceMs: number | null): MigrateProgressEntry[] {
  const entries: MigrateProgressEntry[] = [];
  for (let i = 0; i < localStorage.length; i += 1) {
    const key = localStorage.key(i);
    if (!key || !key.startsWith(PROGRESS_PREFIX)) continue;
    let chapters: Record<string, LocalChapterProgress>;
    try {
      chapters = JSON.parse(localStorage.getItem(key) ?? '{}') as Record<
        string,
        LocalChapterProgress
      >;
    } catch {
      continue; // Corrupt JSON in one key must not break the others.
    }
    for (const [chapterKey, entry] of Object.entries(chapters)) {
      const match = /^ch_(\d+)$/.exec(chapterKey);
      if (!match || !entry || typeof entry !== 'object') continue;
      const status = entry.status;
      if (typeof status !== 'string' || (status !== 'started' && status !== 'finished')) continue;
      const updatedMs = typeof entry.updated === 'string' ? Date.parse(entry.updated) : NaN;
      if (Number.isNaN(updatedMs)) continue;
      if (sinceMs !== null && updatedMs <= sinceMs) continue;
      const page =
        typeof entry.page === 'number' && Number.isInteger(entry.page) && entry.page >= 1
          ? entry.page
          : 1;
      entries.push({
        chapter_id: Number(match[1]),
        page,
        status,
        updated_at: toApiTimestamp(new Date(updatedMs)),
      });
    }
  }
  return entries;
}

function collectBookmarks(): number[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(BOOKMARKS_KEY) ?? 'null');
    if (!Array.isArray(parsed)) return [];
    // The API takes integers; one bad id would make it reject the whole transfer.
    return parsed.map(Number).filter((id) => Number.isInteger(id) && id > 0);
  } catch {
    return [];
  }
}

interface ToastWindow extends Window {
  showToast?: (message: string, tone?: 'success' | 'error' | 'info') => void;
}

export function initDeviceSync(userId: string, successMessage: string): void {
  // Stamp before reading localStorage so entries written mid-sync stay
  // eligible on the next page load.
  const syncedAt = new Date();

  const owner = localStorage.getItem(OWNER_KEY);
  if (owner !== null && owner !== userId) return; // Another user's device data: send nothing.

  const firstTransfer = owner === null;
  let sinceMs: number | null = null;
  if (!firstTransfer) {
    const parsed = Date.parse(localStorage.getItem(SYNCED_AT_KEY) ?? '');
    sinceMs = Number.isNaN(parsed) ? null : parsed;
  }

  const progress = collectProgress(sinceMs);
  const bookmarks = collectBookmarks();
  if (progress.length === 0 && bookmarks.length === 0) return;

  const requests: { bookmarks: number[]; progress: MigrateProgressEntry[] }[] = [];
  if (progress.length === 0) {
    requests.push({ bookmarks, progress: [] });
  } else {
    for (let i = 0; i < progress.length; i += MAX_PROGRESS_PER_REQUEST) {
      requests.push({
        bookmarks: i === 0 ? bookmarks : [],
        progress: progress.slice(i, i + MAX_PROGRESS_PER_REQUEST),
      });
    }
  }

  const send = async (): Promise<void> => {
    try {
      for (const body of requests) {
        const res = await fetch('/api/migrate', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(body),
        });
        if (!res.ok) return; // On failure change nothing; retried on next page load.
      }
    } catch {
      return;
    }
    localStorage.setItem(OWNER_KEY, userId);
    localStorage.setItem(SYNCED_AT_KEY, syncedAt.toISOString());
    localStorage.removeItem(BOOKMARKS_KEY);
    if (firstTransfer) {
      (window as ToastWindow).showToast?.(successMessage, 'success');
    }
  };

  // Idle scheduling keeps the transfer off the first-paint critical path.
  const win = window as Window & { requestIdleCallback?: (cb: () => void) => number };
  if (typeof win.requestIdleCallback === 'function') {
    win.requestIdleCallback(() => void send());
  } else {
    window.setTimeout(() => void send(), 1);
  }
}
