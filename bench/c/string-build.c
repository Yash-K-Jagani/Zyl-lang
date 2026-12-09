#include <stdio.h>
#include <string.h>
int main(void) {
    unsigned char buf[16384] = {0};
    int len = 0;
    long long checksum = 0;
    for (int n = 0; n < 2000; n++) {
        char tmp[16];
        int m = snprintf(tmp, sizeof tmp, "%d", n);
        for (int k = 0; k < m; k++) {
            buf[len] = (unsigned char)tmp[k];
            checksum = (checksum + (long long)tmp[k] * (len + 1)) % 1000000007LL;
            len++;
        }
    }
    printf("%lld\n", (long long)len * 1000003 + checksum);
    return 0;
}