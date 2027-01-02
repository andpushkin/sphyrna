# All that is needed to build sphyrna for Linux and for Windows, and to test it: see dev/run.sh. Nothing has to be installed on the computer itself but Docker.
FROM ubuntu:26.04
# Compilers for x86-64, arm64 and Windows, what the tests need, and tools for images of disks and for packages.
RUN apt-get update -q \
 && apt-get install -qy --no-install-recommends ca-certificates curl git gcc libc6-dev nasm python3 rustup \
    gcc-aarch64-linux-gnu libc6-dev-arm64-cross gcc-mingw-w64-x86-64 busybox-static cpio file qemu-utils xz-utils zip unzip \
 && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup
RUN rustup toolchain install stable --profile minimal --component clippy --target x86_64-pc-windows-gnu --no-self-update && rustup default stable && chmod -R a+rwX /opt/rustup
