/*
 * A fake host driven through origami_display_producer.h to a first frame, then
 * to one changed line. The Rust test next to it is the viewer, and sets *stage:
 * 1 once it has checked the first frame and sent a key press, 2 when it has
 * checked the second frame.
 */
#define _GNU_SOURCE
#include "origami_display_producer.h"

#include <fcntl.h>
#include <poll.h>
#include <sys/mman.h>
#include <unistd.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

enum { W = 64, H = 16, CHANGED_ROW = 3 };

struct host {
    OdpHead *head;
    uint32_t generation;
    uint32_t asked;
    uint32_t rows;
    uint32_t inputs;
    uint32_t syncs;
    OdpInputEvent last;
    uint32_t warnings;
};

uint32_t odpt_pixel(uint32_t gen, uint32_t x, uint32_t y)
{
    return ((y * 7u + gen * 100u) << 16) | (x << 8) | 0x5au;
}

static void resolve(void *opaque, uint32_t y, uint32_t *dst)
{
    struct host *h = opaque;
    for (uint32_t x = 0; x < W; x++) {
        dst[x] = odpt_pixel(y == CHANGED_ROW ? h->generation : 0, x, y);
    }
    h->rows++;
}

static void on_sample(void *opaque)
{
    struct host *h = opaque;
    h->asked++;
    odp_sample(h->head, resolve, NULL, h);
}

static void on_input(void *opaque, uint32_t head, const OdpInputEvent *ev)
{
    struct host *h = opaque;
    (void)head;
    if (ev->kind == ODP_INPUT_SYNC) {
        h->syncs++;
        return;
    }
    h->inputs++;
    h->last = *ev;
}

static void on_log(void *opaque, uint32_t level, const char *text)
{
    struct host *h = opaque;
    (void)text;
    if (level == ODP_LOG_WARN) {
        h->warnings++;
    }
}

