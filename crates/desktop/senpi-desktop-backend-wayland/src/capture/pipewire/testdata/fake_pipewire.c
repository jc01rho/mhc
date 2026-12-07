#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <pthread.h>
#include <unistd.h>
#include <stdatomic.h>

/*
 * fake_pipewire.c - test fixture implementing the libpipewire-0.3 C ABI used
 * by senpi-desktop-backend-wayland's capture/pipewire module.
 *
 * Compiled at test runtime with:
 *     cc -shared -fPIC -pthread -o libpipewire-0.3.so.0 fake_pipewire.c
 * and loaded by a fresh subprocess via libloading (SONAME "libpipewire-0.3.so.0").
 *
 * Exports exactly the 17 symbols read by lib.rs:
 *   pw_init,
 *   pw_main_loop_new, pw_main_loop_get_loop, pw_main_loop_run,
 *   pw_main_loop_quit, pw_main_loop_destroy,
 *   pw_context_new, pw_context_connect_fd, pw_context_destroy,
 *   pw_core_disconnect,
 *   pw_properties_new_string,
 *   pw_stream_new, pw_stream_add_listener, pw_stream_connect,
 *   pw_stream_dequeue_buffer, pw_stream_queue_buffer, pw_stream_destroy
 *
 * Behaviour is selected by PW_FAKE_MODE:
 *   frame   - on_param + on_process are delivered from pw_main_loop_run
 *   silent  - no callback until pw_main_loop_quit is called
 *   sync    - on_param + on_process are delivered synchronously from
 *             pw_stream_connect (lost-quit is then handled by run)
 *
 * A valid 1x1 BGRx format SPA pod plus a mapped buffer
 * (B=0x11, G=0x22, R=0x33) is constructed so the process callback exercises
 * the real on_param/on_process path.
 *
 * Teardown appends S, C, X, L (stream destroy, core disconnect, context
 * destroy, loop destroy) to the file named by PW_FAKE_LOG.
 */

/* ---------------------------------------------------------------- mode/log */
enum pw_fake_mode { PW_FAKE_FRAME, PW_FAKE_SILENT, PW_FAKE_SYNC };

static enum pw_fake_mode g_mode = PW_FAKE_FRAME;
static int g_mode_init = 0;

static enum pw_fake_mode pw_fake_mode(void)
{
    if (!g_mode_init) {
        const char *v = getenv("PW_FAKE_MODE");
        if (v && strcmp(v, "silent") == 0)
            g_mode = PW_FAKE_SILENT;
        else if (v && strcmp(v, "sync") == 0)
            g_mode = PW_FAKE_SYNC;
        else
            g_mode = PW_FAKE_FRAME;
        g_mode_init = 1;
    }
    return g_mode;
}

static void pw_fake_log_teardown(char c)
{
    const char *path = getenv("PW_FAKE_LOG");
    if (!path || !*path)
        return;
    FILE *f = fopen(path, "a");
    if (f) {
        fputc(c, f);
        fclose(f);
    }
}

/* ---------------------------------------------------------------- counters */
/* Thread-safe callback counters (atomics) so there are no data races. */
static atomic_int g_on_param_calls;
static atomic_int g_on_process_calls;

/* ------------------------------------------------- SPA / pipewire types     */
/* These layouts mirror the repr(C) structs in ffi.rs and stream.rs exactly. */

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

/* pw_loop control (spa_loop_control) ABI, mirroring stream.rs LoopLayout /
 * LoopControl / LoopControlMethods. */
struct loop_control_methods {
    uint32_t version;
    void (*get_fd)(void);
    void (*add_hook)(void);
    void (*enter)(void *);
    void (*leave)(void *);
};

struct nest_counter {
    pthread_mutex_t mu;
    int depth;
};

struct pw_loop_control {
    const char *type;
    uint32_t version;
    struct spa_callbacks callbacks; /* funcs -> loop_control_methods, data -> nest_counter */
};

struct pw_loop {
    void *system;
    void *loop_;     /* back-pointer to the owning struct pw_main_loop_impl */
    struct pw_loop_control *control;
};

/* ---------------------------------------------------------------- objects   */
struct pw_main_loop_impl {
    pthread_mutex_t mutex;
    pthread_cond_t cond;
    int running;
    int quit;
    struct pw_loop *pw_loop;          /* shaped pw_loop returned by get_loop */
    struct pw_stream_impl *cb_stream; /* stream to deliver frame callbacks to */
};

struct pw_context_impl {
    struct pw_loop *loop;
};

struct pw_core_impl {
    struct pw_context_impl *context;
    int fd;          /* owned fd from pw_context_connect_fd */
    int fd_owned;
};

