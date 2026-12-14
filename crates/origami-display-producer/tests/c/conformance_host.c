/*
 * A host that does what QEMU's display-shm glue does, through
 * origami_display_producer.h alone: a test head driven by qemu.test stimuli,
 * the guest clock, and a delayed mark from a second thread. The Rust test next
 * to it runs the conformance suite against it. Its board makes memfd images and
 * composes the test picture into them.
 */
#define _GNU_SOURCE
#include "origami_display_producer.h"

#include <poll.h>
#include <pthread.h>
#ifdef __linux__
#include <sys/mman.h>
#endif
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { TEST_W = 128, TEST_H = 64, HEADS = 32 };

#define IMAGES 24

struct th {
    OdpHead *h;
    struct { uint32_t id; int fd; uint32_t stride; } image[IMAGES];
    uint32_t width, height;
    uint32_t pattern;
    uint64_t seed;
    uint32_t step;
    uint32_t mark_delay_us;
    bool wide;
};

static struct th *heads[HEADS];
static OdpProducer *producer;

static uint64_t fnv(uint64_t seed, uint32_t y, uint32_t s)
{
    uint64_t h = 0xcbf29ce484222325ull;
    uint8_t b[16];
    for (int i = 0; i < 8; i++) {
        b[i] = (uint8_t)(seed >> (8 * i));
    }
    for (int i = 0; i < 4; i++) {
        b[8 + i] = (uint8_t)(y >> (8 * i));
        b[12 + i] = (uint8_t)(s >> (8 * i));
    }
    for (unsigned i = 0; i < sizeof(b); i++) {
        h = (h ^ b[i]) * 0x100000001b3ull;
    }
    return h;
}

static uint32_t pixel(const struct th *t, uint32_t y)
{
    switch (t->pattern) {
    case 1:
        return (uint32_t)((t->seed * 2654435761ull + t->step) & 0xffffff);
    case 2:
        return ((y + (uint64_t)t->step * 8) % t->height) < 8 ? 0xffffff : 0;
    case 3: {
        int64_t s = (int64_t)t->step - ((((int64_t)t->step - (y % 7)) % 7 + 7) % 7);
        return s < 0 ? 0 : (uint32_t)(fnv(t->seed, y, (uint32_t)s) & 0xffffff);
    }
    default:
        return 0;
    }
}

static void resolve(void *opaque, uint32_t y, uint32_t *dst)
{
    struct th *t = opaque;
    uint32_t p = pixel(t, y);
    for (uint32_t x = 0; x < t->width; x++) {
        dst[x] = p;
    }
    if (y == 0) {
        for (uint32_t i = 0; i < 8 && i < t->width; i++) {
            dst[i] = (t->step >> (4 * i)) & 0xf;
        }
    }
}

/* Each 8-bit channel, then two set bits; black stays 0. */
static void resolve10(void *opaque, uint32_t y, uint32_t *dst)
{
    struct th *t = opaque;
    resolve(opaque, y, dst);
    for (uint32_t x = 0; x < t->width; x++) {
        uint32_t p = dst[x];
        dst[x] = !p ? 0 : ((((p & 0xff) << 2) | 3) << 20) |
                 (((((p >> 8) & 0xff) << 2) | 3) << 10) |
                 ((((p >> 16) & 0xff) << 2) | 3);
    }
}

static void on_sample(void *opaque)
{
    struct th *t = opaque;
    odp_sample(t->h, resolve, t->wide ? resolve10 : NULL, t);
}

