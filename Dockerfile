FROM rust:1-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p rallylog-server

FROM ubuntu:24.04

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    ffmpeg \
    mesa-va-drivers \
    vainfo \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --system --no-create-home --user-group rallylog \
    && mkdir -p /data \
    && chown rallylog:rallylog /data

COPY --from=builder /app/target/release/rallylog /usr/local/bin/rallylog

ENV RALLYLOG_DATA_DIR=/data

EXPOSE 8080

USER rallylog

ENTRYPOINT ["/usr/local/bin/rallylog"]
