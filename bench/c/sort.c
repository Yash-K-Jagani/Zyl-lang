#include <stdio.h>
int main(void) {
    long long a[2048];
    long long state = 999;
    for (int i = 0; i < 2048; i++) {
        state = (state * 1103515245LL + 12345) % 2147483648LL;
        a[i] = (state / 65536) % 100000;
    }
    for (int x = 1; x < 2048; x++) {
        long long v = a[x];
        int j = x - 1;
        while (j >= 0 && a[j] > v) { a[j + 1] = a[j]; j--; }
        a[j + 1] = v;
    }
    long long total = 0;
    for (int k = 0; k < 2048; k++) total = (total + a[k] * (k + 1)) % 1000000007LL;
    printf("%lld\n", total);
    return 0;
}