# Builds hideCore's packages for Linux (scripts/package-linux.sh). Debian 12 is
# the oldest system they are for.
FROM debian:12-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential ca-certificates curl erofs-utils git pkg-config rpm squashfs-tools \
      libfontconfig-dev libfreetype-dev libwayland-dev libx11-xcb-dev libxcb1-dev \
      libxkbcommon-dev libxkbcommon-x11-dev \
 && rm -rf /var/lib/apt/lists/*
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --component rustfmt --component clippy \
      --target "$(uname -m)-unknown-linux-musl"
ENV PATH=/root/.cargo/bin:$PATH
