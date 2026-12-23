/* Loaded into a program to see what holds its memory. Linux with glibc only.
 *
 * Counts every allocation, and remembers where some of them came from: all of
 * them at first, then one in so many bytes, so that busy programs stay fast. The
 * editor reads the results while the program runs, from a file both have mapped.
 *
 * crates/core/src/heap.rs knows the same layout. */

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <malloc.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <unwind.h>

#define MAGIC 0x3170616568646b73ull /* skdheap1 */
#define SITES 16384
#define FRAMES 28
#define BUCKETS 65536
#define WAYS 16
#define ROUND 32768 /* samples until we look half as often */

struct site {
    _Atomic uint64_t hash; /* 0: free */
    _Atomic uint64_t ready;
    _Atomic int64_t live_bytes, live_count;
    _Atomic uint64_t all_bytes, all_count;
    uint64_t depth;
    uint64_t frames[FRAMES];
};

struct sample {
    uint32_t site;
    float count; /* how many allocations this one stands for */
    uint64_t bytes;
};

struct shared {
    uint64_t magic;
    _Atomic uint64_t pid;
    _Atomic uint64_t period, samples, dropped;
    _Atomic uint64_t allocated, freed, count; /* bytes, bytes, calls */
    struct site sites[SITES];
    _Atomic uint64_t pointers[BUCKETS][WAYS];
    struct sample taken[BUCKETS][WAYS];
};

