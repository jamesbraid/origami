/*
 * origami_display_producer.h: the C interface of origami-display-producer, the
 * display protocol's producer, for a host that owns the guest's screens.
 * Hand-written; tests/c compiles a program against it and checks the sizes.
 *
 * Threads: every call is on the host's thread, the one that calls
 * odp_dispatch, except odp_head_mark, which any thread may call. The library
 * runs one thread of its own for the sockets, and never calls the host from
 * it: host callbacks run inside odp_dispatch, with no library lock held, so
 * a callback may call back in (a sample callback calls odp_sample).
 *
 * Structs: each starts with its size. A caller built against an older header
 * passes a shorter struct and gets zero (the default) for the newer fields.
 * Zero in a limit means the library's default.
 *
 * Failure: every entry point catches a Rust panic. After one the producer
 * closes its viewers with ERROR INTERNAL, logs through OdpHostOps.log, and
 * ignores every further call; the host keeps running.
 *
 * Not built yet: board-GPU kinds (images, compose, adapters), wide pictures,
 * LEDs, pointer-steering state and the guest-time callback. They arrive as
 * new fields at the end of a struct or as new functions.
 */
#ifndef ORIGAMI_DISPLAY_PRODUCER_H
#define ORIGAMI_DISPLAY_PRODUCER_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct OdpProducer OdpProducer;
typedef struct OdpHead OdpHead;
struct AHardwareBuffer;

/* Handles: ownership moves to the callee, which closes or releases it. A
 * handle the callee refuses is left with the caller. */
enum {
    ODP_HANDLE_NONE,
    ODP_HANDLE_FD,
    ODP_HANDLE_WIN32,
    ODP_HANDLE_MACH,
    ODP_HANDLE_AHB,
};

typedef struct OdpHandle {
    uint32_t type;
    uint32_t reserved;
    union {
        int32_t fd;
        void *win32;
        uint32_t mach_port;
        struct AHardwareBuffer *ahb;
    } u;
} OdpHandle;

/* Lifecycle. */
typedef struct OdpConfig {
    uint32_t size;
    const char *path;            /* a socket path to bind, or NULL to use listen_fd */
    int32_t listen_fd;           /* -1: none. Else an inherited listening socket, owned from
                                  * here; 0 is descriptor 0, not unset, so a zeroed config needs
                                  * a path. Not both; a refused descriptor stays open. */
    uint32_t max_viewers;
    uint32_t heads;              /* head capacity */
    uint32_t max_sets_per_head;
    uint64_t max_head_bytes;
    uint64_t max_retained_bytes;
    const uint32_t *allow_uids;  /* users besides this one that may connect */
    uint32_t n_allow_uids;
    uint32_t steering;           /* 0 off, 1 or 2 on (a viewer opts in) */
    uint32_t test;               /* offer the qemu.test extension */
    uint32_t fault;              /* ODP_FAULT_*: make a GPU kind fail, for tests */
    uint32_t fault_after;        /* GPU frames sent before it starts; 0: at a start point */
} OdpConfig;

enum {
    ODP_FAULT_NONE,
    ODP_FAULT_ALLOCATE,
    ODP_FAULT_FILL,
    ODP_FAULT_CARRIAGE,
    ODP_FAULT_UNUSABLE,
};

enum { ODP_LOG_INFO, ODP_LOG_WARN };

enum {
    ODP_INPUT_KEY = 1, /* code, down */
    ODP_INPUT_BUTTON,  /* code is the button, down */
    ODP_INPUT_REL,     /* x, y are the deltas */
    ODP_INPUT_ABS,     /* x, y are the position */
    ODP_INPUT_SYNC,    /* the end of a viewer's report */
};

typedef struct OdpInputEvent {
    uint32_t size;
    uint32_t kind;
    uint32_t head;
    uint32_t code;
    uint32_t down;
    int32_t x;
    int32_t y;
} OdpInputEvent;

typedef struct OdpHostOps {
    uint32_t size;
    void (*log)(void *opaque, uint32_t level, const char *text);
    void (*input)(void *opaque, uint32_t head, const OdpInputEvent *ev);
    /* A head's path was chosen at a start point. kind is 1 for shared memory
     * or a GPU kind; reason is the contract's reason code, 0 for none. */
    void (*trace)(void *opaque, uint32_t viewer, uint32_t head, uint32_t kind, uint32_t reason);
} OdpHostOps;

