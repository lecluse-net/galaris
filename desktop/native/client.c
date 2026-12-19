// SPDX-License-Identifier: GPL-2.0-or-later
#include "control.h"
#include <rfb/rfbclient.h>

static rfbClient *client;

bool client_connect(int fd) {
    client = rfbGetClient(8, 3, 4);
    if (!client) return false;
    client->sock = fd;
    client->appData.shareDesktop = TRUE;
    return InitialiseRFBConnection(client);
}

bool client_key(int symbol, bool down) {
    return SendKeyEvent(client, symbol, down);
}

bool client_pointer(int x, int y, int mask) {
    return SendPointerEvent(client, x, y, mask);
}
