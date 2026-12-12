FROM node:22-slim AS web-builder
WORKDIR /web-admin
RUN corepack enable
COPY web-admin/package.json web-admin/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY web-admin/ ./
RUN pnpm build

FROM rust:bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY migrations/ migrations/
RUN cargo build --locked --release -p kfr-server --bin kfrs

FROM debian:bookworm-slim AS base
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 10001 kfrs && \
    useradd --uid 10001 --gid kfrs --home-dir /var/lib/kfrs --no-create-home kfrs && \
    install -d -m 0700 -o kfrs -g kfrs /var/lib/kfrs
WORKDIR /opt/kfrs
ENV KFR_HIDE_INITIAL_PASSWORD=true
USER 10001:10001
EXPOSE 21114/tcp 21115/tcp 21116/tcp 21116/udp 21117/tcp 21118/udp
VOLUME ["/var/lib/kfrs"]
ENTRYPOINT ["kfrs", "serve", "--data-dir", "/var/lib/kfrs"]

FROM base AS release-runtime
COPY kfrs /usr/local/bin/kfrs
COPY web-admin/dist ./web-admin/dist

FROM base AS ci-multiarch
ARG TARGETARCH
COPY bin/${TARGETARCH}/kfrs /usr/local/bin/kfrs
COPY web-admin/dist ./web-admin/dist

FROM base AS runtime
COPY --from=builder /src/target/release/kfrs /usr/local/bin/kfrs
COPY --from=web-builder /web-admin/dist ./web-admin/dist