/* glibc's own, under the names it keeps for this. */
extern void *__libc_malloc(size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_realloc(void *, size_t);
extern void *__libc_memalign(size_t, size_t);
extern void __libc_free(void *);

static struct shared *shared;
static char maps_path[4096];
/* Inside of our own code, where nothing is counted. */
static __thread int busy __attribute__((tls_model("initial-exec")));
static __thread uint64_t random_state __attribute__((tls_model("initial-exec")));

static uint64_t next_random(void) {
    uint64_t x = random_state;
    if (!x) x = (uintptr_t)&random_state * 0x9e3779b97f4a7c15ull | 1;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    return random_state = x;
}

struct walk {
    uint64_t *frames;
    int depth, skip;
};

static _Unwind_Reason_Code step(struct _Unwind_Context *c, void *arg) {
    struct walk *w = arg;
    uint64_t ip = _Unwind_GetIP(c);
    if (!ip || w->depth == FRAMES) return _URC_END_OF_STACK;
    if (w->skip)
        w->skip--;
    else
        w->frames[w->depth++] = ip;
    return _URC_NO_REASON;
}

static int find_site(const uint64_t *frames, int depth) {
    uint64_t h = 1469598103934665603ull;
    for (int i = 0; i < depth; i++) h = (h ^ frames[i]) * 1099511628211ull;
    h ^= h >> 32;
    if (!h) h = 1;
    for (int n = 0; n < 64; n++) {
        int i = (h + n) % SITES;
        struct site *s = &shared->sites[i];
        uint64_t was = atomic_load(&s->hash);
        if (!was && atomic_compare_exchange_strong(&s->hash, &was, h)) {
            s->depth = depth;
            memcpy(s->frames, frames, depth * sizeof *frames);
            atomic_store(&s->ready, 1);
            return i;
        }
        if (was == h) return i;
    }
    return -1;
}

static _Atomic uint64_t *bucket(void *p, struct sample **taken) {
    uint64_t b = ((uintptr_t)p >> 4) * 0x9e3779b97f4a7c15ull >> 48;
    *taken = shared->taken[b % BUCKETS];
    return shared->pointers[b % BUCKETS];
}

__attribute__((noinline)) static void sample(void *p, uint64_t size, uint64_t period) {
    uint64_t frames[FRAMES];
    /* This function, and malloc or one of its friends. */
    struct walk w = {frames, 0, 2};
    _Unwind_Backtrace(step, &w);
    int site = find_site(frames, w.depth);
    if (site < 0) {
        atomic_fetch_add(&shared->dropped, 1);
        return;
    }
    struct sample s = {site, 1, size};
    if (size < period) {
        s.count = (float)period / (float)size;
        s.bytes = period;
    }
    struct site *at = &shared->sites[site];
    int64_t count = s.count + 0.5f;
    atomic_fetch_add(&at->all_bytes, s.bytes);
    atomic_fetch_add(&at->all_count, count);
    struct sample *taken;
    _Atomic uint64_t *b = bucket(p, &taken);
    for (int i = 0; i < WAYS; i++) {
        uint64_t none = 0;
        if (!atomic_load(&b[i]) && atomic_compare_exchange_strong(&b[i], &none, (uintptr_t)p)) {
            /* Nobody can free it before we return it, so nobody reads this yet. */
            taken[i] = s;
            atomic_fetch_add(&at->live_bytes, s.bytes);
            atomic_fetch_add(&at->live_count, count);
            break;
        }
        if (i == WAYS - 1) atomic_fetch_add(&shared->dropped, 1);
    }
    if (atomic_fetch_add(&shared->samples, 1) % ROUND == ROUND - 1)
        atomic_fetch_add(&shared->period, period);
}

__attribute__((always_inline)) static inline void got(void *p) {
    if (!p || busy || !shared) return;
    uint64_t size = malloc_usable_size(p);
    atomic_fetch_add_explicit(&shared->allocated, size, memory_order_relaxed);
    atomic_fetch_add_explicit(&shared->count, 1, memory_order_relaxed);
    uint64_t period = atomic_load_explicit(&shared->period, memory_order_relaxed);
    if (size && (size >= period || next_random() % period < size)) {
        int e = errno;
        busy = 1;
        sample(p, size, period);
        busy = 0;
        errno = e;
    }
}

static void gone(void *p) {
    if (!p || busy || !shared) return;
    atomic_fetch_add_explicit(&shared->freed, malloc_usable_size(p), memory_order_relaxed);
    struct sample *taken;
    _Atomic uint64_t *b = bucket(p, &taken);
    for (int i = 0; i < WAYS; i++) {
        if (atomic_load_explicit(&b[i], memory_order_acquire) != (uintptr_t)p) continue;
        struct sample s = taken[i];
        struct site *at = &shared->sites[s.site];
        atomic_fetch_sub(&at->live_bytes, s.bytes);
        atomic_fetch_sub(&at->live_count, (int64_t)(s.count + 0.5f));
        atomic_store_explicit(&b[i], 0, memory_order_release);
        return;
    }
}

/* Each of these is what the program calls, so each takes exactly one frame. */
#define OURS __attribute__((visibility("default"), noinline))

OURS void *malloc(size_t n) {
    void *p = __libc_malloc(n);
    got(p);
    return p;
}

OURS void *calloc(size_t n, size_t each) {
    void *p = __libc_calloc(n, each);
    got(p);
    return p;
}

OURS void *realloc(void *old, size_t n) {
    /* It may be handed out again before realloc is back. */
    gone(old);
    void *p = __libc_realloc(old, n);
    got(p ? p : n ? old : NULL);
    return p;
}

OURS void free(void *p) {
    gone(p);
    __libc_free(p);
}

OURS void *memalign(size_t align, size_t n) {
    void *p = __libc_memalign(align, n);
    got(p);
    return p;
}

OURS void *aligned_alloc(size_t align, size_t n) {
    void *p = __libc_memalign(align, n);
    got(p);
    return p;
}

OURS int posix_memalign(void **out, size_t align, size_t n) {
    if (align % sizeof(void *) || !align || align & (align - 1)) return EINVAL;
    void *p = __libc_memalign(align, n);
    if (!p) return ENOMEM;
    got(p);
    *out = p;
    return 0;
}

/* Where the code is, for turning addresses into names afterwards. */
static void save_maps(void) {
    char buf[4096];
    int from = open("/proc/self/maps", O_RDONLY | O_CLOEXEC);
    int to = open(maps_path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    for (ssize_t n; from >= 0 && to >= 0 && (n = read(from, buf, sizeof buf)) > 0;)
        if (write(to, buf, n) < 0) break;
    if (from >= 0) close(from);
    if (to >= 0) close(to);
}

/* A child has its own memory, but would write to our file. */
static void forked(void) { shared = NULL; }

static _Unwind_Reason_Code nothing(struct _Unwind_Context *c, void *arg) {
    (void)c, (void)arg;
    return _URC_NO_REASON;
}

__attribute__((constructor)) static void begin(void) {
    const char *path = getenv("SKEDIT_HEAP");
    if (!path || strlen(path) + 6 > sizeof maps_path) return;
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) return;
    struct shared *s = mmap(NULL, sizeof *s, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (s == MAP_FAILED) return;
    uint64_t nobody = 0;
    if (s->magic != MAGIC || !atomic_compare_exchange_strong(&s->pid, &nobody, getpid())) {
        munmap(s, sizeof *s);
        return;
    }
    strcpy(maps_path, path);
    strcat(maps_path, ".maps");
    pthread_atfork(NULL, NULL, forked);
    /* The first walk sets things up, with malloc. */
    busy = 1;
    _Unwind_Backtrace(nothing, NULL);
    save_maps();
    busy = 0;
    shared = s;
}

__attribute__((destructor)) static void end(void) {
    if (!shared) return;
    busy = 1;
    save_maps();
    busy = 0;
}
