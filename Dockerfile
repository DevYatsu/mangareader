# syntax=docker/dockerfile:1

# ── Stage 1: Dependency fetch ──
FROM rust:1-slim-bookworm AS fetch
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY mangaread-core/Cargo.toml mangaread-core/
COPY scraper/Cargo.toml scraper/
COPY website/Cargo.toml website/
RUN mkdir -p mangaread-core/src scraper/src website/src && \
    echo "fn main() {}" > mangaread-core/src/lib.rs && \
    echo "fn main() {}" > scraper/src/lib.rs && \
    echo "fn main() {}" > website/src/main.rs && \
    cargo fetch --locked && \
    rm -rf mangaread-core/src scraper/src website/src

# ── Stage 2: Builder ──
FROM rust:1-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev binutils \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
ENV CARGO_PROFILE_RELEASE_STRIP=true \
    CARGO_INCREMENTAL=0 \
    CARGO_NET_RETRY=10
COPY --from=fetch /usr/local/cargo/registry /usr/local/cargo/registry
COPY Cargo.toml Cargo.lock ./
COPY mangaread-core/ mangaread-core/
COPY scraper/ scraper/
COPY website/ website/
RUN --mount=type=cache,target=/app/target,sharing=locked \
    cargo build --locked --release -p website && \
    cp /app/target/release/website /app/mangaread-server && \
    strip /app/mangaread-server || true

# ── Stage 3: Runtime ──
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    chromium chromium-driver ca-certificates libssl3 curl \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/* /usr/share/doc/* /usr/share/man/* \
    && groupadd -r mangaread && useradd -r -g mangaread -m -d /app mangaread \
    && mkdir -p /app/data/cache /app/data/cache/covers && chown -R mangaread:mangaread /app/data
WORKDIR /app
COPY --from=builder --chown=mangaread:mangaread /app/mangaread-server ./
USER mangaread
EXPOSE 3000
ENV MANGAREAD_DB=/app/data/mangaread.db \
    MANGAREAD_CACHE_DIR=/app/data/cache \
    CHROMEDRIVER_PATH=/usr/bin/chromedriver \
    CHROMIUM_FLAGS="--no-sandbox --disable-dev-shm-usage --disable-gpu --headless"
HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:3000/health || exit 1
CMD ["/app/mangaread-server"]
