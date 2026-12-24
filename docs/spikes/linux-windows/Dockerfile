FROM public.ecr.aws/docker/library/fedora:45
RUN dnf install -y --setopt=install_weak_deps=False wayland-utils weston mutter kwin sway foot \
    dbus-daemon xorg-x11-server-Xwayland mesa-dri-drivers wtype grim gnome-text-editor \
    util-linux lz4 zstd python3 adwaita-icon-theme dejavu-sans-mono-fonts firefox && \
    dnf clean all && echo 'u:x:1000:1000:u:/tmp:/bin/bash' >> /etc/passwd