/* A producer on the socket in cfg. NULL on failure, with the reason in *err
 * (free it with odp_string_free) when err is not NULL. ops and opaque stay
 * valid until odp_free. */
OdpProducer *odp_new(const OdpConfig *cfg, const OdpHostOps *ops, void *opaque, char **err);
/* Closes the viewers with ERROR SHUTDOWN and removes the socket path. Remove
 * the heads first. */
void odp_free(OdpProducer *p);
void odp_string_free(char *s);

/* Main-loop integration. POSIX: poll odp_wake_fd for readable and call
 * odp_dispatch. odp_wake_fd is -1 elsewhere. */
int odp_wake_fd(OdpProducer *p);
void odp_dispatch(OdpProducer *p);

/* Heads and modes. */
enum {
    ODP_HEAD_UNSUPPORTED = 1, /* the head exists but has no mode the viewer can show */
    ODP_MODE_WIDE = 2,        /* accepted and ignored: no wide pictures yet */
};

typedef struct OdpHeadSpec {
    uint32_t size;
    uint32_t width, height;
    uint32_t refresh_mhz;
    uint32_t pointer_mode;       /* 0 or 1 absolute, 2 relative, 3 steered */
    uint32_t source_index;
    uint32_t flags;              /* ODP_HEAD_* */
    const char *label;           /* NULL: "head" */
} OdpHeadSpec;

typedef struct OdpHeadOps {
    uint32_t size;
    /* A viewer wants a picture: begin a sample. Call odp_sample from here or
     * later (odp_sample_defer first, if the source reads back). Required. */
    void (*sample)(void *head);
} OdpHeadOps;

/* NULL on failure (the reason goes to OdpHostOps.log): no room for another
 * head, a spec or ops that is too small, or a side above 16384. A removed
 * head's slot is reused. head is passed back to the ops. */
OdpHead *odp_head_add(OdpProducer *p, const OdpHeadSpec *spec, const OdpHeadOps *ops, void *head);
void odp_head_remove(OdpHead *h);
/* A new mode is a start point: viewers get it, then a first frame. A side
 * above 16384 is refused and the mode stays. */
void odp_head_set_mode(OdpHead *h, uint32_t width, uint32_t height, uint32_t refresh_mhz,
                       uint32_t flags);

/* Samples. Rows are 0xXXRRGGBB words, width of them per row. */
typedef void (*OdpResolveRow)(void *opaque, uint32_t y, uint32_t *dst);
/* Any thread: lines first .. first + count - 1 changed. */
void odp_head_mark(OdpHead *h, uint32_t first, uint32_t count);
/* Call resolve for each marked line and publish the result. resolve10 is for
 * wide pictures: pass NULL. A NULL resolve publishes no change. */
void odp_sample(OdpHead *h, OdpResolveRow resolve, OdpResolveRow resolve10, void *opaque);
void odp_sample_defer(OdpHead *h);
void odp_sample_resume(OdpHead *h, OdpResolveRow resolve, OdpResolveRow resolve10, void *opaque);

/* Cursor. A zero size or NULL argb hides the image; sides above 256 are dropped. */
void odp_head_cursor_define(OdpHead *h, uint32_t width, uint32_t height, int32_t hot_x,
                            int32_t hot_y, const uint32_t *argb);
void odp_head_cursor_move(OdpHead *h, int32_t x, int32_t y, bool on);
/* Where the guest drew its cursor, for pointer steering: kind 1 hot spot,
 * 2 the glyph's corner, 0 none. */
void odp_head_guest_cursor(OdpHead *h, uint32_t kind, int32_t x, int32_t y);

/* Counters for the device's read-only properties. Set out->size to
 * sizeof(OdpCounters); a field out->size ends inside, and any past it, are
 * left alone. */
typedef struct OdpCounters {
    uint32_t size;
    uint64_t samples;
    uint64_t publishes;
    uint64_t frames_sent;
    uint64_t frames_acked;
    uint64_t frames_replaced;
    uint64_t gpu_buffer_failures;
    uint64_t path_fallbacks;
} OdpCounters;

void odp_counters(OdpProducer *p, OdpCounters *out);

#ifdef __cplusplus
}
#endif

#endif