#ifdef __linux__
/* The board: a memfd per image, sent as a dma-buf, composed from the same rows. */
static bool on_image_new(void *opaque, uint32_t id, uint32_t kind, uint32_t w, uint32_t h,
                         OdpImage *out, const char **why)
{
    struct th *t = opaque;
    if (kind != 2) {
        *why = "this board makes dma-bufs";
        return false;
    }
    for (int i = 0; i < IMAGES; i++) {
        if (!t->image[i].id) {
            uint32_t stride = (w * 4 + 255) / 256 * 256;
            int fd = memfd_create("odpt-image", MFD_CLOEXEC);
            if (fd < 0 || ftruncate(fd, (off_t)stride * h) != 0) {
                *why = "no memory for the image";
                return false;
            }
            t->image[i].id = id;
            t->image[i].fd = fd;
            t->image[i].stride = stride;
            out->width = w;
            out->height = h;
            out->stride = stride;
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
    struct th *t = opaque;
    for (int i = 0; i < IMAGES; i++) {
        if (t->image[i].id == id) {
            close(t->image[i].fd);
            t->image[i].id = 0;
        }
    }
}

static bool on_compose(void *opaque, uint32_t id, uint64_t token)
{
    struct th *t = opaque;
    for (int i = 0; i < IMAGES; i++) {
        if (t->image[i].id != id) {
            continue;
        }
        size_t len = (size_t)t->image[i].stride * t->height;
        uint8_t *px = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_SHARED, t->image[i].fd, 0);
        if (px == MAP_FAILED) {
            return false;
        }
        for (uint32_t y = 0; y < t->height; y++) {
            resolve(t, y, (uint32_t *)(px + (size_t)y * t->image[i].stride));
        }
        munmap(px, len);
        odp_compose_done(producer, token, ODP_COMPOSE_OK, NULL);
        return true;
    }
    return false;
}
#endif

static struct th *head_new(uint32_t w, uint32_t h)
{
    struct th *t = calloc(1, sizeof(*t));
    OdpHeadSpec spec = { .size = sizeof spec, .width = w, .height = h, .refresh_mhz = 60000,
                         .pointer_mode = 3, .flags = ODP_HEAD_FRESH,
                         .label = "test" };
    OdpHeadOps ops = { .size = sizeof ops, .sample = on_sample,
#ifdef __linux__
                       .image_new = on_image_new, .image_free = on_image_free,
                       .compose = on_compose
#endif
    };

    t->width = w;
    t->height = h;
    t->pattern = 1;
    t->h = odp_head_add(producer, &spec, &ops, t);
    if (!t->h) {
        free(t);
        return NULL;
    }
    odp_head_set_steerable(t->h, true);
    return t;
}

static struct th *by_number(uint32_t n)
{
    for (int i = 0; i < HEADS; i++) {
        if (heads[i] && odp_head_index(heads[i]->h) == n) {
            return heads[i];
        }
    }
    return NULL;
}

static void *mark_thread(void *opaque)
{
    struct th *t = opaque;
    /* The bits, a pause, then the flag: a race one thread cannot show. */
    odp_head_mark_bits(t->h, 0, t->height);
    usleep(t->mark_delay_us);
    odp_head_mark(t->h, 0, 0);
    return NULL;
}

static void mark_all(struct th *t, uint32_t delay)
{
    if (delay) {
        pthread_t th;
        t->mark_delay_us = delay;
        pthread_create(&th, NULL, mark_thread, t);
        pthread_detach(th);
    } else {
        odp_head_mark(t->h, 0, t->height);
    }
}

static uint32_t next_delay[HEADS];

static void on_delay(void *opaque, uint32_t head, uint32_t micros)
{
    (void)opaque;
    for (int i = 0; i < HEADS; i++) {
        if (heads[i] && odp_head_index(heads[i]->h) == head) {
            next_delay[i] = micros ? micros : 1;
        }
    }
}

static void on_stimulus(void *opaque, uint32_t head, uint32_t kind,
                        uint64_t seed, uint32_t step, uint32_t arg)
{
    struct th *t = by_number(head);
    int slot = -1;
    (void)opaque;

    for (int i = 0; i < HEADS; i++) {
        if (t && heads[i] == t) {
            slot = i;
        }
    }
    if (kind == 5) {
        if (arg) {
            for (int i = 0; i < HEADS; i++) {
                if (!heads[i]) {
                    heads[i] = head_new(TEST_W, TEST_H);
                    break;
                }
            }
        } else if (t) {
            odp_head_remove(t->h);
            free(t);
            heads[slot] = NULL;
        }
        return;
    }
    if (kind == 8 && t) {
        t->wide = arg != 0;
        odp_head_set_wide(t->h, t->wide);
        return;
    }
    if (kind == 7 && t) {
        odp_head_set_gpu(t->h, arg ? ODP_GPU_OPENING : ODP_GPU_READY);
        return;
    }
    if (kind == 10 && t) {
        odp_head_set_gpu(t->h, arg ? ODP_GPU_READY : ODP_GPU_UNUSABLE);
        return;
    }
    if (kind == 9) {
        OdpAdapter a = { .size = sizeof a, .render_major = 226, .render_minor = 128 };
        for (int i = 0; i < 16 && !arg; i++) {
            a.device_uuid[i] = (uint8_t)(0x10 + i);
            a.driver_uuid[i] = (uint8_t)(0xa0 + i);
        }
        odp_set_gpu_adapter(producer, &a);
        return;
    }
    if (!t) {
        return;
    }
    switch (kind) {
    case 1: {
        uint32_t delay = next_delay[slot];
        t->pattern = arg;
        t->seed = seed;
        t->step = step;
        next_delay[slot] = 0;
        mark_all(t, delay);
        break;
    }
    case 2:
        odp_head_cursor_move(t->h, (int32_t)(seed & 0xffff),
                             (int32_t)((seed >> 16) & 0xffff), arg != 0);
        break;
    case 3: {
        uint32_t n = arg < 1 ? 1 : arg > 256 ? 256 : arg;
        uint32_t *px = malloc((size_t)n * n * 4);
        for (uint32_t i = 0; i < n * n; i++) {
            px[i] = (uint32_t)seed;
        }
        odp_head_cursor_define(t->h, n, n, 0, 0, px);
        free(px);
        break;
    }
    case 4:
        t->width = (uint32_t)(seed & 0xffff);
        t->height = (uint32_t)((seed >> 16) & 0xffff);
        t->pattern = 1;
        t->seed = 0;
        t->step = 0;
        odp_head_set_mode(t->h, t->width, t->height, 60000, t->wide ? ODP_MODE_WIDE : 0);
        odp_head_mark(t->h, 0, t->height);
        break;
    default:
        break;
    }
}

static uint64_t on_guest_ns(void *opaque)
{
    struct timespec ts;
    (void)opaque;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

/* Runs until *stop is set. Returns 0, or a step number that failed. */
int odpt_conformance_host(const char *path, const volatile int *stop)
{
    char *err = NULL;
    OdpConfig cfg;
    OdpHostOps ops;

    memset(&cfg, 0, sizeof cfg);
    cfg.size = sizeof cfg;
    cfg.path = path;
    cfg.listen_fd = -1;
    cfg.max_viewers = 8;
    cfg.heads = 32;
    cfg.steering = 2;
    cfg.test = 1;
    memset(&ops, 0, sizeof ops);
    ops.size = sizeof ops;
    ops.guest_ns = on_guest_ns;
    ops.stimulus = on_stimulus;
    ops.delay_next_mark = on_delay;
    producer = odp_new(&cfg, &ops, NULL, &err);
    if (!producer) {
        odp_string_free(err);
        return 1;
    }
    heads[0] = head_new(TEST_W, TEST_H);
    if (!heads[0]) {
        odp_free(producer);
        return 2;
    }
    odp_head_mark(heads[0]->h, 0, TEST_H);
    while (!*stop) {
        struct pollfd pfd = { odp_wake_fd(producer), POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(producer);
    }
    for (int i = 0; i < HEADS; i++) {
        if (heads[i]) {
            odp_head_remove(heads[i]->h);
            free(heads[i]);
            heads[i] = NULL;
        }
    }
    odp_free(producer);
    return 0;
}
