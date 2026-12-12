/* A miniature C library for the Phase 7 FFI gate: built as a shared
 * library by the driver test (never checked in as a binary), then
 * linked into a Zyl program through --link-lib / ZYL_LINK_LIBS. */
#include "mini.h"
#include <string.h>

int mini_add(int a, int b) {
    return a + b;
}

size_t mini_len(const char *s) {
    return strlen(s);
}

void mini_scale(MiniPoint *p, int factor) {
    p->x *= factor;
    p->y *= factor;
}

MiniPoint mini_swap(MiniPoint p) {
    MiniPoint tmp = p;
    p.x = tmp.y;
    p.y = tmp.x;
    return p;
}
