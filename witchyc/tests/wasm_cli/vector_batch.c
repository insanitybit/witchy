#include <stddef.h>
#include <sys/mman.h>
#include <unistd.h>

typedef unsigned char Byte;
typedef void Kernel(Byte *, size_t, const Byte *, const Byte *);
extern Kernel classify32, classify64;

static Byte *guarded(size_t page) {
    Byte *p = mmap(0, page * 2, PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANON, -1, 0);
    if (p == MAP_FAILED || mprotect(p + page, page, PROT_NONE)) return 0;
    return p;
}

static int check_batch(void) {
    size_t page = sysconf(_SC_PAGESIZE);
    Byte *a = guarded(page), *b = guarded(page), *out = guarded(page);
    if (!a || !b || !out) return 1;
    unsigned state = 12345;
    for (size_t i = 0; i < page; i++) {
        state = state * 1664525u + 1013904223u;
        a[i] = state >> 24;
        b[i] = state >> 16;
    }
    for (size_t width = 32; width <= 64; width *= 2) {
        Kernel *kernel = width == 32 ? classify32 : classify64;
        kernel(0, 0, 0, 0);
        for (size_t count = 1; count <= 7; count++) {
            for (size_t pad = 0; pad < 64; pad++) {
                size_t n = width * count;
                Byte *x = a + page - n - pad;
                Byte *y = b + page - n - (pad * 7 % 64);
                Byte *z = out + page - n - pad;
                z[-1] = 76;
                if (pad) z[n] = 99;
                kernel(z, count, x, y);
                if (z[-1] != 76 || (pad && z[n] != 99)) return 2;
                for (size_t j = 0; j < n; j++) {
                    Byte expected = x[j] > y[j] ? x[j] : 0;
                    if (z[j] != expected) return 3;
                }
            }
        }
        Byte saved[64];
        __builtin_memcpy(saved, a, width);
        kernel(a, 1, a, b);
        for (size_t i = 0; i < width; i++)
            if (a[i] != (saved[i] > b[i] ? saved[i] : 0)) return 4;
    }
    munmap(a, page * 2);
    munmap(b, page * 2);
    munmap(out, page * 2);
    return 0;
}
