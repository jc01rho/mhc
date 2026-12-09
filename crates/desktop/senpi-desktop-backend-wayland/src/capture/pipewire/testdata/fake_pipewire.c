/*
 * fake_pipewire.c - test fixture implementing the libpipewire-0.3 C ABI used
 * by senpi-desktop-backend-wayland's capture/pipewire module.
 *
 * Compiled at test runtime with:
 *     cc -shared -fPIC -pthread -o libpipewire-0.3.so.0 fake_pipewire.c
 * and loaded by a fresh test subprocess through libloading, so the real
 * `grab_frame` runs unchanged against it.
 *
 * The main loop follows PipeWire 1.4.2 (src/pipewire/main-loop.c and
 * spa/plugins/support/loop.c):
 *   - pw_main_loop_quit invokes do_stop. When another thread has entered the
 *     loop the stop is queued and the loop thread runs it. Otherwise
 *     (nobody entered, or the caller is the entered thread) do_stop runs
 *     right away in the caller.
 *   - pw_main_loop_run sets running = true and enters the loop, so a stop
 *     that ran before it is overwritten and lost: real PipeWire then blocks
 *     forever. The fake records that as 'H' in PW_FAKE_LOG and keeps going so
 *     the test fails with a readable log instead of hanging.
 *   - enter/leave nest on one thread. A leave without an enter, an enter from
 *     a second thread, or a loop destroyed while still entered records 'D'.
 *
 * PW_FAKE_MODE selects what the fake daemon does:
 *   frame   - format and first frame are delivered from pw_main_loop_run
 *   sync    - format and first frame are delivered from pw_stream_connect,
 *             before any loop runs
 *   silent  - no frame ever arrives; only a quit ends the loop
 *   race    - like silent, but pw_main_loop_run only starts after the first
 *             quit call, so the first-frame deadline fires before the loop runs
 *
 * Teardown appends S, C, X, L (stream destroy, core disconnect, context
 * destroy, loop destroy) to PW_FAKE_LOG, so a correct capture writes "SCXL".
 */
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

enum fake_mode { MODE_FRAME, MODE_SYNC, MODE_SILENT, MODE_RACE };

static enum fake_mode fake_mode(void)
{
    const char *value = getenv("PW_FAKE_MODE");
    if (value && strcmp(value, "sync") == 0)
        return MODE_SYNC;
    if (value && strcmp(value, "silent") == 0)
        return MODE_SILENT;
    if (value && strcmp(value, "race") == 0)
        return MODE_RACE;
    return MODE_FRAME;
}

static void fake_log(char event)
{
    const char *path = getenv("PW_FAKE_LOG");
    if (!path || !*path)
        return;
    FILE *file = fopen(path, "a");
    if (file) {
        fputc(event, file);
        fclose(file);
    }
}

/* Layouts mirror the repr(C) structs in ffi.rs and stream.rs. */

struct spa_list {
    struct spa_list *next;
    struct spa_list *prev;
};

struct spa_callbacks {
    const void *funcs;
    void *data;
};

struct spa_hook {
    struct spa_list link;
    struct spa_callbacks cb;
    void (*removed)(struct spa_hook *);
    void *priv_;
};

struct spa_chunk {
    uint32_t offset;
    uint32_t size;
    int32_t stride;
    int32_t flags;
};

struct spa_data {
    uint32_t type_;
    uint32_t flags;
    int64_t fd;
    uint32_t mapoffset;
    uint32_t maxsize;
    void *data;
    struct spa_chunk *chunk;
};

struct spa_buffer {
    uint32_t n_metas;
    uint32_t n_datas;
    void *metas;
    struct spa_data *datas;
};

struct pw_buffer {
    struct spa_buffer *buffer;
    void *user_data;
    uint64_t size;
    uint64_t requested;
};

