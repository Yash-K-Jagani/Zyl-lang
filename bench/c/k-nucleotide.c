#include <stdio.h>
int main(void) {
    unsigned char seq[8192] = {0};
    long long state = 12345;
    for (int i = 0; i < 8192; i++) {
        state = (state * 1103515245LL + 12345) % 2147483648LL;
        seq[i] = (unsigned char)((state / 65536) % 4);
    }
    long long c0 = 0, c1 = 0, c2 = 0, c3 = 0;
    for (int k = 0; k + 2 < 8192; k++) {
        int code = seq[k] * 16 + seq[k + 1] * 4 + seq[k + 2];
        if (code == 0) c0++;
        else if (code == 57) c1++;
        else if (code == 27) c2++;
        else if (code == 60) c3++;
    }
    printf("%lld\n", c0 * 31 + c1 * 17 + c2 * 13 + c3 * 7);
    return 0;
}