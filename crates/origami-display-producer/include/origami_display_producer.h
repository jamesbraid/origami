/*
 * origami_display_producer.h: the C interface of origami-display-producer, the
 * display protocol's producer, for a host that owns the guest's screens.
 * Hand-written; tests/c compiles a program against it and checks the sizes.
 *
 * Threads: calls are on the host's thread, the one that calls odp_dispatch, except
 * odp_head_mark, odp_head_mark_bits and odp_compose_done, which any thread may
 * call. Callbacks run inside odp_dispatch; image_new and compose hold the lock.
 *
 * Structs start with their size; a shorter one from an older header gets zero
 * (the default) for newer fields. Zero in a limit means the library's default.
 *
 * A Rust panic is caught: the producer closes its viewers with ERROR INTERNAL,
 * logs through OdpHostOps.log, and ignores further calls; the host keeps running.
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
    uint32_t steering;           /* 0 off; 1 publishes the guest's cursor for a viewer that
                                  * follows it; 2 also closes the loop, steering a viewer's
                                  * absolute position by relative motion (needs
                                  * odp_head_set_steerable and odp_head_guest_cursor) */
    uint32_t test;               /* offer the qemu.test extension */
    uint32_t fault;              /* ODP_FAULT_*: make a GPU kind fail, for tests */
    uint32_t fault_after;        /* GPU frames sent before it starts; 0: at a start point */
    const char *shm_prefix;      /* where the OS names shared memory (macOS): "/" and a name
                                  * of up to 18 bytes; NULL: "/dshm-". Ignored with memfd. */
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
     * or a GPU kind; reason is the contract's reason code, 0 for none. A viewer
     * that never offered GPU buffers is traced too, as kind 1 with reason 0. */
    void (*trace)(void *opaque, uint32_t viewer, uint32_t head, uint32_t kind, uint32_t reason);
    /* Guest time in nanoseconds. Input limits (4096 counts of motion and 64
     * wheel notches per 10 ms), the steering loop's timers and FRAME.guest_ns
     * run on it; without it there are no limits and the loop uses the host's
     * clock. Called from odp_dispatch and the odp_ calls that sample or move
     * the cursor. */
    uint64_t (*guest_ns)(void *opaque);
    /* A qemu.test stimulus, only with OdpConfig.test. With it the host owns the
     * test heads and every picture, cursor and mode a stimulus asks for, and
     * calls odp_ for them; without it a stimulus does nothing. Runs in
     * odp_dispatch, before the answers to the test viewer's later STATS and
     * CONTROL are sent. */
    void (*stimulus)(void *opaque, uint32_t head, uint32_t kind, uint64_t seed,
                     uint32_t step, uint32_t arg);
    /* qemu.test control 4: make the head's next mark come from another thread,
     * with micros between its odp_head_mark_bits and its odp_head_mark(h, 0, 0). */
    void (*delay_next_mark)(void *opaque, uint32_t head, uint32_t micros);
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
/* Windows: wait on this HANDLE instead; it belongs to the producer and is signalled
 * while odp_dispatch has work. NULL elsewhere. */
void *odp_wake_event(OdpProducer *p);

/* Heads and modes. */
enum {
    ODP_HEAD_UNSUPPORTED = 1, /* the head exists but has no mode the viewer can show */
    ODP_MODE_WIDE = 2,        /* odp_head_set_mode: the head carries 10 bits per channel */
    ODP_HEAD_FRESH = 4,       /* odp_head_add: a number no earlier head had; without it
                               * a removed head's number is reused */
};

typedef struct OdpHeadSpec {
    uint32_t size;
    uint32_t width, height;
    uint32_t refresh_mhz;
    uint32_t pointer_mode;       /* 0 or 1 absolute, 2 relative, 3 steered; odp_head_set_pointer_mode changes it */
    uint32_t source_index;
    uint32_t flags;              /* ODP_HEAD_* */
    const char *label;           /* NULL: "head" */
} OdpHeadSpec;

/* What image_new fills in for one image, whose handle (and Windows fence) move
 * to the library when image_new returns true. handle is a dma-buf descriptor
 * (kind 2, ODP_HANDLE_FD), a Windows shared buffer (kind 4, ODP_HANDLE_WIN32)
 * or an IOSurface's Mach send right (kind 5, ODP_HANDLE_MACH). Pixels are XRGB8888
 * (fourcc 0x34325258), stride bytes a row. */
