FROM docker.io/library/rust:1.90.0-bookworm AS build

WORKDIR /source
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY vendor/ vendor/
COPY contracts/ contracts/
RUN cargo build --locked --release --bin thought-khoral-brief-agent

FROM docker.io/library/debian:bookworm-slim
RUN apt-get update \
    && apt-get install --yes --no-install-recommends curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10026 thought-khoral \
    && useradd --no-create-home --uid 10026 --gid 10026 thought-khoral
COPY --from=build /source/target/release/thought-khoral-brief-agent /usr/local/bin/thought-khoral-brief-agent

ENV THOUGHT_KHORAL_BRIEF_AGENT_STATE_DIR=/var/lib/thought-khoral-brief-agent
RUN install -d -o 10026 -g 10026 -m 0700 /var/lib/thought-khoral-brief-agent
USER 10026:10026
HEALTHCHECK CMD curl --fail --silent --show-error \
    --header "Authorization: Bearer ${THOUGHT_KHORAL_BRIEF_AGENT_INBOUND_SECRET}" \
    http://127.0.0.1:9094/healthz
ENTRYPOINT ["/usr/local/bin/thought-khoral-brief-agent"]
