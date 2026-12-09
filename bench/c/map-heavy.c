#include <stdio.h>
int main(void) {
    static long long keys[4096], vals[4096];
    for (int i = 0; i < 4096; i++) keys[i] = -1;
    for (long long i = 0; i < 20000; i++) {
        long long key = (i * 2654435761LL) % 100000;
        int slot = (int)(key % 4096);
        int probes = 0;
        while (keys[slot] != -1 && keys[slot] != key && probes < 4096) {
            slot = (slot + 1) % 4096;
            probes++;
        }
        keys[slot] = key;
        vals[slot] = i;
    }
    long long total = 0;
    for (long long j = 0; j < 20000; j++) {
        long long key = (j * 2654435761LL) % 100000;
        int slot = (int)(key % 4096);
        int probes = 0;
        while (keys[slot] != key && probes < 4096) {
            slot = (slot + 1) % 4096;
            probes++;
        }
        if (keys[slot] == key) total = (total + vals[slot]) % 1000000007LL;
    }
    printf("%lld\n", total);
    return 0;
}