typedef struct OdpImage {
    uint32_t size;
    uint32_t width, height;
    uint32_t stride;
    uint32_t fourcc;
    uint32_t reserved;
    uint64_t modifier;           /* dma-buf: 0, linear */
    uint64_t adapter_luid;       /* Windows: the adapter's LUID, high part first */
    OdpHandle handle;
    OdpHandle fence;             /* Windows: the shared fence, or ODP_HANDLE_NONE */
} OdpImage;

typedef struct OdpHeadOps {
    uint32_t size;
    /* A viewer wants a picture: begin a sample. Call odp_sample from here or
     * later (odp_sample_defer first, if the source reads back). Required. */
    void (*sample)(void *head);
    /* Whether a retrace will come to pace the next sample the marks call for
     * (false while the machine is stopped). If so the sample waits for
     * odp_head_retrace; a viewer's SAMPLE_NOW does not wait. NULL: never. */
    bool (*retrace_armed)(void *head);
    /* Board-GPU heads only; NULL for the rest. image_new and compose run on the
     * host's thread inside odp_dispatch or another odp_ call, with the library's
     * lock held: they must not call odp_* (odp_compose_done excepted). */
    /* Make image id of kind (the storage class: 2 dma-buf, 4 D3D12, 5 IOSurface) for
     * the head's mode. On false, *why may point at a string that stays valid until
     * image_new returns, which the library copies. */
    bool (*image_new)(void *head, uint32_t id, uint32_t kind, uint32_t width, uint32_t height,
                      OdpImage *out, const char **why);
    /* No viewer holds image id and no compose uses it: destroy it. Runs inside
     * odp_dispatch with no library lock held. Not called once the head is removed:
     * free the head's images then. */
    void (*image_free)(void *head, uint32_t id);
    /* Start composing the head's picture, overlays included, into image id, and
     * call odp_compose_done(token, result) when it ends. No deadline: a lost answer
     * freezes the head until its mode changes. False: it failed, ending the
     * viewer's connection; to refuse for now, return true and answer ODP_COMPOSE_REFUSED. */
    bool (*compose)(void *head, uint32_t id, uint64_t token);
} OdpHeadOps;

/* NULL on failure (the reason goes to OdpHostOps.log): no room for another
 * head, a spec or ops that is too small, or a side above 16384. A removed
 * head's slot is reused. head is passed back to the ops. */
OdpHead *odp_head_add(OdpProducer *p, const OdpHeadSpec *spec, const OdpHeadOps *ops, void *head);
void odp_head_remove(OdpHead *h);
/* The head's number as viewers know it (HEAD.head, the head of an input event
 * or a stimulus). A removed head's number goes to the next head added. */
uint32_t odp_head_index(const OdpHead *h);
/* A new mode is a start point: viewers get it, then a first frame, which also serves a
 * SAMPLE_NOW that waited on the old mode. A side above 16384 is refused and the mode stays. */
void odp_head_set_mode(OdpHead *h, uint32_t width, uint32_t height, uint32_t refresh_mhz,
                       uint32_t flags);

/* The board's GPU for a head: whether its images can be made and composed. A
 * head starts at NONE (no GPU source: viewers get shared memory). */
enum {
    ODP_GPU_NONE,
    ODP_GPU_OPENING,   /* still opening: viewers get shared memory, then are told */
    ODP_GPU_READY,
    ODP_GPU_UNUSABLE,  /* a viewer on its images has its connection ended */
};
void odp_head_set_gpu(OdpHead *h, uint32_t state);

/* Samples. Rows are 0xXXRRGGBB words, width of them per row. */
typedef void (*OdpResolveRow)(void *opaque, uint32_t y, uint32_t *dst);
/* Any thread: lines first .. first + count - 1 changed. With count 0 only
 * the producer is told that marks are waiting. */
void odp_head_mark(OdpHead *h, uint32_t first, uint32_t count);
/* Any thread: the bits of odp_head_mark without telling the producer, so a mark
 * can arrive in two steps (odp_head_mark(h, 0, 0) is the second). */
