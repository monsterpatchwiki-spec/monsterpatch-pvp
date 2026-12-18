# Monsterpatch PvP: build the Rust server, then ship it with the web client and game data.
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
WORKDIR /app
COPY --from=build /app/target/release/mppvp /app/mppvp
COPY web ./web
COPY data ./data
ENV PORT=8080
EXPOSE 8080
CMD ["/app/mppvp"]
