# What Anneal needs: see proofs/docker.sh.
FROM ubuntu:26.04
RUN apt-get update -q \
 && apt-get install -qy --no-install-recommends ca-certificates curl git gcc g++ libc6-dev make pkg-config libssl-dev rustup bubblewrap xz-utils zstd \
 && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup
RUN rustup toolchain install stable --profile minimal --no-self-update && rustup default stable && chmod -R a+rwX /opt/rustup
