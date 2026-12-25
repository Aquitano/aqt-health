FROM lukemathwalker/cargo-chef:0.1.79-rust-1.100.1-slim-trixie AS chef
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
# Only the dependencies, so this layer stays cached until one of them changes.
COPY --from=planner /app/recipe.json .
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY . .
# Queries are checked against the metadata in .sqlx instead of a database.
ENV SQLX_OFFLINE=true
RUN cargo build --release --locked --bin aqt-health

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=builder /app/target/release/aqt-health /usr/local/bin/aqt-health
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --start-interval=1s --retries=3 \
  CMD ["aqt-health", "healthcheck"]
ENTRYPOINT ["aqt-health"]
CMD ["serve"]
