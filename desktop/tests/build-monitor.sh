#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
mkdir -p "$(dirname "$1")"
flags=$(pkg-config --cflags --libs gdk-pixbuf-2.0 libvncserver libvncclient)
cc -std=gnu11 -Wall -O2 -pthread tests/monitor.c native/channel.c native/control.c native/client.c \
  $flags -o "$1"
