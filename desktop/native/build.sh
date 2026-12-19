#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
cd "$(dirname "$0")"
mkdir -p ../dist-native
flags=$(pkg-config --cflags --libs gio-unix-2.0 gdk-pixbuf-2.0 libpipewire-0.3 libvncserver libvncclient)
cc -std=gnu11 -Wall -Werror=implicit-function-declaration -O2 -pthread \
  wayland.c portal.c channel.c control.c client.c $flags -o ../dist-native/galaris-wayland
cp /usr/share/common-licenses/GPL-2 ../dist-native/COPYING
