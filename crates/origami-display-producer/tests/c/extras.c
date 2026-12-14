/*
 * The smaller calls of origami_display_producer.h: LEDs, a cursor drawn into
 * the pixels, the GPU adapter, a shared-memory name prefix and a sample that
 * waits for its source's retrace. The Rust test next to it is the viewer and
 * sets *stage: 1 to change the LEDs, 2 to mark a line while a retrace is
 * armed, 3 to deliver the retrace. live[0] counts the samples asked for.
 */
#define _POSIX_C_SOURCE 200809L
#include "origami_display_producer.h"

#include <poll.h>
#include <string.h>

enum { W = 32, H = 8 };

struct host {
    OdpHead *head;
    bool armed;
    bool changed;
    volatile uint32_t *live;
};

static void resolve(void *opaque, uint32_t y, uint32_t *dst)
{
    struct host *h = opaque;
    for (uint32_t x = 0; x < W; x++) {
        dst[x] = (y << 8) | x | (y == 1 && h->changed ? 0x10000 : 0);
    }
}

static void on_sample(void *opaque)
{
    struct host *h = opaque;
    h->live[0]++;
    odp_sample(h->head, resolve, NULL, h);
}

static bool on_retrace_armed(void *opaque)
{
    return ((struct host *)opaque)->armed;
}

/* 0 if a bad shm prefix is refused with a reason and a good one is taken. */
int odpt_prefixes(const char *path)
{
    static const char *const bad[] = { "dshm", "/a/b", "/0123456789abcdefghij" };
    char *err;
    OdpConfig cfg;

    for (unsigned i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        memset(&cfg, 0, sizeof cfg);
        cfg.size = sizeof cfg;
        cfg.path = path;
        cfg.listen_fd = -1;
        cfg.shm_prefix = bad[i];
        err = NULL;
        if (odp_new(&cfg, NULL, NULL, &err) != NULL || err == NULL) {
            return 1 + (int)i;
        }
        odp_string_free(err);
    }
    cfg.shm_prefix = "/odpt-";
    OdpProducer *p = odp_new(&cfg, NULL, NULL, NULL);
    if (!p) {
        return 4;
    }
    odp_free(p);
    return 0;
}