struct pw_stream_impl {
    struct pw_core_impl *core;
    struct spa_hook hook;
    struct pw_stream_events events;
    void *events_data;
    int connected;
    int frame_pending;
    /* mapped 1x1 BGRx buffer: B=0x11, G=0x22, R=0x33, x=0x00 */
    uint8_t pixel_bytes[4];
    struct spa_chunk chunk;
    struct spa_data data;
    struct spa_buffer buffer;
    struct pw_buffer pwbuf;
};

/* ---------------- fixed 1x1 BGRx format param SPA pod (88 bytes) ---------- *
 * Layout parsed by pod::parse_format:
 *   header: size=80, kind=TYPE_OBJECT(15), object_type=0x40003, id=3
 *   prop mediaType   = Id video(2)
 *   prop videoFormat = Id BGRx(8)
 *   prop videoSize   = Rectangle 1x1
 */
static const uint8_t g_param_pod[88] = {
    0x50, 0x00, 0x00, 0x00,   /* size = 80 */
    0x0f, 0x00, 0x00, 0x00,   /* kind = SPA_TYPE_OBJECT (15) */
    0x03, 0x00, 0x04, 0x00,   /* object type = SPA_OBJECT_Format (0x40003) */
    0x03, 0x00, 0x00, 0x00,   /* id = 3 (SPA_PARAM_FORMAT) */
    0x01, 0x00, 0x00, 0x00,   /* prop key = SPA_FORMAT_mediaType (1) */
    0x00, 0x00, 0x00, 0x00,   /* flags */
    0x04, 0x00, 0x00, 0x00,   /* value pod size = 4 */
    0x03, 0x00, 0x00, 0x00,   /* value kind = SPA_TYPE_Id (3) */
    0x02, 0x00, 0x00, 0x00,   /* body = video (2) */
    0x00, 0x00, 0x00, 0x00,   /* pad */
    0x01, 0x00, 0x02, 0x00,   /* prop key = SPA_FORMAT_videoFormat (0x20001) */
    0x00, 0x00, 0x00, 0x00,   /* flags */
    0x04, 0x00, 0x00, 0x00,   /* value pod size = 4 */
    0x03, 0x00, 0x00, 0x00,   /* value kind = SPA_TYPE_Id (3) */
    0x08, 0x00, 0x00, 0x00,   /* body = BGRx (8) */
    0x00, 0x00, 0x00, 0x00,   /* pad */
    0x03, 0x00, 0x02, 0x00,   /* prop key = SPA_FORMAT_videoSize (0x20003) */
    0x00, 0x00, 0x00, 0x00,   /* flags */
    0x08, 0x00, 0x00, 0x00,   /* value pod size = 8 */
    0x0a, 0x00, 0x00, 0x00,   /* value kind = SPA_TYPE_Rectangle (10) */
    0x01, 0x00, 0x00, 0x00,   /* width = 1 */
    0x01, 0x00, 0x00, 0x00,   /* height = 1 */
};

/* ----------------------------------------------- loop control enter/leave   */
/* Nesting-safe enter/leave on the same thread via a depth counter. */

static void pw_fake_enter(void *data)
{
    struct nest_counter *n = data;
    if (!n)
        return;
    pthread_mutex_lock(&n->mu);
    n->depth++;
    pthread_mutex_unlock(&n->mu);
}

static void pw_fake_leave(void *data)
{
    struct nest_counter *n = data;
    if (!n)
        return;
    pthread_mutex_lock(&n->mu);
    if (n->depth > 0)
        n->depth--;
    pthread_mutex_unlock(&n->mu);
}

static struct loop_control_methods g_loop_control_methods = {
    .version = 2,
    .get_fd = NULL,
    .add_hook = NULL,
    .enter = pw_fake_enter,
    .leave = pw_fake_leave,
};

static void pw_loop_control_init(struct pw_loop_control *c, struct nest_counter *nest)
{
    c->type = "pw.loop-control";
    c->version = 2;
    c->callbacks.funcs = &g_loop_control_methods;
    c->callbacks.data = nest;
}

/* -------------------------------------------------------- main loop         */
/* pw_main_loop_run / pw_main_loop_quit use a pthread mutex + cond var, with
 * no sleeping or polling. quit is idempotent and run returns immediately
 * when quit is already set (handles already-quit and lost-quit). */

void pw_init(int *argc, char ***argv)
{
    (void)argc;
    (void)argv;
    /* idempotent init: libpipewire's constructor-level work is a no-op here. */
}

