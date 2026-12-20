export interface CardData {
  href: string;
  title: string;
  coverUrl?: string | null;
  badge?: string | null;
  subtitle?: string | null;
  progressPercent?: number | null;
  eager?: boolean;
}

export function escapeHtml(value: unknown): string {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/** One card markup for server pages and client-rendered grids. All input is escaped here. */
export function cardHtml(card: CardData): string {
  const title = escapeHtml(card.title);
  const initial = escapeHtml(Array.from((card.title || '?').trim())[0]?.toUpperCase() ?? '?');
  const cover = card.coverUrl
    ? `<img src="${escapeHtml(card.coverUrl)}" alt="" width="240" height="360" sizes="(max-width: 640px) 50vw, (max-width: 1024px) 25vw, 220px" loading="${card.eager ? 'eager' : 'lazy'}"${card.eager ? ' fetchpriority="high"' : ''} decoding="async" class="h-full w-full object-cover transition duration-500 ease-out group-hover:scale-[1.04]" />`
    : `<span class="flex h-full w-full items-center justify-center bg-gradient-to-br from-surface-elevated via-surface to-obsidian font-display text-5xl font-bold text-zinc-700 select-none" aria-hidden="true">${initial}</span>`;
  const badge = card.badge
    ? `<span class="frosted-pill absolute start-2 top-2 z-10 rounded-md px-2 py-0.5 font-display text-[11px] font-semibold text-zinc-100 tabular-nums">${escapeHtml(card.badge)}</span>`
    : '';
  const percent = card.progressPercent ?? 0;
  const progress =
    percent > 0
      ? `<span class="absolute inset-x-0 bottom-0 z-10 h-1 bg-black/50" aria-hidden="true"><span class="block h-full bg-accent" style="width:${Math.min(100, Math.max(4, percent))}%"></span></span>`
      : '';
  const subtitle = card.subtitle
    ? `<span class="mt-0.5 block truncate text-xs text-zinc-400 tabular-nums">${escapeHtml(card.subtitle)}</span>`
    : '';
  return `<a href="${escapeHtml(card.href)}" class="group block rounded-xl focus:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-4 focus-visible:ring-offset-obsidian"><span class="hover-lift relative block aspect-[2/3] w-full overflow-hidden rounded-xl bg-surface ring-1 ring-white/[0.08] group-hover:ring-accent-border">${cover}${badge}${progress}</span><span class="mt-2.5 line-clamp-2 font-display text-sm font-semibold leading-snug text-zinc-100 transition-colors group-hover:text-accent-text">${title}</span>${subtitle}</a>`;
}
