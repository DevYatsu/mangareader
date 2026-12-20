import { siteConfig, THEME_PRESETS } from '../config/site';

export interface UserDto {
  id: number;
  name: string;
  role: 'admin' | 'moderator' | 'member';
  locale: string;
}

export interface OAuthProviderDto {
  key: string;
  label: string;
}

export interface MetaResponse {
  site_title: string;
  tagline: string;
  accent: string;
  bg_page: string;
  home_sections: string[];
  oauth_providers: OAuthProviderDto[];
  user: UserDto | null;
  needs_setup?: boolean;
  signup_mode: 'email' | 'direct' | 'closed';
  password_reset: boolean;
}

export interface SeriesCardDto {
  id: number;
  title: string;
  cover_url: string | null;
  chapter_count: number;
}

export interface ContinueDto {
  series_id: number;
  series_title: string;
  cover_url: string | null;
  manga_id: number;
  chapter_id: number;
  chapter_number: number;
  page: number;
  is_next: boolean;
}

export interface RecentChapterDto {
  series_id: number;
  manga_id: number;
  chapter_id: number;
  series_title: string;
  cover_url: string | null;
  chapter_number: number;
  chapter_title: string | null;
  created_at: string;
}

export interface HomeResponse {
  continuing: ContinueDto[];
  library_new: RecentChapterDto[];
  recent: RecentChapterDto[];
  featured: SeriesCardDto[];
}

export interface SeriesListResponse {
  cards: SeriesCardDto[];
  next: string | null;
  sort: string;
  q: string;
  total: number | null;
}

export interface ChapterLinkDto {
  manga_id: number;
  chapter_id: number;
  number: number;
}

export interface SeriesDetailResponse {
  id: number;
  title: string;
  description: string | null;
  author: string | null;
  cover_url: string | null;
  hidden: boolean;
  fresh: boolean;
  primary_manga_id: number;
  chapter_count: number;
  current_shelf: string | null;
  first_chapter: ChapterLinkDto | null;
  chapters: ChapterLinkDto[];
}

export interface ReaderPageDto {
  index: number;
  url: string;
}

export interface ReaderChapterStubDto {
  id: number;
  manga_id: number;
  number: number;
}

export interface ReaderUpcomingDto {
  id: number;
  number: number;
  prefetch_urls: string[];
}

export interface ReaderNoteDto {
  id: number;
  page: number;
  body: string;
  created_at: string;
}

export interface ReaderPrefsDto {
  layout: 'strip' | 'single' | 'double' | 'vertical';
  direction: 'ltr' | 'rtl';
  fit: '' | 'height' | 'screen' | 'width';
  width: number;
  gap: number;
  bg: 'black' | 'sepia' | 'white' | 'custom';
  bg_custom: string;
  frame: boolean;
  auto_next: boolean;
  auto_prev: boolean;
}

export interface ReaderChapterResponse {
  manga_id: number;
  series_id: number | null;
  manga_title: string;
  back_url: string;
  chapter_id: number;
  chapter_number: number;
  chapter_title: string | null;
  syncing: boolean;
  total_pages: number;
  pages: ReaderPageDto[];
  prev_chapter: ReaderChapterStubDto | null;
  next_chapter: ReaderChapterStubDto | null;
  upcoming: ReaderUpcomingDto[];
  prefs: ReaderPrefsDto;
  notes: ReaderNoteDto[];
  comment_count: number;
}

export interface ShelfCountDto {
  shelf: string;
  label: string;
  count: number;
}

export interface LibraryResponse {
  authenticated: boolean;
  active: string;
  counts: ShelfCountDto[];
  cards: SeriesCardDto[];
}

export interface LegalResponse {
  title: string;
  body: string;
}

export function getApiBase(): string {
  const nodeEnv = (globalThis as { process?: { env?: Record<string, string | undefined> } })
    .process?.env?.API_URL;
  return nodeEnv || import.meta.env.API_URL || 'http://127.0.0.1:3000';
}

// Short-lived bounded cache for anonymous public read endpoints so burst
// traffic on Home, Browse, and Legal responds in <1ms without hitting SQLite.
const PUBLIC_CACHE_TTL_MS = 10_000;
const PUBLIC_CACHE_MAX_ENTRIES = 64;
const publicApiCache = new Map<string, { expires: number; data: unknown }>();

function isCacheablePublicPath(path: string): boolean {
  return (
    path === '/api/v1/home' ||
    path.startsWith('/api/v1/series?') ||
    path === '/api/v1/series' ||
    path.startsWith('/api/v1/legal/')
  );
}

export async function apiFetch<T>(
  path: string,
  request: Request,
  timeoutMs = 6000,
): Promise<{ ok: boolean; status: number; data: T | null }> {
  const base = getApiBase().replace(/\/+$/, '');
  const cookie = request.headers.get('cookie');
  const canCache = !cookie && isCacheablePublicPath(path);

  if (canCache) {
    const hit = publicApiCache.get(path);
    if (hit && hit.expires > Date.now()) {
      return { ok: true, status: 200, data: hit.data as T };
    }
  }

  const headers: Record<string, string> = {
    Accept: 'application/json',
  };
  if (cookie) {
    headers.Cookie = cookie;
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);

  try {
    const res = await fetch(`${base}${path}`, {
      headers,
      redirect: 'manual',
      signal: controller.signal,
    });
    if (!res.ok) {
      return { ok: false, status: res.status, data: null };
    }
    const data = (await res.json()) as T;
    if (canCache) {
      if (publicApiCache.size >= PUBLIC_CACHE_MAX_ENTRIES) {
        const oldestKey = publicApiCache.keys().next().value;
        if (oldestKey) publicApiCache.delete(oldestKey);
      }
      publicApiCache.set(path, { expires: Date.now() + PUBLIC_CACHE_TTL_MS, data });
    }
    return { ok: true, status: res.status, data };
  } catch {
    return { ok: false, status: 503, data: null };
  } finally {
    clearTimeout(timer);
  }
}

const preset = THEME_PRESETS[siteConfig.preset];

export const DEFAULT_META: MetaResponse = {
  site_title: siteConfig.name,
  tagline: siteConfig.tagline,
  accent: siteConfig.accentOverride || preset.accent,
  bg_page: siteConfig.backgroundOverride || preset.background,
  home_sections: [],
  oauth_providers: [],
  user: null,
  needs_setup: false,
  signup_mode: 'closed',
  password_reset: false,
};

// Short-lived cache for anonymous metadata requests so SSR avoids redundant
// backend round-trips on public traffic while still reflecting admin edits quickly.
let anonMetaCache: { expires: number; data: MetaResponse } | null = null;

export async function fetchMeta(request: Request): Promise<MetaResponse> {
  const hasCookie = Boolean(request.headers.get('cookie'));
  const now = Date.now();
  if (!hasCookie && anonMetaCache && anonMetaCache.expires > now) {
    return anonMetaCache.data;
  }

  const res = await apiFetch<MetaResponse>('/api/v1/meta', request);
  if (!res.ok || !res.data) {
    return DEFAULT_META;
  }

  const merged: MetaResponse = {
    ...res.data,
    site_title: res.data.site_title || siteConfig.name,
    tagline: res.data.tagline || siteConfig.tagline,
    // Older backends may omit these; fail closed.
    signup_mode: res.data.signup_mode ?? 'closed',
    password_reset: res.data.password_reset ?? false,
  };

  if (!hasCookie && !merged.user) {
    anonMetaCache = { expires: now + 15_000, data: merged };
  }

  return merged;
}