void odp_head_mark_bits(OdpHead *h, uint32_t first, uint32_t count);
/* The source's retrace fired, or its timer stopped: a sample that waited for it goes. */
void odp_head_retrace(OdpHead *h);
/* The head's source carries 10 bits per channel (or 8 again), as ODP_MODE_WIDE
 * says with a mode. A viewer that can draw XB30 gets it, and the change of
 * depth is a new mode for that viewer. */
void odp_head_set_wide(OdpHead *h, bool wide);
/* Call resolve for each marked line and publish the result. resolve10 is for a
 * head that carries 10 bits: it fills x2b10g10r10 words (red low), and the
 * 8-bit picture is their top 8 bits, so resolve is not called then. Called with
 * resolve only, a wide head's wide viewers get no frames. A NULL resolve
 * publishes no change. */
void odp_sample(OdpHead *h, OdpResolveRow resolve, OdpResolveRow resolve10, void *opaque);
/* Begin a sample now, for a source that reads back first; resume takes the lines marked
 * until then. A mode change outdates it: resume samples the new mode instead. */
void odp_sample_defer(OdpHead *h);
void odp_sample_resume(OdpHead *h, OdpResolveRow resolve, OdpResolveRow resolve10, void *opaque);
/* A compose's result: OK, the image is the picture; FAILED ends the viewer's connection
 * with ERROR GPU_BUFFERS; REFUSED (a mode change under way) is no error: the previous
 * picture stands and a sample composes again one refresh period later, with no new request. 0 and 1 are the old false and true. */
enum {
    ODP_COMPOSE_FAILED,
    ODP_COMPOSE_OK,
    ODP_COMPOSE_REFUSED,
};
/* Any thread: the compose begun under token ended (why may be NULL). The result takes
 * effect at the host's next odp_dispatch. A sample on a board head waits for it, so the
 * board's marks must reach the library through odp_head_mark and odp_sample (resolve may
 * be NULL). */
void odp_compose_done(OdpProducer *p, uint64_t token, uint32_t result, const char *why);
/* Whether any viewer reads the head's CPU frame: false while the head has a GPU source
 * and every viewer is lent images, so the host may skip the CPU resolve. When it turns
 * true the frame may be stale: mark every line. */
bool odp_head_cpu_wanted(const OdpHead *h);

/* Cursor. A zero size or NULL argb hides the image; sides above 256 are dropped. */
void odp_head_cursor_define(OdpHead *h, uint32_t width, uint32_t height, int32_t hot_x,
                            int32_t hot_y, const uint32_t *argb);
void odp_head_cursor_move(OdpHead *h, int32_t x, int32_t y, bool on);
/* Where the guest drew its cursor, for pointer steering: kind 1 hot spot,
 * 2 the glyph's corner, 0 none. */
void odp_head_guest_cursor(OdpHead *h, uint32_t kind, int32_t x, int32_t y);
/* The source reports odp_head_guest_cursor, so a viewer's absolute position can
 * be steered to (steering 2); a viewer on steering version 2 is told. */
void odp_head_set_steerable(OdpHead *h, bool steerable);
/* The guest's pointer device is now absolute (1), relative (2) or steered (3), as a tablet
 * or vmmouse turning on does: viewers get a new HEAD, with no mode change. 0 means 1. */
void odp_head_set_pointer_mode(OdpHead *h, uint32_t mode);
/* The source draws its cursor into the pixels it resolves: FRAMEs say so. */
void odp_head_set_cursor_embedded(OdpHead *h, bool embedded);
/* The keyboard LEDs the guest shows, sent to every viewer. */
void odp_set_leds(OdpProducer *p, uint32_t leds);

/* The adapter the board's GPU images live on, for viewers to match against
 * their own: a viewer on another adapter gets shared memory. An all-zero device
 * UUID is ignored; until it is set images are lent to any viewer. */
typedef struct OdpAdapter {
    uint32_t size;
    uint8_t device_uuid[16];
    uint8_t driver_uuid[16];
    uint32_t render_major;
    uint32_t render_minor;
    uint64_t luid;               /* Windows: the adapter's LUID */
} OdpAdapter;
void odp_set_gpu_adapter(OdpProducer *p, const OdpAdapter *a);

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
