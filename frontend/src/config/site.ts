/**
 * Central site identity & theme configuration.
 *
 * Anyone starting from this template can customize their entire site from
 * this single file (or via environment variables / backend admin settings).
 */

export type ThemePresetName =
  | 'crimson'
  | 'amber'
  | 'emerald'
  | 'cobalt'
  | 'violet'
  | 'monochrome';

export interface ThemePreset {
  accent: string;
  background: string;
}

export const THEME_PRESETS: Record<ThemePresetName, ThemePreset> = {
  crimson: { accent: '#f43f5e', background: '#09090b' },
  amber: { accent: '#f59e0b', background: '#11100e' },
  emerald: { accent: '#10b981', background: '#090d0b' },
  cobalt: { accent: '#3b82f6', background: '#090b10' },
  violet: { accent: '#8b5cf6', background: '#0b0910' },
  monochrome: { accent: '#e4e4e7', background: '#09090b' },
};

export interface NavLink {
  key: 'series' | 'library';
  href: string;
  label: string;
}

export interface FooterLink {
  href: string;
  label: string;
}

export interface SiteConfig {
  /** Default brand name (overridden by backend site_title when configured). */
  name: string;
  /** Default tagline / meta description. */
  tagline: string;
  /** Optional custom logo image URL (e.g. "/logo.svg"). Leave null to use the built-in mark. */
  logoUrl: string | null;
  /** Default theme preset when no custom colors are supplied. */
  preset: ThemePresetName;
  /** Explicit color overrides (hex #rrggbb). Leave null to inherit from preset or backend. */
  accentOverride: string | null;
  backgroundOverride: string | null;
  /** Border radius scale: "sharp" | "balanced" | "rounded". */
  radius: 'sharp' | 'balanced' | 'rounded';
  /** Primary navigation links. */
  navLinks: NavLink[];
  /** Footer links. */
  footerLinks: FooterLink[];
  /** Feature flags. */
  features: {
    searchShortcut: boolean;
    comments: boolean;
  };
}

function readEnv(key: string): string | undefined {
  const nodeEnv = (globalThis as { process?: { env?: Record<string, string | undefined> } })
    .process?.env?.[key];
  return nodeEnv || (import.meta.env as Record<string, string | undefined>)[key];
}

function validHex(value?: string | null): string | null {
  if (!value) return null;
  const trimmed = value.trim();
  return /^#[0-9a-fA-F]{6}$/.test(trimmed) ? trimmed : null;
}

function parsePreset(value?: string): ThemePresetName {
  if (value && value in THEME_PRESETS) {
    return value as ThemePresetName;
  }
  return 'crimson';
}

export const siteConfig: SiteConfig = {
  name: readEnv('PUBLIC_SITE_NAME') || 'MangaRead',
  tagline: readEnv('PUBLIC_SITE_TAGLINE') || '',
  logoUrl: readEnv('PUBLIC_SITE_LOGO') || null,
  preset: parsePreset(readEnv('PUBLIC_THEME_PRESET')),
  accentOverride: validHex(readEnv('PUBLIC_SITE_ACCENT')),
  backgroundOverride: validHex(readEnv('PUBLIC_SITE_BG')),
  radius: (readEnv('PUBLIC_THEME_RADIUS') as SiteConfig['radius']) || 'balanced',
  navLinks: [
    { key: 'series', href: '/series', label: 'Browse' },
    { key: 'library', href: '/library', label: 'Library' },
  ],
  footerLinks: [
    { href: '/', label: 'Home' },
    { href: '/series', label: 'Browse' },
    { href: '/library', label: 'Library' },
    { href: '/terms', label: 'Terms' },
    { href: '/privacy', label: 'Privacy' },
  ],
  features: {
    searchShortcut: true,
    comments: true,
  },
};

export interface ResolvedTheme {
  accent: string;
  accentForeground: string;
  background: string;
  radiusBase: string;
}

/**
 * WCAG 2.x relative luminance for a #rrggbb color.
 */
function relativeLuminance(hex: string): number {
  const clean = hex.replace('#', '');
  const channel = (start: number) => {
    const c = parseInt(clean.slice(start, start + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4);
}

/**
 * WCAG 2.x contrast ratio (1:1 – 21:1) between two relative luminances.
 */
function contrastRatio(l1: number, l2: number): number {
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

/**
 * Pick the foreground (#ffffff or #09090b) with the higher true WCAG
 * contrast ratio against any hex accent, so accent buttons pass WCAG AA.
 */
export function contrastForeground(hex: string): string {
  const clean = hex.replace('#', '');
  if (clean.length !== 6) return '#ffffff';
  const accentLum = relativeLuminance(hex);
  const whiteContrast = contrastRatio(accentLum, 1);
  const darkContrast = contrastRatio(accentLum, relativeLuminance('#09090b'));
  return whiteContrast >= darkContrast ? '#ffffff' : '#09090b';
}

/**
 * Resolve final theme tokens:
 * Priority: explicit frontend env override > backend admin branding > preset default.
 */
export function resolveTheme(backendAccent?: string | null, backendBg?: string | null): ResolvedTheme {
  const preset = THEME_PRESETS[siteConfig.preset];
  const accent = siteConfig.accentOverride || validHex(backendAccent) || preset.accent;
  const background = siteConfig.backgroundOverride || validHex(backendBg) || preset.background;
  const radiusBase =
    siteConfig.radius === 'sharp'
      ? '0.375rem'
      : siteConfig.radius === 'rounded'
        ? '1rem'
        : '0.75rem';

  return {
    accent,
    accentForeground: contrastForeground(accent),
    background,
    radiusBase,
  };
}

export function themeStyleAttr(theme: ResolvedTheme): string {
  return [
    `--brand-accent:${theme.accent}`,
    `--brand-accent-fg:${theme.accentForeground}`,
    `--brand-bg:${theme.background}`,
    `--brand-radius:${theme.radiusBase}`,
  ].join(';');
}
