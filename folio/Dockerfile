# Folio: single-binary Rust backend + static PWA.
# Build context is the folio/ directory.

FROM rust:1.89-bookworm AS build
WORKDIR /src
COPY backend/Cargo.toml backend/Cargo.lock ./
COPY backend/src ./src
RUN cargo build --release --locked

FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1000 folio \
    && useradd -u 1000 -g folio -m -s /usr/sbin/nologin folio \
    && mkdir -p /app/frontend /app/fixtures /data \
    && chown -R root:root /app \
    && chown folio:folio /data \
    && chmod 0755 /app /app/frontend /app/fixtures \
    && chmod 0700 /data

WORKDIR /app
COPY --from=build --chown=root:root /src/target/release/x-to-read-pass3 /app/folio
COPY --chown=root:root frontend/ /app/frontend/
COPY --chown=root:root sample-seed.json /app/fixtures/sample-seed.json
RUN chmod 0755 /app/folio \
    && chmod -R a+rX /app/frontend /app/fixtures

USER folio
ENV PORT=8789 \
    BIND=0.0.0.0 \
    DB_PATH=/data/folio.sqlite \
    STATIC_DIR=/app/frontend \
    SYNC_PROVIDER=fixture \
    FIXTURE_PATH=/app/fixtures/sample-seed.json \
    LIVE_SEED_PATH=/data/to-read-live-seed.json \
    SEED_ON_START=1
VOLUME ["/data"]
EXPOSE 8789
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
  CMD curl -fsS http://127.0.0.1:8789/api/health || exit 1
ENTRYPOINT ["/app/folio"]
