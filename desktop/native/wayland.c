// SPDX-License-Identifier: GPL-2.0-or-later
#include "control.h"
#include <glib-unix.h>
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <stdlib.h>

static Monitor monitor;
static struct pw_stream *stream;
static struct pw_loop *loop;
static int width, height;
static unsigned char *pixels;
static gboolean ready, bgr;

static void format_changed(void *data, uint32_t id, const struct spa_pod *param) {
    if (id != SPA_PARAM_Format) return;
    if (!param && !pixels) return;
    // A monitor change requires a new portal mapping and a new local grant.
    struct spa_video_info_raw info = {0};
    if (!param || pixels || spa_format_video_raw_parse(param, &info) < 0 ||
        !info.size.width || !info.size.height || info.size.width > 8192 || info.size.height > 8192 ||
        info.size.width * info.size.height > 16777216) exit(EXIT_FAILURE);
    width = info.size.width;
    height = info.size.height;
    bgr = info.format == SPA_VIDEO_FORMAT_BGRx || info.format == SPA_VIDEO_FORMAT_BGRA;
    if (!bgr && info.format != SPA_VIDEO_FORMAT_RGBx && info.format != SPA_VIDEO_FORMAT_RGBA)
        exit(EXIT_FAILURE);
    pixels = g_malloc0_n(width * height, 4);
}

static void frame(void *data) {
    struct pw_buffer *buffer = pw_stream_dequeue_buffer(stream);
    if (!buffer) return;
    if (!pixels || buffer->buffer->n_datas != 1) exit(EXIT_FAILURE);
    struct spa_data *plane = &buffer->buffer->datas[0];
    struct spa_chunk *chunk = plane->chunk;
    if (!chunk || !plane->data) exit(EXIT_FAILURE);
    if (!chunk->size || (chunk->flags & SPA_CHUNK_FLAG_CORRUPTED)) {
        pw_stream_queue_buffer(stream, buffer);
        return;
    }
    if (chunk->stride < width * 4 || chunk->offset > plane->maxsize ||
        chunk->size > plane->maxsize - chunk->offset ||
        (uint64_t)(height - 1) * chunk->stride + width * 4 > chunk->size) exit(EXIT_FAILURE);
    for (int y = 0; y < height; y++) {
        const unsigned char *src = (unsigned char *)plane->data + chunk->offset + (size_t)y * chunk->stride;
        unsigned char *dst = pixels + y * width * 4;
        for (int x = 0; x < width; x++, src += 4, dst += 4) {
            dst[0] = src[bgr ? 2 : 0];
            dst[1] = src[1];
            dst[2] = src[bgr ? 0 : 2];
            dst[3] = 255;
        }
    }
    pw_stream_queue_buffer(stream, buffer);
    present(&monitor, width, height, pixels);
    ready = TRUE;
}

static void state_changed(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
    if (state == PW_STREAM_STATE_ERROR || state == PW_STREAM_STATE_UNCONNECTED ||
        (ready && state == PW_STREAM_STATE_PAUSED)) exit(EXIT_FAILURE);
}

static gboolean iterate(int fd, GIOCondition condition, gpointer data) {
    if ((condition & (G_IO_HUP | G_IO_ERR)) || pw_loop_iterate(loop, 0) < 0) exit(EXIT_FAILURE);
    return G_SOURCE_CONTINUE;
}

static void connect_stream(int fd) {
    pw_init(NULL, NULL);
    loop = pw_loop_new(NULL);
    if (!loop) exit(EXIT_FAILURE);
    pw_loop_enter(loop);
    struct pw_context *context = pw_context_new(loop, NULL, 0);
    if (!context) exit(EXIT_FAILURE);
    struct pw_core *core = pw_context_connect_fd(context, fd, NULL, 0);
    if (!core) exit(EXIT_FAILURE);
    struct pw_properties *props = pw_properties_new(PW_KEY_MEDIA_TYPE, "Video",
        PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen", NULL);
    if (monitor.serial)
        pw_properties_setf(props, PW_KEY_TARGET_OBJECT, "%" G_GUINT64_FORMAT, monitor.serial);
    stream = pw_stream_new(core, "Galaris Desktop", props);
    if (!stream) exit(EXIT_FAILURE);
    static struct spa_hook listener;
    static const struct pw_stream_events events = {
        PW_VERSION_STREAM_EVENTS, .state_changed = state_changed,
        .param_changed = format_changed, .process = frame
    };
    pw_stream_add_listener(stream, &listener, &events, NULL);
    uint8_t storage[1024];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *format = spa_pod_builder_add_object(&builder,
        SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA),
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&SPA_RECTANGLE(1920, 1080),
            &SPA_RECTANGLE(1, 1), &SPA_RECTANGLE(8192, 8192)),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION(5, 1),
            &SPA_FRACTION(0, 1), &SPA_FRACTION(240, 1)));
    if (pw_stream_connect(stream, PW_DIRECTION_INPUT, monitor.serial ? PW_ID_ANY : monitor.node,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DONT_RECONNECT,
            &format, 1) < 0) exit(EXIT_FAILURE);
    g_unix_fd_add(pw_loop_get_fd(loop), G_IO_IN | G_IO_ERR | G_IO_HUP, iterate, NULL);
}

int main(void) {
    channel_start();
    int fd = portal_open(&monitor);
    if (fd < 0) return EXIT_FAILURE;
    connect_stream(fd);
    g_main_loop_run(g_main_loop_new(NULL, FALSE));
    return EXIT_SUCCESS;
}
