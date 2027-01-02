FROM ubuntu:26.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl gcc g++ libc6-dev pkg-config cmake rustup \
 libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libwayland-dev libx11-dev libx11-xcb1 libxcursor1 libxrandr2 libxi6 \
 libfontconfig-dev libfreetype-dev libvulkan1 mesa-vulkan-drivers libegl1 libgl1 libgl1-mesa-dri \
 xvfb x11-utils x11-apps xdotool imagemagick xfwm4 dbus fontconfig fonts-dejavu-core fonts-noto-core procps python3 git \
 && rm -rf /var/lib/apt/lists/*
# Where xfwm4 keeps its settings; it does not start without.
RUN apt-get update && apt-get install -y --no-install-recommends xfconf dbus-daemon && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup
RUN rustup toolchain install stable --profile minimal --no-self-update && rustup default stable && chmod -R a+rwX /opt/rustup
