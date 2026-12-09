FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin fivem-origin \
 && mkdir -p /var/cache/fivem-origin /etc/fivem-origin \
 && chown fivem-origin:fivem-origin /var/cache/fivem-origin
COPY --from=build /src/target/release/fivem-origin /usr/local/bin/fivem-origin
COPY config.docker.toml /etc/fivem-origin/config.toml
ENV FIVEM_ORIGIN_CONFIG=/etc/fivem-origin/config.toml \
    RUST_LOG=info
USER fivem-origin
VOLUME /var/cache/fivem-origin
EXPOSE 8880 9090
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/fivem-origin", "healthcheck", "http://127.0.0.1:8880/healthz"]
ENTRYPOINT ["/usr/local/bin/fivem-origin"]
