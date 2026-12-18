# Monsterpatch PvP: build the Rust server, then ship it with the web client and game data.
FROM rust:1-slim-bookworm AS build
WORKDIR /app
# native-tls uses OpenSSL on Linux (database + email HTTPS calls)
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends libssl3 ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --no-create-home mppvp
WORKDIR /app
COPY --from=build /app/target/release/mppvp /app/mppvp
COPY web ./web
COPY --chown=mppvp data ./data
ENV PORT=8080
EXPOSE 8080
# run as an unprivileged user, not root
USER mppvp
CMD ["/app/mppvp"]
