# Builds the Linux installers. Ubuntu 22.04 on purpose: a program built here runs
# on it and anything newer, but not the other way round.
FROM ubuntu:22.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl desktop-file-utils file libayatana-appindicator3-dev libgtk-3-dev \
    librsvg2-dev libssl-dev libwebkit2gtk-4.1-dev patchelf pkg-config rpm xdg-utils xz-utils \
    dbus-x11 gnome-keyring imagemagick libsecret-tools xauth xdotool xvfb \
  && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL https://nodejs.org/dist/v24.18.0/node-v24.18.0-linux-x64.tar.xz | tar -xJ -C /usr/local --strip-components=1
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy --default-toolchain 1.97.1
# AppImage tools are AppImages themselves, and containers have no FUSE to mount them.
ENV PATH=/root/.cargo/bin:$PATH APPIMAGE_EXTRACT_AND_RUN=1
WORKDIR /work
