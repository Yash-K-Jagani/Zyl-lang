#include <stdio.h>
static long long fact(int n) {
    long long r = 1;
    for (int i = 2; i <= n; i++) r *= i;
    return r;
}
int main(void) {
    long long checksum = 0;
    for (long long r = 0; r < 50000; r++) {
        long long avail[9] = {0,1,2,3,4,5,6,7,8};
        long long perm[9] = {0};
        long long rest = r;
        for (int i = 0; i < 9; i++) {
            long long f = fact(8 - i);
            long long idx = rest / f;
            rest %= f;
            perm[i] = avail[idx];
            for (int k = (int)idx; k < 8 - i; k++) avail[k] = avail[k + 1];
        }
        long long flips = 0;
        while (perm[0] != 0) {
            long long top = perm[0];
            for (long long lo = 0, hi = top; lo < hi; lo++, hi--) {
                long long tmp = perm[lo]; perm[lo] = perm[hi]; perm[hi] = tmp;
            }
            flips++;
        }
        if (r % 2 == 0) checksum += flips; else checksum -= flips;
    }
    printf("%lld\n", checksum);
    return 0;
}
