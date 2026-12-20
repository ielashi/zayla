# Published to ghcr.io/ielashi/zayla for amd64 and arm64; see
# .github/workflows/image.yml and "Install with Docker" in the README.

# The Rust binary, with the frontend `bun build` makes embedded in it (ADR 0005).
FROM rust:1.100-bookworm AS build
COPY --from=oven/bun:1.3.11 /usr/local/bin/bun /usr/local/bin/bun
WORKDIR /app
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY index.html frontend.ts tsconfig.json ./
COPY styles ./styles
COPY public ./public
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked -p zayla-cli \
    && cp target/release/zayla /usr/local/bin/zayla

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source=https://github.com/ielashi/zayla \
      org.opencontainers.image.description="A personal archive for your documents" \
      org.opencontainers.image.licenses=AGPL-3.0-only
# pdftoppm / pdftotext, which draw PDFs' thumbnails and pages.
RUN apt-get update \
    && apt-get install -y --no-install-recommends poppler-utils \
    && rm -rf /var/lib/apt/lists/*
# uid 1000, as the image has always run, so an existing Library stays writable.
RUN groupadd --gid 1000 zayla \
    && useradd --uid 1000 --gid 1000 --no-create-home --shell /usr/sbin/nologin zayla \
    && mkdir -p /data && chown zayla:zayla /data
COPY --from=build /usr/local/bin/zayla /usr/local/bin/zayla
ENV LIBRARY_DIR=/data PORT=3000
USER zayla
EXPOSE 3000
# Healthy when GET / answers 2xx. Bash's /dev/tcp, so the image needs no curl.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s \
  CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/$PORT && printf 'GET / HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n' >&3 && head -n 1 <&3 | grep -q ' 2[0-9][0-9] '"]
CMD ["zayla", "serve"]
