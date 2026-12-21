# syntax=docker/dockerfile:1

# ---- Build ---------------------------------------------------------------
FROM rust:1-bookworm AS build
# aws-lc-sys (TLS for the PoE2 Scout client) may build its C code with cmake.
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
# Templates and migrations are compiled into the binary. Cache mounts keep
# downloaded crates and build output between builds.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin poe-queue \
 && cp target/release/poe-queue /poe-queue \
 && mkdir /data

# ---- Run -----------------------------------------------------------------
# glibc, CA certificates and a non-root user, nothing else.
FROM gcr.io/distroless/cc-debian12:nonroot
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
