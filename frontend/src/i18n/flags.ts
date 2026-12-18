import type { Locale } from './index';

/**
 * Inline SVG flag backgrounds for the language cards on /settings.
 * Each flag uses a 60x40 viewBox and slices to fill its container,
 * so no external assets or emoji font support are required.
 */

// 5-pointed star centered on (0,0) with outer radius 1.
const STAR_PATH =
  'M 0 -1 L 0.2245 -0.309 L 0.9511 -0.309 L 0.3633 0.118 L 0.5878 0.809 L 0 0.382 L -0.5878 0.809 L -0.3633 0.118 L -0.9511 -0.309 L -0.2245 -0.309 Z';

function star(cx: number, cy: number, r: number, fill: string, rotate = 0): string {
  const rotation = rotate ? ` rotate(${rotate})` : '';
  return `<path d="${STAR_PATH}" fill="${fill}" transform="translate(${cx} ${cy}) scale(${r})${rotation}"/>`;
}

/** Three bars, top to bottom; true = solid (yang), false = broken (yin). */
function trigram(cx: number, cy: number, rotate: number, bars: boolean[]): string {
  const parts = bars
    .map((solid, i) => {
      const y = i * 3.2 - 4;
      if (solid) {
        return `<rect x="-4.5" y="${y}" width="9" height="1.6"/>`;
      }
      return `<rect x="-4.5" y="${y}" width="3.7" height="1.6"/><rect x="0.8" y="${y}" width="3.7" height="1.6"/>`;
    })
    .join('');
  return `<g transform="translate(${cx} ${cy}) rotate(${rotate})" fill="#111111">${parts}</g>`;
}

function flag(inner: string): string {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 60 40" width="100%" height="100%" preserveAspectRatio="xMidYMid slice" aria-hidden="true" focusable="false">${inner}</svg>`;
}

export const FLAG_SVGS: Record<Locale, string> = {
  // UK Union Jack (simplified, centered red diagonals)
  en: flag(`
    <rect width="60" height="40" fill="#012169"/>
    <path d="M0 0L60 40M60 0L0 40" stroke="#FFFFFF" stroke-width="8"/>
    <path d="M0 0L60 40M60 0L0 40" stroke="#C8102E" stroke-width="4"/>
    <path d="M30 0V40M0 20H60" stroke="#FFFFFF" stroke-width="13"/>
    <path d="M30 0V40M0 20H60" stroke="#C8102E" stroke-width="7"/>
  `),
  fr: flag(`
    <rect width="20" height="40" fill="#0055A4"/>
    <rect x="20" width="20" height="40" fill="#FFFFFF"/>
    <rect x="40" width="20" height="40" fill="#EF4135"/>
  `),
  es: flag(`
    <rect width="60" height="40" fill="#AA151B"/>
    <rect y="10" width="60" height="20" fill="#F1BF00"/>
  `),
  de: flag(`
    <rect width="60" height="13.34" fill="#000000"/>
    <rect y="13.33" width="60" height="13.34" fill="#DD0000"/>
    <rect y="26.67" width="60" height="13.33" fill="#FFCE00"/>
  `),
  ja: flag(`
    <rect width="60" height="40" fill="#FFFFFF"/>
    <circle cx="30" cy="20" r="11" fill="#BC002D"/>
  `),
  ko: flag(`
    <rect width="60" height="40" fill="#FFFFFF"/>
    <circle cx="30" cy="20" r="10" fill="#0047A0"/>
    <path d="M20 20A10 10 0 0 1 40 20A5 5 0 0 0 30 20A5 5 0 0 1 20 20Z" fill="#CD2E3A"/>
    ${trigram(12, 9, -45, [true, true, true])}
    ${trigram(48, 9, 45, [false, true, false])}
    ${trigram(12, 31, 45, [true, false, true])}
    ${trigram(48, 31, -45, [false, false, false])}
  `),
  zh: flag(`
    <rect width="60" height="40" fill="#DE2910"/>
    ${star(15, 12, 7, '#FFDE00')}
    ${star(28, 4, 2.6, '#FFDE00')}
    ${star(34, 10, 2.6, '#FFDE00')}
    ${star(34, 18, 2.6, '#FFDE00')}
    ${star(28, 24, 2.6, '#FFDE00')}
  `),
  pt: flag(`
    <rect width="24" height="40" fill="#046A38"/>
    <rect x="24" width="36" height="40" fill="#DA291C"/>
    <circle cx="24" cy="20" r="7" fill="#FFE900"/>
    <circle cx="24" cy="20" r="3" fill="#DA291C"/>
  `),
  it: flag(`
    <rect width="20" height="40" fill="#009246"/>
    <rect x="20" width="20" height="40" fill="#FFFFFF"/>
    <rect x="40" width="20" height="40" fill="#CE2B37"/>
  `),
  // Pan-Arab flag (clean alternative to Saudi Arabia's calligraphy)
  ar: flag(`
    <rect width="60" height="13.34" fill="#000000"/>
    <rect y="13.33" width="60" height="13.34" fill="#FFFFFF"/>
    <rect y="26.67" width="60" height="13.33" fill="#007A3D"/>
    <polygon points="0,0 26,20 0,40" fill="#CE1126"/>
  `),
  ru: flag(`
    <rect width="60" height="13.34" fill="#FFFFFF"/>
    <rect y="13.33" width="60" height="13.34" fill="#0039A6"/>
    <rect y="26.67" width="60" height="13.33" fill="#D52B1E"/>
  `),
  id: flag(`
    <rect width="60" height="20" fill="#E70011"/>
    <rect y="20" width="60" height="20" fill="#FFFFFF"/>
  `),
  vi: flag(`
    <rect width="60" height="40" fill="#DA251D"/>
    ${star(30, 20, 9, '#FFFF00')}
  `),
  tr: flag(`
    <rect width="60" height="40" fill="#E30A17"/>
    <circle cx="25" cy="20" r="9" fill="#FFFFFF"/>
    <circle cx="29" cy="20" r="7.2" fill="#E30A17"/>
    ${star(39, 20, 4.5, '#FFFFFF', 90)}
  `),
  pl: flag(`
    <rect width="60" height="20" fill="#FFFFFF"/>
    <rect y="20" width="60" height="20" fill="#DC0143"/>
  `),
};
