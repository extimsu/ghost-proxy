# syntax=docker/dockerfile:1
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
# --build-arg CARGO_FLAGS=--no-default-features builds without TLS, SSH, QUIC, KCP, HTTP/2 or YAML (smaller binary).
ARG CARGO_FLAGS=""
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY vendor ./vendor
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked $CARGO_FLAGS && cp target/release/ghost-proxy /ghost-proxy

# Static musl binary: nothing else needed at runtime.
FROM scratch
COPY --from=build /ghost-proxy /ghost-proxy
USER 65534:65534
EXPOSE 8080 1080
ENTRYPOINT ["/ghost-proxy"]
CMD ["-L", ":8080"]
