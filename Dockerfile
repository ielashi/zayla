# Published to ghcr.io/ielashi/zayla for amd64 and arm64; see
# .github/workflows/image.yml and "Install with Docker" in the README.

# Where the binary comes from: `build` compiles it here, so that a plain
# `docker build .` works; `prebuilt` takes dist/<amd64|arm64>/zayla, which is
# how CI builds the published image.
ARG BINARY=build

# Bun, to build the frontend in the build stage below. Pinned to the machine's
# own platform like that stage: a bare `COPY --from=oven/bun` would take the
# image's platform's binary, which can't run there (`Exec format error`).
FROM --platform=$BUILDPLATFORM oven/bun:1.3.11 AS bun

# The Rust binary, with the frontend `bun build` makes and MuPDF built in
# (ADR 0005), linked statically against musl. It is built on the machine's own
# platform and cross-compiled for the image's with Zig, which is much faster
# than building under emulation.
FROM --platform=$BUILDPLATFORM rust:1.100-bookworm AS build
ARG TARGETARCH
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN apt-get update \
    && apt-get install -y --no-install-recommends libclang-dev python3-pip \
    && rm -rf /var/lib/apt/lists/* \
    && pip3 install --no-cache-dir --break-system-packages \
         cargo-zigbuild==0.24.1 ziglang==0.14.1
# The Rust target, and the ELF flavour Zig's linker writes MuPDF's built-in
# fonts in (as the host's `ld` would only for its own platform).
RUN case "$TARGETARCH" in \
      amd64) echo x86_64-unknown-linux-musl elf_x86_64 ;; \
      arm64) echo aarch64-unknown-linux-musl aarch64linux ;; \
      *) echo "no target for $TARGETARCH" >&2; exit 1 ;; \
    esac > /target && rustup target add "$(cut -d' ' -f1 /target)"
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
    read -r target emulation < /target \
    && LD="python3 -m ziglang ld.lld -m $emulation" \
       cargo zigbuild --release --locked -p zayla-cli --target "$target" \
    && cp "target/$target/release/zayla" /usr/local/bin/zayla \
    && mkdir /data

# Artifacts lose their executable bit, hence the chmod.
FROM scratch AS prebuilt
ARG TARGETARCH
COPY --chmod=755 dist/${TARGETARCH}/zayla /usr/local/bin/zayla
# Makes the folder: there is no shell here to run mkdir.
WORKDIR /data

FROM ${BINARY} AS binary

# Nothing but the binary, CA certificates, /tmp and time zones.
FROM gcr.io/distroless/static-debian12
LABEL org.opencontainers.image.source=https://github.com/ielashi/zayla \
      org.opencontainers.image.description="A personal archive for your documents" \
      org.opencontainers.image.licenses=AGPL-3.0-only
COPY --from=binary /usr/local/bin/zayla /usr/local/bin/zayla
# uid 1000, as the image has always run, so an existing Library stays writable.
COPY --from=binary --chown=1000:1000 /data /data
ENV LIBRARY_DIR=/data PORT=3000
USER 1000:1000
EXPOSE 3000
# Healthy when GET / answers 2xx, asked by the binary itself: the image has
# no shell or curl.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s \
  CMD ["zayla", "healthcheck"]
CMD ["zayla", "serve"]