void *pw_main_loop_new(void *unused)
{
    (void)unused;
    struct pw_main_loop_impl *m = calloc(1, sizeof(*m));
    if (!m)
        return NULL;
    if (pthread_mutex_init(&m->mutex, NULL) != 0 ||
        pthread_cond_init(&m->cond, NULL) != 0) {
        free(m);
        return NULL;
    }
    m->running = 0;
    m->quit = 0;

    m->pw_loop = calloc(1, sizeof(*m->pw_loop));
    if (!m->pw_loop) {
        pthread_mutex_destroy(&m->mutex);
        pthread_cond_destroy(&m->cond);
        free(m);
        return NULL;
    }
    struct nest_counter *nest = calloc(1, sizeof(*nest));
    if (!nest) {
        free(m->pw_loop);
        pthread_mutex_destroy(&m->mutex);
        pthread_cond_destroy(&m->cond);
        free(m);
        return NULL;
    }
    if (pthread_mutex_init(&nest->mu, NULL) != 0) {
        free(nest);
        free(m->pw_loop);
        pthread_mutex_destroy(&m->mutex);
        pthread_cond_destroy(&m->cond);
        free(m);
        return NULL;
    }
    nest->depth = 0;

    m->pw_loop->system = NULL;
    m->pw_loop->loop_ = m;        /* back-pointer for stream_connect */
    m->pw_loop->control = calloc(1, sizeof(*m->pw_loop->control));
    if (!m->pw_loop->control) {
        pthread_mutex_destroy(&nest->mu);
        free(nest);
        free(m->pw_loop);
        pthread_mutex_destroy(&m->mutex);
        pthread_cond_destroy(&m->cond);
        free(m);
        return NULL;
    }
    pw_loop_control_init(m->pw_loop->control, nest);
    return m;
}

void *pw_main_loop_get_loop(void *main_loop)
{
    struct pw_main_loop_impl *m = main_loop;
    if (!m)
        return NULL;
    return m->pw_loop;
}

int pw_main_loop_run(void *main_loop)
{
    struct pw_main_loop_impl *m = main_loop;
    if (!m)
        return -1;

    pthread_mutex_lock(&m->mutex);
    if (m->quit) {            /* already-quit / lost-quit: nothing to wait for */
        m->quit = 0;
        m->running = 0;
        pthread_mutex_unlock(&m->mutex);
        return 0;
    }
    m->running = 1;
    struct pw_stream_impl *s = m->cb_stream;
    int deliver = (pw_fake_mode() == PW_FAKE_FRAME) && s && s->frame_pending;
    pthread_mutex_unlock(&m->mutex);

    /* frame mode: deliver on_param then on_process from the loop.
     * on_process -> finish -> pw_main_loop_quit, which sets quit. We are not
     * holding the mutex here, so quit can safely re-acquire it. */
    if (deliver) {
        pthread_mutex_lock(&m->mutex);
        s->frame_pending = 0;
        pthread_mutex_unlock(&m->mutex);
        if (s->events.param_changed) {
            atomic_fetch_add(&g_on_param_calls, 1);
            s->events.param_changed(s->events_data, 4 /* SPA_PARAM_FORMAT */,
                                    g_param_pod);
        }
        if (s->events.process) {
            atomic_fetch_add(&g_on_process_calls, 1);
            s->events.process(s->events_data);
        }
    }

    pthread_mutex_lock(&m->mutex);
    while (!m->quit)
        pthread_cond_wait(&m->cond, &m->mutex);
    m->quit = 0;
    m->running = 0;
    pthread_mutex_unlock(&m->mutex);
    return 0;
}

int pw_main_loop_quit(void *main_loop)
{
    struct pw_main_loop_impl *m = main_loop;
    if (!m)
        return -1;
    pthread_mutex_lock(&m->mutex);
    m->quit = 1;              /* idempotent: setting an already-set flag is a no-op */
    pthread_cond_broadcast(&m->cond);   /* wake a waiter without polling */
    pthread_mutex_unlock(&m->mutex);
    return 0;
}

void pw_main_loop_destroy(void *main_loop)
{
    struct pw_main_loop_impl *m = main_loop;
    if (!m)
        return;
    if (m->pw_loop) {
        if (m->pw_loop->control) {
            if (m->pw_loop->control->callbacks.data) {
                struct nest_counter *n = m->pw_loop->control->callbacks.data;
                pthread_mutex_destroy(&n->mu);
                free(n);
            }
            free(m->pw_loop->control);
        }
        free(m->pw_loop);
    }
    pthread_mutex_destroy(&m->mutex);
    pthread_cond_destroy(&m->cond);
    free(m);
    pw_fake_log_teardown('L');
}

/* ------------------------------------------------------------ context/core  */

void *pw_context_new(void *loop, void *properties, size_t unused)
{
    (void)loop;
    (void)properties;
    (void)unused;
    struct pw_context_impl *c = calloc(1, sizeof(*c));
    if (!c)
        return NULL;
    c->loop = loop;
    return c;
}