struct pw_stream_events {
    uint32_t version;
    void (*destroy)(void *);
    void (*state_changed)(void *, int, int, const char *);
    void (*control_info)(void *, uint32_t, const void *);
    void (*io_changed)(void *, uint32_t, void *, uint32_t);
    void (*param_changed)(void *, uint32_t, const void *);
    void (*add_buffer)(void *, struct pw_buffer *);
    void (*remove_buffer)(void *, struct pw_buffer *);
    void (*process)(void *);
    void (*drained)(void *);
    void (*command)(void *, const void *);
    void (*trigger_done)(void *);
};

/* spa_loop_control methods: the prefix stream.rs's LoopControlMethods reads. */
struct loop_control_methods {
    uint32_t version;
    void (*get_fd)(void);
    void (*add_hook)(void);
    void (*enter)(void *);
    void (*leave)(void *);
};

/* spa_interface of the loop control: stream.rs's LoopControl. */
struct loop_control {
    const char *type;
    uint32_t version;
    struct spa_callbacks callbacks;
};

/* pw_loop prefix: stream.rs's LoopLayout. */
struct pw_loop {
    void *system;
    void *loop;
    struct loop_control *control;
};

struct pw_stream_impl;

struct fake_main_loop {
    pthread_mutex_t mutex;
    pthread_cond_t cond;
    int depth;            /* enter nesting; owner is valid while depth > 0 */
    pthread_t owner;
    int running;
    int queued_stop;      /* a cross-thread stop waiting for the loop thread */
    int lost_stop;        /* a stop that ran before the loop: real PipeWire drops it */
    int quit_calls;
    struct pw_loop loop;
    struct loop_control control;
    struct pw_stream_impl *stream;
};

struct pw_context_impl {
    struct pw_loop *loop;
};

struct pw_core_impl {
    struct pw_context_impl *context;
    int fd;
};

struct pw_stream_impl {
    struct pw_core_impl *core;
    struct pw_stream_events events;
    void *events_data;
    int frame_pending;
    uint8_t pixel[4]; /* 1x1 BGRx: B=0x11, G=0x22, R=0x33 */
    struct spa_chunk chunk;
    struct spa_data data;
    struct spa_buffer buffer;
    struct pw_buffer pw_buffer;
};

/* A 1x1 BGRx Format object pod as pod::parse_format reads it: header
 * {size 80, Object}, body {Format object type, SPA_PARAM_Format id} and the
 * props mediaType = video, videoFormat = BGRx, videoSize = 1x1. */
static _Alignas(8) const uint8_t format_pod[88] = {
    0x50, 0x00, 0x00, 0x00, /* body size = 80 */
    0x0f, 0x00, 0x00, 0x00, /* SPA_TYPE_Object */
    0x03, 0x00, 0x04, 0x00, /* SPA_TYPE_OBJECT_Format */
    0x04, 0x00, 0x00, 0x00, /* SPA_PARAM_Format */
    0x01, 0x00, 0x00, 0x00, /* SPA_FORMAT_mediaType */
    0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x00, 0x00, /* SPA_TYPE_Id */
    0x02, 0x00, 0x00, 0x00, /* video */
    0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x02, 0x00, /* SPA_FORMAT_VIDEO_format */
    0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x00, 0x00, /* SPA_TYPE_Id */
    0x08, 0x00, 0x00, 0x00, /* BGRx */
    0x00, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x02, 0x00, /* SPA_FORMAT_VIDEO_size */
    0x00, 0x00, 0x00, 0x00,
    0x08, 0x00, 0x00, 0x00,
    0x0a, 0x00, 0x00, 0x00, /* SPA_TYPE_Rectangle */
    0x01, 0x00, 0x00, 0x00, /* width */
    0x01, 0x00, 0x00, 0x00, /* height */
};

/* Caller holds loop->mutex. */
static void enter_locked(struct fake_main_loop *loop)
{
    pthread_t self = pthread_self();
    if (loop->depth == 0) {
        loop->owner = self;
    } else if (!pthread_equal(loop->owner, self)) {
        fake_log('D');
        return;
    }
    loop->depth++;
}

