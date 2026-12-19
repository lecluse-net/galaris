// SPDX-License-Identifier: GPL-2.0-or-later
#include "control.h"
#include <linux/input-event-codes.h>
#include <pthread.h>
#include <rfb/rfb.h>
#include <sys/socket.h>
#include <unistd.h>

static rfbClientPtr peer;
static Monitor logical;
static bool delivered;
static int buttons, keys[4], held;
static int last_x = -1, last_y = -1;

static void keyboard(rfbBool down, rfbKeySym symbol, rfbClientPtr sender) {
    if (sender != peer) return;
    if (down) {
        if (held == 4) return;
        keys[held++] = symbol;
    } else if (!held || keys[held - 1] != (int)symbol) {
        return;
    }
    delivered = portal_key(symbol, down);
    if (!down && delivered) held--;
}

static double coordinate(int pixel, int size, int extent) {
    return size == 1 ? extent / 2.0 : (double)pixel * (extent - 1) / (size - 1);
}

static void pointer(int mask, int x, int y, rfbClientPtr sender) {
    if (sender != peer) return;
    if ((!buttons && !mask) || x != last_x || y != last_y) {
        if (!portal_motion(coordinate(x, peer->screen->width, logical.width),
                           coordinate(y, peer->screen->height, logical.height))) return;
        last_x = x;
        last_y = y;
    }
    if (buttons != mask) {
        if (buttons && mask) return;
        int change = buttons | mask;
        if (mask) buttons = mask;
        if (change == 1 || change == 4) {
            if (!portal_button(change == 1 ? BTN_LEFT : BTN_RIGHT, mask != 0)) return;
        } else if (mask && !portal_scroll(mask == 8 ? -1 : 1)) return;
        buttons = mask;
    }
    delivered = true;
}

static void *handshake(void *arg) {
    int fd = *(int *)arg;
    if (client_connect(fd)) return arg;
    shutdown(fd, SHUT_RDWR);
    return NULL;
}

bool control_start(const Monitor *monitor, int width, int height, unsigned char *pixels) {
    logical = *monitor;
    int argc = 1;
    char *argv[] = {"galaris-wayland", NULL};
    rfbScreenInfoPtr screen = rfbGetScreen(&argc, argv, width, height, 8, 3, 4);
    if (!screen) return false;
    screen->frameBuffer = (char *)pixels;
    screen->kbdAddEvent = keyboard;
    screen->ptrAddEvent = pointer;
    screen->deferPtrUpdateTime = 0;
    screen->alwaysShared = TRUE;
    // Never start a listener. Both endpoints live in this process and share
    // the same framebuffer, so only input needs to traverse the socket pair.
    int sockets[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sockets) != 0 ||
        sockets[0] >= FD_SETSIZE || sockets[1] >= FD_SETSIZE) return false;
    peer = rfbNewClient(screen, sockets[0]);
    if (!peer) return false;
    pthread_t thread;
    if (pthread_create(&thread, NULL, handshake, &sockets[1])) return false;
    while (peer->sock >= 0 && peer->state != RFB_NORMAL) rfbProcessClientMessage(peer);
    void *result = NULL;
    return pthread_join(thread, &result) == 0 && result && peer->sock >= 0;
}

static bool dispatch(bool sent) {
    if (!sent || peer->sock < 0) return false;
    delivered = false;
    rfbProcessClientMessage(peer);
    return delivered;
}

bool control_key(int symbol, int down) {
    return symbol >= 0x20 && symbol <= 0xffff && (down == 0 || down == 1)
        && dispatch(client_key(symbol, down));
}

bool control_pointer(int x, int y, int mask) {
    if (x < 0 || x >= peer->screen->width || y < 0 || y >= peer->screen->height ||
        (mask != 0 && mask != 1 && mask != 4 && mask != 8 && mask != 16)) return false;
    return dispatch(client_pointer(x, y, mask));
}

void control_release(void) {
    while (held) portal_key(keys[--held], false);
    if (buttons == 1 || buttons == 4) portal_button(buttons == 1 ? BTN_LEFT : BTN_RIGHT, false);
    buttons = 0;
}