/* pw_context_connect_fd takes ownership of fd; the core closes it on
 * pw_core_disconnect. */
void *pw_context_connect_fd(void *context, int fd, void *properties,
                            size_t unused)
{
    (void)properties;
    (void)unused;
    struct pw_context_impl *c = context;
    struct pw_core_impl *core = calloc(1, sizeof(*core));
    if (!core)
        return NULL;
    core->context = c;
    core->fd = fd;
    core->fd_owned = 1;
    return core;
}

void pw_context_destroy(void *context)
{
    struct pw_context_impl *c = context;
    if (!c)
        return;
    pw_fake_log_teardown('X');
    free(c);
}

int pw_core_disconnect(void *core)
{
    struct pw_core_impl *c = core;
    if (!c)
        return -1;
    if (c->fd_owned && c->fd >= 0)
        close(c->fd);
    pw_fake_log_teardown('C');
    free(c);
    return 0;
}

void *pw_properties_new_string(const char *s)
{
    (void)s;
    static char dummy;
    return &dummy;
}

/* ---------------------------------------------------------------- stream    */

void *pw_stream_new(void *core, const char *name, void *properties)
{
    (void)core;
    (void)name;
    (void)properties;
    struct pw_stream_impl *s = calloc(1, sizeof(*s));
    if (!s)
        return NULL;
    s->core = core;

    /* Construct the mapped 1x1 BGRx buffer: B=0x11, G=0x22, R=0x33, x=0x00 */
    s->pixel_bytes[0] = 0x11;
    s->pixel_bytes[1] = 0x22;
    s->pixel_bytes[2] = 0x33;
    s->pixel_bytes[3] = 0x00;

    s->chunk.offset = 0;
    s->chunk.size = 4;
    s->chunk.stride = 4;
    s->chunk.flags = 0;

    s->data.type_ = 0;
    s->data.flags = 0;
    s->data.fd = -1;
    s->data.mapoffset = 0;
    s->data.maxsize = 4;
    s->data.data = s->pixel_bytes;
    s->data.chunk = &s->chunk;

    s->buffer.n_metas = 0;
    s->buffer.n_datas = 1;
    s->buffer.metas = NULL;
    s->buffer.datas = &s->data;

    s->pwbuf.buffer = &s->buffer;
    s->pwbuf.user_data = NULL;
    s->pwbuf.size = 4;
    s->pwbuf.requested = 4;
    return s;
}

void pw_stream_add_listener(void *stream, struct spa_hook *hook,
                            const struct pw_stream_events *events, void *data)
{
    struct pw_stream_impl *s = stream;
    if (!s)
        return;
    if (hook)
        s->hook = *hook;
    if (events)
        s->events = *events;
    s->events_data = data;
}

int pw_stream_connect(void *stream, uint32_t direction, uint32_t node,
                      uint32_t flags, void **params, uint32_t n_params)
{
    (void)direction;
    (void)node;
    (void)flags;
    (void)params;
    (void)n_params;
    struct pw_stream_impl *s = stream;
    if (!s)
        return -1;

    struct pw_main_loop_impl *m = (struct pw_main_loop_impl *)
        (((struct pw_core_impl *)s->core)->context->loop->loop_);

    pthread_mutex_lock(&m->mutex);
    s->connected = 1;
    if (pw_fake_mode() == PW_FAKE_FRAME) {
        s->frame_pending = 1;
        m->cb_stream = s;
    }
    pthread_mutex_unlock(&m->mutex);

    /* sync mode: synchronous callback on connect. on_process -> finish ->
     * pw_main_loop_quit, so a later pw_main_loop_run sees a lost quit and
     * returns immediately. We are not holding m->mutex here. */
    if (pw_fake_mode() == PW_FAKE_SYNC) {
        if (s->events.param_changed) {
            atomic_fetch_add(&g_on_param_calls, 1);
            s->events.param_changed(s->events_data, 4 /* SPA_PARAM_FORMAT */,
                                    g_param_pod);
        }
        if (s->events.process) {
            atomic_fetch_add(&g_on_process_calls, 1);
            s->events.process(s->events_data);
        }
    }
    return 0;
}

void *pw_stream_dequeue_buffer(void *stream)
{
    struct pw_stream_impl *s = stream;
    if (!s)
        return NULL;
    return &s->pwbuf;
}

int pw_stream_queue_buffer(void *stream, void *buffer)
{
    (void)stream;
    (void)buffer;
    return 0;
}

void pw_stream_destroy(void *stream)
{
    struct pw_stream_impl *s = stream;
    if (!s)
        return;
    pw_fake_log_teardown('S');
    free(s);
}
