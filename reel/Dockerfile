# Reel: single-binary Rust backend + static PWA.
# Build context is the reel/ directory.

FROM rust:1.89-bookworm AS build
WORKDIR /src
COPY backend/Cargo.toml backend/Cargo.lock ./
COPY backend/src ./src
RUN cargo build --release --locked

FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1000 reel \
    && useradd -u 1000 -g reel -m -s /usr/sbin/nologin reel \
    && mkdir -p /app/frontend /app/fixtures /data \
    && chown -R root:root /app \
    && chown reel:reel /data \
    && chmod 0755 /app /app/frontend /app/fixtures \
    && chmod 0700 /data

WORKDIR /app
COPY --from=build --chown=root:root /src/target/release/x-to-watch-pass2 /app/reel
COPY --chown=root:root frontend/ /app/frontend/
COPY --chown=root:root sample-seed.json /app/fixtures/sample-seed.json
RUN chmod 0755 /app/reel \
    && chmod -R a+rX /app/frontend /app/fixtures

USER reel
ENV PORT=8790 \
    BIND=0.0.0.0 \
    DB_PATH=/data/reel.sqlite \
    STATIC_DIR=/app/frontend \
    SYNC_PROVIDER=fixture \
    FIXTURE_PATH=/app/fixtures/sample-seed.json \
    SEED_PATH=/data/to-watch.live.json \
    SEED_ON_START=1 \
    PLEX_ARCHIVER=off
VOLUME ["/data"]
EXPOSE 8790
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
  CMD curl -fsS http://127.0.0.1:8790/api/health || exit 1
ENTRYPOINT ["/app/reel"]
