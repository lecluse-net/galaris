// SPDX-License-Identifier: GPL-2.0-or-later
// Replace only the portal and its stream. The production protocol, JPEG encoder,
// RFB client and server all participate in this test.
#include "../native/control.h"
#include <glib.h>
#include <linux/input-event-codes.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>

static Monitor monitor = {.width = 96, .height = 64};
static unsigned char pixels[128][192][4];
static bool target, pressed, focused;
static unsigned int typed;

bool portal_motion(double x, double y) {
    target = x == 95 && y == 63;
    return true;
}

bool portal_button(int code, bool down) {
    if (!target || code != BTN_LEFT || pressed == down) return false;
    pressed = down;
    focused = !down;
    return true;
}

bool portal_key(int symbol, bool down) {
    static const unsigned char expected[] = "Bonjour, \xe9t\xe9 !";
    if (!focused || symbol != expected[typed] || pressed == down) return false;
    pressed = down;
    if (!down && !expected[++typed]) memset(pixels, 255, sizeof(pixels));
    return true;
}

bool portal_scroll(int steps) { return false; }
void portal_close(void) { control_release(); }

// Verify the live RFB pair has no IP sockets, even on loopback.
static void check_network(void) {
    g_autoptr(GDir) fds = g_dir_open("/proc/self/fd", 0, NULL);
    g_assert_nonnull(fds);
    const char *entry;
    while ((entry = g_dir_read_name(fds))) {
        int domain;
        socklen_t size = sizeof(domain);
        if (!getsockopt(atoi(entry), SOL_SOCKET, SO_DOMAIN, &domain, &size))
            g_assert(domain != AF_INET && domain != AF_INET6);
    }
}

static gboolean refresh(gpointer data) {
    static bool checked;
    present(&monitor, 192, 128, &pixels[0][0][0]);
    if (!checked) {
        check_network();
        checked = true;
    }
    return G_SOURCE_CONTINUE;
}

int main(void) {
    for (int y = 0; y < 128; y++)
        for (int x = 0; x < 192; x++) pixels[y][x][3] = 255;
    channel_start();
    g_timeout_add(20, refresh, NULL);
    g_main_loop_run(g_main_loop_new(NULL, FALSE));
    return 0;
}
