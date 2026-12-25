FROM oven/bun:1-alpine AS frontend-builder

WORKDIR /app/admin-ui
COPY admin-ui/package.json admin-ui/bun.lock* ./
RUN bun install --frozen-lockfile --ignore-scripts
COPY admin-ui ./
RUN bun run build

FROM rust:1.92-alpine AS builder

RUN apk add --no-cache musl-dev perl make

WORKDIR /app
COPY Cargo.toml Cargo.lock* ./

# 先用空的 main.rs 把依赖全部编译好。这一层只在 Cargo.toml 或 Cargo.lock 变化时才会重建，
# 只改 src 的话可以直接命中缓存。
# 最后要删掉 kiro-rs 自己的编译产物和 fingerprint，否则下面复制进来的真实 src 可能被 cargo 误判为已经是最新的。
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --no-default-features \
    && rm -rf src target/release/kiro-rs target/release/deps/kiro_rs-* target/release/.fingerprint/kiro-rs-*

COPY src ./src
COPY --from=frontend-builder /app/admin-ui/dist /app/admin-ui/dist

RUN cargo build --release --no-default-features

FROM alpine:3.21

RUN apk add --no-cache ca-certificates

WORKDIR /app
COPY --from=builder /app/target/release/kiro-rs /app/kiro-rs

VOLUME ["/app/config"]

EXPOSE 8990

CMD ["./kiro-rs", "-c", "/app/config/config.json", "--credentials", "/app/config/credentials.json"]
