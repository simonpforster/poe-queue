# syntax=docker/dockerfile:1

# ---- Dependencies --------------------------------------------------------
FROM rust:1.100.1-bookworm AS deps
# aws-lc-sys (TLS for the PoE2 Scout client) may build its C code with cmake.
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# The toolchain file decides the compiler; the base image only saves a download.
COPY rust-toolchain.toml ./
RUN rustup toolchain install
COPY Cargo.toml Cargo.lock ./
COPY crates/domain/Cargo.toml crates/domain/
COPY crates/application/Cargo.toml crates/application/
COPY crates/adapter/Cargo.toml crates/adapter/
# Stub sources, so this layer only depends on the manifests. target stays in the
# layer because CI's cache keeps layers but not cache mounts. The stubs' own
# output is removed: cargo would otherwise take it for up to date when the real
# sources have older timestamps.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    mkdir crates/domain/src crates/application/src crates/adapter/src \
 && touch crates/domain/src/lib.rs crates/application/src/lib.rs crates/adapter/src/lib.rs \
 && echo 'fn main() {}' > crates/adapter/src/main.rs \
 && cargo build --release --locked --bin poe-queue \
 && cargo clean --release --locked -p poe-queue-domain -p poe-queue-application -p poe-queue-adapter \
 && rm -r crates/*/src

# ---- Build ---------------------------------------------------------------
FROM deps AS build
# Templates, migrations and the icon sprite are compiled into the binary.
COPY crates crates
COPY templates templates
COPY migrations migrations
COPY static static
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked --bin poe-queue \
 && cp target/release/poe-queue /poe-queue \
 && mkdir /data

# ---- Run -----------------------------------------------------------------
# glibc, CA certificates and a non-root user, nothing else.
# Pinned by digest so Dependabot can propose rebuilt images; the tag never changes.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
WORKDIR /app
COPY --from=build /poe-queue /app/poe-queue
COPY static /app/static
# Owned by the nonroot user so a fresh named volume mounted here is writable.
COPY --from=build --chown=nonroot:nonroot /data /app/data
ENV HOST=0.0.0.0 \
    PORT=8080 \
    DATABASE_URL=sqlite:///app/data/poe-queue.db?mode=rwc \
    RUST_LOG=poe_queue=info
EXPOSE 8080
VOLUME ["/app/data"]
ENTRYPOINT ["/app/poe-queue"]
