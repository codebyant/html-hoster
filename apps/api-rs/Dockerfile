# syntax=docker/dockerfile:1

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src

# Build the dependencies alone first, so that editing src/ does not rebuild them.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
  && echo 'fn main() {}' > src/main.rs \
  && touch src/lib.rs \
  && cargo build --release --locked \
  && rm -r src

COPY src ./src
# Newer than the placeholder build, so cargo sees the real sources as changed.
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

# Static binary + CA certificates. No shell, no package manager.
FROM gcr.io/distroless/static-debian12
COPY --from=build /src/target/release/html-hoster /html-hoster
COPY public /public
ENV LOCAL_STORAGE_DIR=/data PORT=3000
EXPOSE 3000
ENTRYPOINT ["/html-hoster"]
