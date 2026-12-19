// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <stdbool.h>
#include <stdint.h>

// One helper process per user-approved monitor. Only the RFB handshake uses
// a second thread. All input, frame and revocation callbacks run serially.
typedef struct {
    uint32_t node;
    uint64_t serial;
    int width, height; // logical monitor extent
} Monitor;

int portal_open(Monitor *monitor);
void portal_close(void);
bool portal_key(int symbol, bool down);
bool portal_motion(double x, double y);
bool portal_button(int code, bool down);
bool portal_scroll(int steps);

bool client_connect(int fd);
bool client_key(int symbol, bool down);
bool client_pointer(int x, int y, int mask);

bool control_start(const Monitor *monitor, int width, int height, unsigned char *pixels);
bool control_key(int symbol, int down);
bool control_pointer(int x, int y, int mask);
void control_release(void);
void channel_start(void);
void present(const Monitor *monitor, int width, int height, unsigned char *pixels);