/* Caller holds loop->mutex. */
static void leave_locked(struct fake_main_loop *loop)
{
    if (loop->depth == 0 || !pthread_equal(loop->owner, pthread_self())) {
        fake_log('D');
        return;
    }
    loop->depth--;
}

static void control_enter(void *data)
{
    struct fake_main_loop *loop = data;
    pthread_mutex_lock(&loop->mutex);
    enter_locked(loop);
    pthread_mutex_unlock(&loop->mutex);
}

static void control_leave(void *data)
{
    struct fake_main_loop *loop = data;
    pthread_mutex_lock(&loop->mutex);
    leave_locked(loop);
    pthread_mutex_unlock(&loop->mutex);
}

static const struct loop_control_methods control_methods = {
    .version = 1,
    .get_fd = NULL,
    .add_hook = NULL,
    .enter = control_enter,
    .leave = control_leave,
};

static void deliver_format_and_frame(struct pw_stream_impl *stream)
{
    if (stream->events.param_changed)
        stream->events.param_changed(stream->events_data, 4 /* SPA_PARAM_Format */, format_pod);
    if (stream->events.process)
        stream->events.process(stream->events_data);
}

void pw_init(int *argc, char ***argv)
{
    (void)argc;
    (void)argv;
}

void *pw_main_loop_new(const void *props)
{
    (void)props;
    struct fake_main_loop *loop = calloc(1, sizeof(*loop));
    if (!loop)
        return NULL;
    pthread_mutex_init(&loop->mutex, NULL);
    pthread_cond_init(&loop->cond, NULL);
    loop->control.type = "Spa:Pointer:Interface:LoopControl";
    loop->control.version = 1;
    loop->control.callbacks.funcs = &control_methods;
    loop->control.callbacks.data = loop;
    loop->loop.loop = loop;
    loop->loop.control = &loop->control;
    return loop;
}

void *pw_main_loop_get_loop(void *main_loop)
{
    struct fake_main_loop *loop = main_loop;
    return loop ? &loop->loop : NULL;
}

int pw_main_loop_quit(void *main_loop)
{
    struct fake_main_loop *loop = main_loop;
    pthread_mutex_lock(&loop->mutex);
    loop->quit_calls++;
    if (loop->depth > 0 && !pthread_equal(loop->owner, pthread_self())) {
        /* Another thread entered the loop: the stop is queued for it. */
        loop->queued_stop = 1;
    } else if (loop->running) {
        /* do_stop runs in the caller, which is the running loop's thread. */
        loop->running = 0;
    } else {
        /* do_stop ran before pw_main_loop_run: run will overwrite it. */
        loop->lost_stop = 1;
    }
    pthread_cond_broadcast(&loop->cond);
    pthread_mutex_unlock(&loop->mutex);
    return 0;
}

int pw_main_loop_run(void *main_loop)
{
    struct fake_main_loop *loop = main_loop;
    pthread_mutex_lock(&loop->mutex);
    if (fake_mode() == MODE_RACE) {
        while (loop->quit_calls == 0)
            pthread_cond_wait(&loop->cond, &loop->mutex);
    }
    if (loop->lost_stop) {
        /* Real PipeWire would block here forever. */
        fake_log('H');
        loop->lost_stop = 0;
    }
    loop->running = 1;
    enter_locked(loop);
    struct pw_stream_impl *stream = loop->stream;
    int deliver = fake_mode() == MODE_FRAME && stream && stream->frame_pending;
    if (deliver)
        stream->frame_pending = 0;
    pthread_mutex_unlock(&loop->mutex);

    if (deliver)
        deliver_format_and_frame(stream);

    pthread_mutex_lock(&loop->mutex);
    while (loop->running) {
        if (loop->queued_stop) {
            loop->queued_stop = 0;
            loop->running = 0;
        } else {
            pthread_cond_wait(&loop->cond, &loop->mutex);
        }
    }
    leave_locked(loop);
    pthread_mutex_unlock(&loop->mutex);
    return 0;
}

