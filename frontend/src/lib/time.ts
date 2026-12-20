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

function activeLocale(): string {
  return typeof document === 'undefined' ? 'en' : document.documentElement.lang || 'en';
}

const RELATIVE_UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ['year', 31536000],
  ['month', 2592000],
  ['week', 604800],
  ['day', 86400],
  ['hour', 3600],
  ['minute', 60],
];

export function relativeTime(dt: string, locale: string = activeLocale()): string {
  const ts = parseTimestamp(dt);
  if (Number.isNaN(ts)) return dt;
  const diff = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'short' });
  for (const [unit, seconds] of RELATIVE_UNITS) {
    if (diff >= seconds) return rtf.format(-Math.floor(diff / seconds), unit);
  }
  return rtf.format(0, 'second');
}

export function formatAbsoluteDate(dt: string, locale: string = activeLocale()): string {
  const ts = parseTimestamp(dt);
  if (Number.isNaN(ts)) return dt;
  return new Intl.DateTimeFormat(locale, {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(new Date(ts));
}

export function formatChapter(num: number): string {
  return String(num);
}

// Abbreviated forms that stay grammatical for any count.
const CHAPTER_COUNT: Record<string, string> = {
  en: '{n} ch.',
  fr: '{n} ch.',
  es: '{n} cap.',
  de: '{n} Kap.',
  ja: '{n}話',
  ko: '{n}화',
  zh: '{n}话',
  pt: '{n} cap.',
  it: '{n} cap.',
  ar: 'الفصول: {n}',
  ru: '{n} гл.',
  id: '{n} bab',
  vi: '{n} chương',
  tr: '{n} bölüm',
  pl: '{n} rozdz.',
};

export function chapterCountLabel(count: number, locale: string = activeLocale()): string {
  return (CHAPTER_COUNT[locale] ?? CHAPTER_COUNT.en).replace('{n}', String(count));
}
