# MangaRead Frontend (Astro + Tailwind CSS v4)

Standalone SSR frontend for MangaRead. Completely decoupled from the Rust backend and built to be forked and rebranded in minutes.

## Quick Start

```bash
cp .env.example .env
bun install
bun run dev
```

Make sure the Rust backend is running (default `http://127.0.0.1:3000`).

## Customize Your Brand

Everything is controlled from [src/config/site.ts](./src/config/site.ts) or environment variables in `.env`:

1. **Name & Logo**: Set `PUBLIC_SITE_NAME`, `PUBLIC_SITE_TAGLINE`, and `PUBLIC_SITE_LOGO` (drop your SVG/PNG into `public/`).
2. **Colors & Presets**:
   - Pick a built-in preset via `PUBLIC_THEME_PRESET`: `crimson`, `amber`, `emerald`, `cobalt`, `violet`, or `monochrome`.
   - Or supply any exact hex via `PUBLIC_SITE_ACCENT` and `PUBLIC_SITE_BG`. Hover tints, soft fills, borders, elevated surfaces, and WCAG-safe button text contrast are computed automatically.
   - If left unset, the frontend automatically inherits the accent and background configured in the Rust backend's Admin Branding settings.
3. **Navigation & Features**: Edit `navLinks`, `footerLinks`, and `features` (`searchShortcut`, `comments`) in `src/config/site.ts`.

## Production Build

```bash
bun run build
API_URL=http://127.0.0.1:3000 node ./dist/server/entry.mjs
```
