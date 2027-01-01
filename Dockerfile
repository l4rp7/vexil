# Multi-stage build for the Vexil stdio MCP server (zero external Rust crates).
FROM rust:1.85-slim-bookworm AS builder

WORKDIR /usr/src/vexil
COPY Cargo.toml LICENSE README.md ./
COPY crates/ ./crates/
COPY std/ ./std/

RUN cargo build --release --bin vexil

FROM debian:bookworm-slim

RUN useradd --create-home --shell /usr/sbin/nologin vexil
COPY --from=builder /usr/src/vexil/target/release/vexil /usr/local/bin/vexil

USER vexil
WORKDIR /home/vexil

# Speaks MCP JSON-RPC 2.0 over stdio (exposes vexil_find + vexil_exec by default).
ENTRYPOINT ["vexil", "mcp"]
