import { en, type Messages } from './en';
import { fr } from './fr';
import { es } from './es';
import { de } from './de';
import { ja } from './ja';

export type Locale = 'en' | 'fr' | 'es' | 'de' | 'ja';

export const SUPPORTED_LOCALES: { code: Locale; label: string; short: string }[] = [
  { code: 'en', label: 'English', short: 'EN' },
  { code: 'fr', label: 'Français', short: 'FR' },
  { code: 'es', label: 'Español', short: 'ES' },
  { code: 'de', label: 'Deutsch', short: 'DE' },
  { code: 'ja', label: '日本語', short: 'JA' },
];

export const LANG_COOKIE = 'mangaread_lang';

const dictionaries: Record<Locale, Messages> = {
  en,
  fr,
  es,
  de,
  ja,
};

export function normalizeLocale(raw?: string | null): Locale | null {
  if (!raw) return null;
  const code = raw.trim().toLowerCase().slice(0, 2);
  if (code === 'en' || code === 'fr' || code === 'es' || code === 'de' || code === 'ja') {
    return code;
  }
  return null;
}

function cookieLocale(request: Request): Locale | null {
  const cookie = request.headers.get('cookie');
  if (!cookie) return null;
  for (const part of cookie.split(';')) {
    const [k, v] = part.trim().split('=');
    if (k === LANG_COOKIE && v) {
      return normalizeLocale(decodeURIComponent(v));
    }
  }
  return null;
}

function acceptLanguageLocale(request: Request): Locale | null {
  const header = request.headers.get('accept-language');
  if (!header) return null;
  for (const part of header.split(',')) {
    const lang = part.split(';')[0]?.trim();
    const matched = normalizeLocale(lang);
    if (matched) return matched;
  }
  return null;
}

/**
 * Resolve active UI locale:
 * 1. Explicit `mangaread_lang` cookie (set by navbar language switcher)
 * 2. Logged-in user's saved profile locale
 * 3. Browser `Accept-Language` header
 * 4. Fallback `en`
 */
export function resolveLocale(request: Request, userLocale?: string | null): Locale {
  return (
    cookieLocale(request) ||
    normalizeLocale(userLocale) ||
    acceptLanguageLocale(request) ||
    'en'
  );
}

export function getMessages(locale: Locale): Messages {
  return dictionaries[locale] ?? en;
}

export type { Messages };
