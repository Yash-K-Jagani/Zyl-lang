#include <stdio.h>
#define MODULUS 1000000007LL
static long long walk(int depth, long long seed) {
    if (depth == 0) return seed;
    return (walk(depth - 1, (seed * 2 + 1) % MODULUS)
          + walk(depth - 1, (seed * 2 + 2) % MODULUS)) % MODULUS;
}
int main(void) {
    long long total = 0;
    for (int d = 0; d <= 20; d++) total = (total + walk(d, 1)) % MODULUS;
    printf("%lld\n", total);
    return 0;
}