static int64_t now_ms(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

size_t odpt_sizeof(int which)
{
    switch (which) {
    case 0: return sizeof(OdpConfig);
    case 1: return sizeof(OdpHostOps);
    case 2: return sizeof(OdpHeadSpec);
    case 3: return sizeof(OdpHeadOps);
    case 4: return sizeof(OdpInputEvent);
    case 5: return sizeof(OdpCounters);
    case 6: return sizeof(OdpHandle);
    case 7: return offsetof(OdpConfig, listen_fd);
    case 8: return sizeof(OdpImage);
    case 9: return sizeof(OdpAdapter);
    }
    return 0;
}

/* out: asked, rows resolved, inputs, last input kind, code, down, frames sent,
 * warnings, report ends. Returns 0, or a step number that failed. */
int odpt_run(const char *path, const volatile int *stage, uint32_t out[9])
{
    struct host h;
    memset(&h, 0, sizeof h);
    char *err = NULL;

    /* An older caller passes the struct up to listen_fd; the rest is defaults. */
    OdpConfig cfg;
    memset(&cfg, 0, sizeof cfg);
    cfg.size = offsetof(OdpConfig, listen_fd) + sizeof cfg.listen_fd;
    cfg.path = path;
    cfg.listen_fd = -1;
    OdpHostOps ops = { .size = sizeof ops, .log = on_log, .input = on_input };
    OdpProducer *p = odp_new(&cfg, &ops, &h, &err);
    if (!p) {
        fprintf(stderr, "odp_new: %s\n", err ? err : "(no reason)");
        odp_string_free(err);
        return 1;
    }

    OdpHeadSpec spec = { sizeof spec, W, H, 60000, 0, 0, 0, "fake" };
    OdpHeadOps hops = { .size = sizeof hops, .sample = on_sample };
    h.head = odp_head_add(p, &spec, &hops, &h);
    if (!h.head) {
        odp_free(p);
        return 2;
    }
    odp_head_cursor_move(h.head, 5, 6, true);

    int fd = odp_wake_fd(p);
    int rc = 3;
    bool marked = false;
    int64_t end = now_ms() + 15000;
    while (now_ms() < end) {
        struct pollfd pfd = { fd, POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(p);
        if (*stage == 1 && h.inputs > 0 && !marked) {
            h.generation = 1;
            odp_head_mark(h.head, CHANGED_ROW, 1);
            marked = true;
        }
        if (*stage == 2) {
            rc = 0;
            break;
        }
    }

    OdpCounters counters;
    memset(&counters, 0, sizeof counters);
    counters.size = sizeof counters;
    odp_counters(p, &counters);
    out[0] = h.asked;
    out[1] = h.rows;
    out[2] = h.inputs;
    out[3] = h.last.kind;
    out[4] = h.last.code;
    out[5] = h.last.down;
    out[6] = (uint32_t)counters.frames_sent;
    out[7] = h.warnings;
    out[8] = h.syncs;
    odp_head_remove(h.head);
    odp_free(p);
    return rc;
}

/* What a caller gets for a config it should not have sent. Returns 0 if each
 * failure comes back as NULL with a reason, and a null err pointer is allowed. */
int odpt_bad_configs(const char *path)
{
    char *err = NULL;
    OdpConfig tiny;
    memset(&tiny, 0, sizeof tiny);
    tiny.size = 8;
    if (odp_new(&tiny, NULL, NULL, &err) != NULL || err == NULL) {
        return 1;
    }
    odp_string_free(err);

    OdpConfig none;
    memset(&none, 0, sizeof none);
    none.size = sizeof none;
    none.listen_fd = -1;
    err = NULL;
    if (odp_new(&none, NULL, NULL, &err) != NULL || err == NULL) {
        return 2;
    }
    odp_string_free(err);

    OdpConfig ok;
    memset(&ok, 0, sizeof ok);
    ok.size = sizeof ok;
    ok.path = path;
    ok.listen_fd = -1;
    if (odp_new(NULL, NULL, NULL, NULL) != NULL) {
        return 3;
    }
    OdpProducer *p = odp_new(&ok, NULL, NULL, NULL);
    if (!p) {
        return 4;
    }
    odp_free(p);
    odp_string_free(NULL);
    return 0;
}

#ifdef __linux__
/* A board host: images are memfds sent as dma-bufs, composed from odpt_pixel. */
enum { IMAGES = 8, STRIDE = 256 };

struct board {
    OdpProducer *p;
    OdpHead *head;
    uint32_t generation;
    struct { uint32_t id; int fd; } image[IMAGES];
    uint32_t made, freed, composed;
    bool refuse_next, fail_next;
};

static bool on_image_new(void *opaque, uint32_t id, uint32_t kind, uint32_t w, uint32_t h,
                         OdpImage *out, const char **why)
{
    struct board *b = opaque;
    if (kind != 2 || w != W || h != H) {
        *why = "this board makes 64 by 16 dma-bufs";
        return false;
    }
    for (int i = 0; i < IMAGES; i++) {
        if (!b->image[i].id) {
            int fd = memfd_create("odpt-image", MFD_CLOEXEC);
            if (fd < 0 || ftruncate(fd, STRIDE * H) != 0) {
                *why = "no memory for the image";
                return false;
            }
            b->image[i].id = id;
            b->image[i].fd = fd;
            b->made++;
            out->width = w;
            out->height = h;
            out->stride = STRIDE;
            out->fourcc = 0x34325258; /* XR24 */
            out->handle.type = ODP_HANDLE_FD;
            out->handle.u.fd = dup(fd);
            return true;
        }
    }
    *why = "too many images";
    return false;
}

static void on_image_free(void *opaque, uint32_t id)
{
    struct board *b = opaque;
    for (int i = 0; i < IMAGES; i++) {
        if (b->image[i].id == id) {
            close(b->image[i].fd);
            b->image[i].id = 0;
            b->freed++;
        }
    }
}

static bool on_compose(void *opaque, uint32_t id, uint64_t token)
{
    struct board *b = opaque;
    for (int i = 0; i < IMAGES; i++) {
        if (b->image[i].id != id) {
            continue;
        }
        uint32_t *px = mmap(NULL, STRIDE * H, PROT_READ | PROT_WRITE, MAP_SHARED,
                            b->image[i].fd, 0);
        if (px == MAP_FAILED) {
            return false;
        }
        for (uint32_t y = 0; y < H; y++) {
            for (uint32_t x = 0; x < W; x++) {
                px[y * (STRIDE / 4) + x] = odpt_pixel(y == CHANGED_ROW ? b->generation : 0, x, y);
            }
        }
        munmap(px, STRIDE * H);
        b->composed++;
        if (b->refuse_next || b->fail_next) {
            uint32_t result = b->refuse_next ? ODP_COMPOSE_REFUSED : ODP_COMPOSE_FAILED;
            b->refuse_next = b->fail_next = false;
            odp_compose_done(b->p, token, result, "the mode is changing");
            return true;
        }
        odp_compose_done(b->p, token, ODP_COMPOSE_OK, NULL);
        return true;
    }
    return false;
}

static void on_board_sample(void *opaque)
{
    struct board *b = opaque;
    odp_sample(b->head, NULL, NULL, b);
}

/* A producer with a board head that is ready to lend. Returns 0, or the step that failed. */
static int board_start(struct board *b, const char *path)
{
    OdpConfig cfg;
    memset(b, 0, sizeof *b);
    memset(&cfg, 0, sizeof cfg);
    cfg.size = sizeof cfg;
    cfg.path = path;
    cfg.listen_fd = -1;
    b->p = odp_new(&cfg, NULL, b, NULL);
    if (!b->p) {
        return 1;
    }
    OdpAdapter adapter;
    memset(&adapter, 0, sizeof adapter);
    adapter.size = sizeof adapter;
    for (int i = 0; i < 16; i++) {
        adapter.device_uuid[i] = (uint8_t)(0x10 + i);
        adapter.driver_uuid[i] = (uint8_t)(0xa0 + i);
    }
    odp_set_gpu_adapter(b->p, &adapter);
    OdpHeadSpec spec = { sizeof spec, W, H, 60000, 0, 0, 0, "board" };
    OdpHeadOps hops = { .size = sizeof hops,
                        .sample = on_board_sample,
                        .image_new = on_image_new,
                        .image_free = on_image_free,
                        .compose = on_compose };
    b->head = odp_head_add(b->p, &spec, &hops, b);
    if (!b->head) {
        odp_free(b->p);
        return 2;
    }
    odp_head_set_gpu(b->head, ODP_GPU_READY);
    odp_head_mark(b->head, 0, H);
    return 0;
}

static void board_stop(struct board *b)
{
    odp_head_remove(b->head);
    odp_free(b->p);
    /* the library frees nothing after the head goes: the host's own images are its to close */
    for (int i = 0; i < IMAGES; i++) {
        if (b->image[i].id) {
            close(b->image[i].fd);
        }
    }
}

/* out: images made, images freed, composes. Returns 0, or the step that failed. */
int odpt_board(const char *path, const volatile int *stage, uint32_t out[3])
{
    struct board b;
    int rc = board_start(&b, path);
    if (rc) {
        return rc;
    }
    int fd = odp_wake_fd(b.p);
    rc = 3;
    bool marked = false;
    int64_t end = now_ms() + 15000;
    while (now_ms() < end) {
        struct pollfd pfd = { fd, POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(b.p);
        if (*stage == 1 && !marked) {
            b.generation = 1;
            odp_head_mark(b.head, CHANGED_ROW, 1);
            marked = true;
        }
        if (*stage == 2) {
            rc = 0;
            break;
        }
    }
    out[0] = b.made;
    out[2] = b.composed;
    board_stop(&b);
    out[1] = b.freed;
    return rc;
}

/*
 * Who reads the CPU frame: the viewer sets *stage to 1 once a viewer on lent images has its
 * first frame, 2 once a shared-memory viewer has one, 3 once that one left, and 4 to end. Each
 * of the first three records odp_head_cpu_wanted in out[0..2].
 */
int odpt_board_cpu(const char *path, const volatile int *stage, uint32_t out[3])
{
    struct board b;
    int rc = board_start(&b, path);
    int seen = 0;
    if (rc) {
        return rc;
    }
    int fd = odp_wake_fd(b.p);
    int64_t end = now_ms() + 20000;
    while (now_ms() < end && *stage < 4) {
        struct pollfd pfd = { fd, POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(b.p);
        if (*stage > seen && *stage <= 3) {
            out[*stage - 1] = odp_head_cpu_wanted(b.head);
        }
        seen = *stage;
    }
    rc = *stage >= 4 ? 0 : 3;
    board_stop(&b);
    return rc;
}

/*
 * Compose results: at each *stage the board marks a line, and its next compose is refused (1),
 * done (2) or failed (3); 4 ends. out[0]: composes.
 */
int odpt_board_refuse(const char *path, const volatile int *stage, uint32_t out[1])
{
    struct board b;
    int rc = board_start(&b, path);
    int seen = 0;
    if (rc) {
        return rc;
    }
    int fd = odp_wake_fd(b.p);
    int64_t end = now_ms() + 20000;
    while (now_ms() < end && *stage < 4) {
        struct pollfd pfd = { fd, POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(b.p);
        if (*stage > seen) {
            b.refuse_next = *stage == 1;
            b.fail_next = *stage == 3;
            b.generation = (uint32_t)*stage;
            odp_head_mark(b.head, CHANGED_ROW, 1);
        }
        seen = *stage;
    }
    rc = *stage >= 4 ? 0 : 3;
    out[0] = b.composed;
    board_stop(&b);
    return rc;
}
#endif /* __linux__ */
