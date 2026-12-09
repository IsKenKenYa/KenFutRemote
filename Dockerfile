FROM rust:1.88-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY .cargo/ .cargo/
COPY crates/ crates/
COPY config/ config/
COPY migrations/ migrations/
COPY web-admin/ web-admin/
RUN cargo build --release -p kfr-server --bin kfrs && strip target/release/kfrs

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --user-group --home-dir /var/lib/kfrs --shell /usr/sbin/nologin kfrs \
    && install -d -m 0750 -o kfrs -g kfrs /var/lib/kfrs
COPY --from=build /build/target/release/kfrs /usr/local/bin/kfrs
COPY --chmod=0755 deploy/kfrs-entrypoint.sh /usr/local/bin/kfrs-entrypoint
USER kfrs:kfrs
EXPOSE 4432/tcp 4433/udp 8443/tcp
VOLUME ["/var/lib/kfrs"]
# docker compose exec kfrs kfrs --show-access-info --tls-auto --data-dir /var/lib/kfrs --derp-bind 0.0.0.0:8443
ENTRYPOINT ["/usr/local/bin/kfrs-entrypoint"]
CMD ["--mode", "all", "--api-bind", "0.0.0.0:4432", "--relay-bind", "0.0.0.0:4433", "--derp-bind", "0.0.0.0:8443", "--tls-auto", "--data-dir", "/var/lib/kfrs", "--database-url", "sqlite:///var/lib/kfrs/kfrs.db?mode=rwc"]
