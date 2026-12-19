// SPDX-License-Identifier: GPL-2.0-or-later
#include "control.h"
#include <gio/gio.h>
#include <stdlib.h>

#define BUS "org.freedesktop.portal.Desktop"
#define ROOT "/org/freedesktop/portal/desktop"
#define REMOTE "org.freedesktop.portal.RemoteDesktop"
#define CAST "org.freedesktop.portal.ScreenCast"

static GDBusConnection *bus;
static char *session;
static guint32 stream;
static gboolean closed;

static void revoked(GDBusConnection *connection, const char *sender, const char *path,
                    const char *interface, const char *signal, GVariant *args, gpointer data) {
    closed = TRUE;
    exit(EXIT_FAILURE);
}

static void response(GDBusConnection *connection, const char *sender, const char *path,
                     const char *interface, const char *signal, GVariant *args, gpointer data) {
    GVariant **reply = data;
    if (!*reply) *reply = g_variant_ref(args);
}

// Subscribe before the call so that a fast denial cannot race registration.
static GVariant *request(const char *interface, const char *method, guint types) {
    g_autofree char *token = g_strdup_printf("galaris%u", g_random_int());
    g_autofree char *sender = g_strdup(g_dbus_connection_get_unique_name(bus) + 1);
    g_strdelimit(sender, ".", '_');
    g_autofree char *path = g_strdup_printf(ROOT "/request/%s/%s", sender, token);
    g_autoptr(GVariant) reply = NULL;
    guint subscription = g_dbus_connection_signal_subscribe(bus, BUS,
        "org.freedesktop.portal.Request", "Response", path, NULL, G_DBUS_SIGNAL_FLAGS_NONE,
        response, &reply, NULL);
    GVariantBuilder options;
    g_variant_builder_init(&options, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&options, "{sv}", "handle_token", g_variant_new_string(token));
    if (!session)
        g_variant_builder_add(&options, "{sv}", "session_handle_token", g_variant_new_string(token));
    if (types)
        g_variant_builder_add(&options, "{sv}", "types", g_variant_new_uint32(types));
    GVariant *params = !session ? g_variant_new("(a{sv})", &options) :
        types ? g_variant_new("(oa{sv})", session, &options) :
                g_variant_new("(osa{sv})", session, "", &options);
    g_autoptr(GVariant) handle = g_dbus_connection_call_sync(bus, BUS, ROOT, interface, method,
        params, G_VARIANT_TYPE("(o)"), G_DBUS_CALL_FLAGS_NONE, 5000, NULL, NULL);
    if (!handle) exit(EXIT_FAILURE);
    const char *actual;
    g_variant_get(handle, "(&o)", &actual);
    if (!g_str_equal(path, actual)) exit(EXIT_FAILURE);
    while (!reply) g_main_context_iteration(NULL, TRUE);
    g_dbus_connection_signal_unsubscribe(bus, subscription);
    if (!g_variant_is_of_type(reply, G_VARIANT_TYPE("(ua{sv})"))) exit(EXIT_FAILURE);
    guint status;
    GVariant *result;
    g_variant_get(reply, "(u@a{sv})", &status, &result);
    if (status) exit(EXIT_FAILURE);
    return result;
}

int portal_open(Monitor *monitor) {
    bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, NULL);
    if (!bus) return -1;
    g_autoptr(GVariant) created = request(REMOTE, "CreateSession", 0);
    if (!g_variant_lookup(created, "session_handle", "s", &session) ||
        !g_variant_is_object_path(session)) return -1;
    g_dbus_connection_signal_subscribe(bus, BUS, "org.freedesktop.portal.Session",
        "Closed", session, NULL, G_DBUS_SIGNAL_FLAGS_NONE, revoked, NULL, NULL);
    g_variant_unref(request(REMOTE, "SelectDevices", 3)); // keyboard + pointer
    g_variant_unref(request(CAST, "SelectSources", 1));   // single monitor
    g_autoptr(GVariant) result = request(REMOTE, "Start", 0);
    guint devices;
    g_autoptr(GVariant) streams = g_variant_lookup_value(result, "streams", G_VARIANT_TYPE("a(ua{sv})"));
    if (!g_variant_lookup(result, "devices", "u", &devices) || (devices & 3) != 3 ||
        !streams || g_variant_n_children(streams) != 1) return -1;
    g_autoptr(GVariant) properties = NULL;
    g_variant_get_child(streams, 0, "(u@a{sv})", &stream, &properties);
    guint type;
    if (!g_variant_lookup(properties, "source_type", "u", &type) || type != 1 ||
        !g_variant_lookup(properties, "size", "(ii)", &monitor->width, &monitor->height) ||
        monitor->width < 1 || monitor->height < 1 || stream == G_MAXUINT32) return -1;
    monitor->node = stream;
    g_variant_lookup(properties, "pipewire-serial", "t", &monitor->serial);
    g_autoptr(GUnixFDList) fds = NULL;
    g_autoptr(GVariant) remote = g_dbus_connection_call_with_unix_fd_list_sync(bus, BUS, ROOT, CAST,
        "OpenPipeWireRemote", g_variant_new("(oa{sv})", session, NULL), G_VARIANT_TYPE("(h)"),
        G_DBUS_CALL_FLAGS_NONE, 5000, NULL, &fds, NULL, NULL);
    if (!remote || !fds) return -1;
    gint index;
    g_variant_get(remote, "(h)", &index);
    return g_unix_fd_list_get(fds, index, NULL);
}

void portal_close(void) {
    if (!session || closed) return;
    control_release();
    g_autoptr(GVariant) reply = g_dbus_connection_call_sync(bus, BUS, session,
        "org.freedesktop.portal.Session", "Close", NULL, NULL, G_DBUS_CALL_FLAGS_NONE, 500, NULL, NULL);
}

static bool notify(const char *method, GVariant *params) {
    g_autoptr(GVariant) reply = g_dbus_connection_call_sync(bus, BUS, ROOT, REMOTE, method,
        params, G_VARIANT_TYPE_UNIT, G_DBUS_CALL_FLAGS_NONE, 500, NULL, NULL);
    return reply != NULL;
}

bool portal_key(int symbol, bool down) {
    return notify("NotifyKeyboardKeysym", g_variant_new("(oa{sv}iu)", session, NULL, symbol, (guint)down));
}

bool portal_motion(double x, double y) {
    return notify("NotifyPointerMotionAbsolute", g_variant_new("(oa{sv}udd)", session, NULL, stream, x, y));
}

bool portal_button(int code, bool down) {
    return notify("NotifyPointerButton", g_variant_new("(oa{sv}iu)", session, NULL, code, (guint)down));
}

bool portal_scroll(int steps) {
    return notify("NotifyPointerAxisDiscrete", g_variant_new("(oa{sv}ui)", session, NULL, 0u, steps));
}
