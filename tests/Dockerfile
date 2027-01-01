# All that the unit tests, tests/test386.sh, tests/programs.sh and tests/bench/history.py need, on arm64 and on x86-64. CI runs them in here; tests/docker.sh does so anywhere.
FROM rust:1-slim-trixie
ARG TARGETARCH
# The compiler for x86-64 comes with the libraries of tests/programs.sh, which is for arm64 only.
RUN apt-get update -q \
 && apt-get install -qy --no-install-recommends ca-certificates curl nasm python3 $([ "$TARGETARCH" = arm64 ] && echo gcc-x86-64-linux-gnu libc6-dev-amd64-cross gcc-i686-linux-gnu libc6-dev-i386-cross || echo gcc-aarch64-linux-gnu libc6-dev-arm64-cross) \
 && rm -rf /var/lib/apt/lists/*
# Not `target`: that is for the compiler and the libc of the computer itself.
ENV CARGO_TARGET_DIR=/sphyrna/target/docker CARGO_HOME=/sphyrna/target/docker/cargo SPHYRNA=/sphyrna/target/docker/release/sphyrna
WORKDIR /sphyrna
