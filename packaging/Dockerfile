# What packages are made with and in. packaging/docker.sh runs commands in `tools`, packaging/build.sh and build-gui.sh compile in the other two.
# So the computer itself needs Docker only.
ARG MACHINE=x86_64
FROM ubuntu:26.04 AS tools
# The newest Rust for all three, binutils, a compiler for x86-64 and cpio for packaging/test.sh, and what makes the repositories of the website.
RUN apt-get update -q \
 && apt-get install -qy --no-install-recommends ca-certificates curl rustup binutils gcc libc6-dev cpio gpg gpg-agent apt-utils createrepo-c rpm gcc-x86-64-linux-gnu \
    $([ "$(uname -m)" = x86_64 ] || echo libc6-dev-amd64-cross) \
 && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup
# Its programs run with every glibc since 2.17, those of Ubuntu's rustup do not.
RUN rustup toolchain install stable --profile minimal --no-self-update && mv /opt/rustup/toolchains/stable-* /opt/rust
ENV NFPM=2.49.2
RUN file=nfpm_${NFPM}_Linux_$(uname -m | sed s/aarch64/arm64/).tar.gz base=https://github.com/goreleaser/nfpm/releases/download/v$NFPM && cd /tmp \
 && curl -fsSL --retry 5 -O "$base/$file" -O "$base/checksums.txt" && sha256sum --ignore-missing --strict -c checksums.txt \
 && tar xzf "$file" -C /usr/local/bin nfpm && rm "$file" checksums.txt

# glibc 2.28 of 2018, so that the program also runs on older distributions.
FROM quay.io/pypa/manylinux_2_28_${MACHINE} AS glibc
COPY --from=tools /opt/rust /opt/rust
ENV PATH=/opt/rust/bin:$PATH

# The same for the window program, which needs glibc 2.35 of 2022.
FROM ubuntu:22.04 AS gui
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates gcc g++ libc6-dev pkg-config cmake \
    libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libwayland-dev libx11-dev libfontconfig-dev libfreetype-dev && rm -rf /var/lib/apt/lists/*
COPY --from=tools /opt/rust /opt/rust
ENV PATH=/opt/rust/bin:$PATH
