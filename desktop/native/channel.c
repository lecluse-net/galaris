// SPDX-License-Identifier: GPL-2.0-or-later
#define _GNU_SOURCE
#include "control.h"
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <glib-unix.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/prctl.h>
#include <unistd.h>

static int width, height, output_width, output_height;
static unsigned char *pixels;
static gboolean ready;
static guint deadline;

static void screenshot(bool refreshed) {
    deadline = 0;
    g_autoptr(GdkPixbuf) source = gdk_pixbuf_new_from_data(pixels, GDK_COLORSPACE_RGB,
        TRUE, 8, width, height, width * 4, NULL, NULL);
    g_autoptr(GdkPixbuf) image = gdk_pixbuf_scale_simple(source, output_width, output_height, GDK_INTERP_BILINEAR);
    if (!image) exit(EXIT_FAILURE);
    const char *qualities[] = {"83", "62", "42", "25"};
    for (size_t i = 0; i < G_N_ELEMENTS(qualities); i++) {
        g_autofree char *data = NULL;
        gsize length = 0;
        if (!gdk_pixbuf_save_to_buffer(image, &data, &length, "jpeg", NULL, "quality", qualities[i], NULL))
            exit(EXIT_FAILURE);
        if (length && length <= 375000) {
            g_autofree char *encoded = g_base64_encode((guchar *)data, length);
            printf("frame %d %s\n", refreshed, encoded);
            return;
        }
    }
    exit(EXIT_FAILURE);
}

static gboolean stale(gpointer data) {
    screenshot(false);
    return G_SOURCE_REMOVE;
}

static gboolean command(int fd, GIOCondition condition, gpointer data) {
    static char line[96];
    static size_t offset;
    if (condition & (G_IO_HUP | G_IO_ERR)) exit(EXIT_SUCCESS);
    ssize_t n = read(fd, line + offset, sizeof(line) - offset);
    if (n <= 0) exit(EXIT_SUCCESS);
    offset += n;
    if (!ready || deadline || offset >= sizeof(line)) exit(EXIT_FAILURE);
    if (line[offset - 1] != '\n') return G_SOURCE_CONTINUE;
    line[offset - 1] = 0;
    offset = 0;
    int a, b, c;
    char extra;
    if (sscanf(line, "capture %d %d%c", &a, &b, &extra) == 2 &&
        a > 0 && a <= 1600 && b > 0 && b <= 1200) {
        output_width = a;
        output_height = b;
        deadline = g_timeout_add(400, stale, NULL);
    } else if ((sscanf(line, "key %d %d%c", &a, &b, &extra) == 2 && control_key(a, b)) ||
               (sscanf(line, "pointer %d %d %d%c", &a, &b, &c, &extra) == 3 && control_pointer(a, b, c))) {
        puts("ok");
    } else exit(EXIT_FAILURE);
    return G_SOURCE_CONTINUE;
}

void present(const Monitor *monitor, int w, int h, unsigned char *rgba) {
    if (!ready) {
        width = w;
        height = h;
        pixels = rgba;
        if (!control_start(monitor, width, height, pixels)) exit(EXIT_FAILURE);
        ready = TRUE;
        printf("ready %d %d\n", width, height);
    } else if (deadline) {
        g_source_remove(deadline);
        screenshot(true);
    }
}

static gboolean stop(gpointer data) {
    exit(EXIT_SUCCESS);
}

void channel_start(void) {
    // Electron may leave a connected TCP descriptor open across exec. Only
    // stdio belongs to this helper. Open the portal and RFB pair afterwards.
    closefrom(STDERR_FILENO + 1);
    setvbuf(stdout, NULL, _IOLBF, 0);
    signal(SIGPIPE, SIG_IGN);
    g_unix_signal_add(SIGTERM, stop, NULL);
    if (prctl(PR_SET_PDEATHSIG, SIGTERM) || getppid() == 1) exit(EXIT_FAILURE);
    atexit(portal_close);
    g_unix_fd_add(STDIN_FILENO, G_IO_IN | G_IO_HUP | G_IO_ERR, command, NULL);
}
