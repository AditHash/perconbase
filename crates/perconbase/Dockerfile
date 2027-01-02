# The remote MCP server pilot. Its database lives inside the container and is lost with it.
FROM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN useradd --system --create-home --uid 10001 perconbase
COPY --from=build /src/target/release/perconbase /usr/local/bin/perconbase
USER perconbase
ENV PORT=8080
CMD ["sh", "-c", "exec perconbase --data-dir /tmp/perconbase serve-http --bind \"0.0.0.0:$PORT\""]