void pw_main_loop_destroy(void *main_loop)
{
    struct fake_main_loop *loop = main_loop;
    if (!loop)
        return;
    if (loop->depth != 0)
        fake_log('D');
    pthread_mutex_destroy(&loop->mutex);
    pthread_cond_destroy(&loop->cond);
    free(loop);
    fake_log('L');
}

void *pw_context_new(void *loop, void *properties, size_t user_data_size)
{
    (void)properties;
    (void)user_data_size;
    struct pw_context_impl *context = calloc(1, sizeof(*context));
    if (context)
        context->loop = loop;
    return context;
}

/* Takes ownership of fd; pw_core_disconnect closes it. */
void *pw_context_connect_fd(void *context, int fd, void *properties, size_t user_data_size)
{
    (void)properties;
    (void)user_data_size;
    struct pw_core_impl *core = calloc(1, sizeof(*core));
    if (!core) {
        close(fd);
        return NULL;
    }
    core->context = context;
    core->fd = fd;
    return core;
}

void pw_context_destroy(void *context)
{
    if (!context)
        return;
    free(context);
    fake_log('X');
}

int pw_core_disconnect(void *core_ptr)
{
    struct pw_core_impl *core = core_ptr;
    if (!core)
        return -1;
    close(core->fd);
    free(core);
    fake_log('C');
    return 0;
}

void *pw_properties_new_string(const char *text)
{
    (void)text;
    static char properties;
    return &properties;
}

void *pw_stream_new(void *core, const char *name, void *properties)
{
    (void)name;
    (void)properties;
    struct pw_stream_impl *stream = calloc(1, sizeof(*stream));
    if (!stream)
        return NULL;
    stream->core = core;
    stream->pixel[0] = 0x11;
    stream->pixel[1] = 0x22;
    stream->pixel[2] = 0x33;
    stream->pixel[3] = 0x00;
    stream->chunk.size = 4;
    stream->chunk.stride = 4;
    stream->data.type_ = 1; /* SPA_DATA_MemPtr */
    stream->data.fd = -1;
    stream->data.maxsize = 4;
    stream->data.data = stream->pixel;
    stream->data.chunk = &stream->chunk;
    stream->buffer.n_datas = 1;
    stream->buffer.datas = &stream->data;
    stream->pw_buffer.buffer = &stream->buffer;
    stream->pw_buffer.size = 4;
    stream->pw_buffer.requested = 4;
    return stream;
}

void pw_stream_add_listener(void *stream_ptr, struct spa_hook *hook,
                            const struct pw_stream_events *events, void *data)
{
    (void)hook;
    struct pw_stream_impl *stream = stream_ptr;
    stream->events = *events;
    stream->events_data = data;
}

int pw_stream_connect(void *stream_ptr, uint32_t direction, uint32_t node, uint32_t flags,
                      const void **params, uint32_t n_params)
{
    (void)direction;
    (void)node;
    (void)flags;
    (void)params;
    (void)n_params;
    struct pw_stream_impl *stream = stream_ptr;
    struct fake_main_loop *loop = stream->core->context->loop->loop;

    pthread_mutex_lock(&loop->mutex);
    loop->stream = stream;
    stream->frame_pending = fake_mode() == MODE_FRAME;
    pthread_mutex_unlock(&loop->mutex);

    if (fake_mode() == MODE_SYNC)
        deliver_format_and_frame(stream);
    return 0;
}

void *pw_stream_dequeue_buffer(void *stream_ptr)
{
    struct pw_stream_impl *stream = stream_ptr;
    return &stream->pw_buffer;
}

int pw_stream_queue_buffer(void *stream, void *buffer)
{
    (void)stream;
    (void)buffer;
    return 0;
}

void pw_stream_destroy(void *stream)
{
    if (!stream)
        return;
    free(stream);
    fake_log('S');
}