int odpt_extras(const char *path, const volatile int *stage, volatile uint32_t *live)
{
    struct host h;
    OdpConfig cfg;
    OdpHeadSpec spec = { .size = sizeof spec, .width = W, .height = H,
                         .refresh_mhz = 60000, .pointer_mode = 2, .label = "extras" };
    OdpHeadOps ops = { .size = sizeof ops, .sample = on_sample,
                       .retrace_armed = on_retrace_armed };
    OdpAdapter adapter = { .size = sizeof adapter, .render_major = 226, .render_minor = 128 };
    int seen = 0;

    memset(&h, 0, sizeof h);
    h.live = live;
    memset(&cfg, 0, sizeof cfg);
    cfg.size = sizeof cfg;
    cfg.path = path;
    cfg.listen_fd = -1;
    OdpProducer *p = odp_new(&cfg, NULL, NULL, NULL);
    if (!p) {
        return 1;
    }
    adapter.device_uuid[0] = 1;
    odp_set_gpu_adapter(p, &adapter);
    odp_set_leds(p, 5);
    h.head = odp_head_add(p, &spec, &ops, &h);
    if (!h.head) {
        odp_free(p);
        return 2;
    }
    odp_head_set_cursor_embedded(h.head, true);
    while (*stage < 5) {
        struct pollfd pfd = { odp_wake_fd(p), POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(p);
        if (*stage >= 4 && seen < 4) {
            odp_head_set_pointer_mode(h.head, 1);
            seen = 4;
        }
        if (*stage >= 1 && seen < 1) {
            odp_set_leds(p, 6);
            seen = 1;
        }
        if (*stage >= 2 && seen < 2) {
            h.armed = true;
            h.changed = true;
            odp_head_mark(h.head, 1, 1);
            seen = 2;
        }
        if (*stage >= 3 && seen < 3) {
            h.armed = false;
            odp_head_retrace(h.head);
            seen = 3;
        }
    }
    odp_head_remove(h.head);
    odp_free(p);
    return 0;
}

/*
 * QEMU's sampling on a running machine: marks wait for a retrace that does not come, and a
 * source that reads back defers its samples. The viewer sets *stage: 1 to make the next
 * sample deferred, then the host changes the mode under it; 2 to turn the retrace off and defer
 * again, then the host marks a line while the sample is deferred. 3 ends. out: samples
 * asked and sampled during stage 2.
 */
struct moded {
    OdpHead *head;
    uint32_t w, h, generation;
    bool armed, defer_next, deferred;
    uint32_t asked;
};

static void mode_resolve(void *opaque, uint32_t y, uint32_t *dst)
{
    struct moded *m = opaque;
    for (uint32_t x = 0; x < m->w; x++) {
        dst[x] = (y << 8) | x | (y == 3 ? m->generation << 16 : 0);
    }
}

static void mode_on_sample(void *opaque)
{
    struct moded *m = opaque;
    m->asked++;
    if (m->defer_next) {
        m->defer_next = false;
        m->deferred = true;
        odp_sample_defer(m->head);
        return;
    }
    odp_sample(m->head, mode_resolve, NULL, m);
}

static bool mode_armed(void *opaque)
{
    return ((struct moded *)opaque)->armed;
}

int odpt_mode_change(const char *path, const volatile int *stage, uint32_t out[2])
{
    struct moded m = { .w = W, .h = H, .armed = true };
    OdpConfig cfg;
    OdpHeadSpec spec = { .size = sizeof spec, .width = W, .height = H,
                         .refresh_mhz = 60000, .label = "mode" };
    OdpHeadOps ops = { .size = sizeof ops, .sample = mode_on_sample,
                       .retrace_armed = mode_armed };
    OdpCounters c0, c1;
    uint32_t asked0 = 0;
    int phase = 0;

    memset(&cfg, 0, sizeof cfg);
    cfg.size = sizeof cfg;
    cfg.path = path;
    cfg.listen_fd = -1;
    OdpProducer *p = odp_new(&cfg, NULL, NULL, NULL);
    if (!p) {
        return 1;
    }
    m.head = odp_head_add(p, &spec, &ops, &m);
    if (!m.head) {
        odp_free(p);
        return 2;
    }
    memset(&c0, 0, sizeof c0);
    c0.size = c1.size = sizeof c0;
    while (*stage < 3) {
        struct pollfd pfd = { odp_wake_fd(p), POLLIN, 0 };
        poll(&pfd, 1, 10);
        odp_dispatch(p);
        if (*stage >= 1 && phase == 0) {
            m.defer_next = true;
            phase = 1;
        }
        if (m.deferred && phase == 1) {
            /* The mode changes while the viewer's request is bound to this sample. */
            m.deferred = false;
            m.w = 48;
            m.h = 12;
            odp_head_set_mode(m.head, m.w, m.h, 60000, 0);
            odp_head_mark(m.head, 0, m.h);
            odp_sample_resume(m.head, mode_resolve, NULL, &m);
            phase = 2;
        }
        if (*stage >= 2 && phase == 2) {
            m.armed = false;
            m.defer_next = true;
            asked0 = m.asked;
            odp_counters(p, &c0);
            phase = 3;
        }
        if (m.deferred && phase == 3) {
            /* The source marks a line while it reads back: the sample takes it. */
            m.deferred = false;
            m.generation++;
            odp_head_mark(m.head, 3, 1);
            odp_sample_resume(m.head, mode_resolve, NULL, &m);
            phase = 4;
        }
    }
    odp_counters(p, &c1);
    out[0] = m.asked - asked0;
    out[1] = (uint32_t)(c1.samples - c0.samples);
    odp_head_remove(m.head);
    odp_free(p);
    return phase == 4 ? 0 : 3;
}
