# syntax=docker/dockerfile:1
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/ghost-proxy /ghost-proxy

# Static musl binary: nothing else needed at runtime.
FROM scratch
COPY --from=build /ghost-proxy /ghost-proxy
USER 65534:65534
EXPOSE 8080 1080
ENTRYPOINT ["/ghost-proxy"]
CMD ["-L", ":8080"]
