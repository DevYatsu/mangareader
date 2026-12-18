# MangaRead

A fast, self-hosted manga & webtoon reader for you and the people you share it with. Scrapes chapters from multiple sources, merges duplicate titles into one series, and serves a customizable Astro + Rust reading experience backed by a single SQLite file.

## Screenshots

| Home | Browse |
|---|---|
| ![Home](screenshots/home.jpg) | ![Browse](screenshots/series.jpg) |

| Series | Reader |
|---|---|
| ![Series](screenshots/series-details.jpg) | ![Reader](screenshots/chapter.jpg) |

## Quick Start (Docker)

```bash
curl -O https://raw.githubusercontent.com/DevYatsu/mangareader/master/compose.yaml
docker compose up -d
docker compose logs backend | grep "First-time setup"
```

1. Open `http://localhost:4321/setup` and paste the one-time token from the logs to create your admin account.
2. Customize your site name, colors, legal pages, and email ([Resend](https://resend.com)) in `/admin`.

> Serving over the internet? Put it behind HTTPS and set `MANGAREAD_BASE_URL` and `MANGAREAD_COOKIE_SECURE=1` in `compose.yaml`.

## Highlights

- **Smooth reader** — Strip, single-page, and double-spread modes, RTL/LTR, reload position restore, keyboard shortcuts, and cached image proxy.
- **Multi-source catalog** — Merges titles across `demonicscans.org` and `manhuaplus.top` with background chapter sync.
- **Accounts & sync** — Reading progress, shelves, bookmarks, comments, and OAuth (Google, GitHub, Discord).
- **Customizable & multilingual** — Live branding/theme tokens, Markdown Terms/Privacy pages, and 15 UI languages (`en`, `fr`, `es`, `de`, `ja`, `ko`, `zh`, `pt`, `it`, `ar`, `ru`, `id`, `vi`, `tr`, `pl`).
- **Admin console** — Cover uploads, visual series merging, source health, cache caps, user roles, and moderation queue.

## Local Development

Requires Rust 1.88+, Bun (or Node 20+), and Chrome/ChromeDriver.

```bash
cd backend && cargo run            # Rust API on http://localhost:3000
cd frontend && bun install && bun run dev   # Astro UI on http://localhost:4321
cd backend && cargo test --workspace
```

All environment variables and defaults are documented in [`.env.example`](.env.example).

## Layout

- `backend/` — Rust/Axum JSON API, SQLite (`mangaread-core/`), and scrapers (`scraper/`)
- `frontend/` — Astro 5 + Tailwind v4 SSR app

## License

Training project — use freely.
