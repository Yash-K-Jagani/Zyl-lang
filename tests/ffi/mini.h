/* A miniature C library header for the Phase 7 FFI gate. */
#include <stddef.h>

typedef struct MiniPoint {
    int x;
    int y;
} MiniPoint;

int mini_add(int a, int b);
size_t mini_len(const char *s);
void mini_scale(MiniPoint *p, int factor);
MiniPoint mini_swap(MiniPoint p);
