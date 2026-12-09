#include <stdio.h>
int main(void) {
    static double a[16384], b[16384], c[16384];
    for (int i = 0; i < 128; i++)
        for (int j = 0; j < 128; j++) {
            a[i * 128 + j] = ((i * 7 + j * 13) % 17) * 0.25;
            b[i * 128 + j] = ((i * 11 + j * 5) % 13) * 0.5;
        }
    for (int x = 0; x < 128; x++)
        for (int y = 0; y < 128; y++) {
            double sum = 0.0;
            for (int k = 0; k < 128; k++) sum += a[x * 128 + k] * b[k * 128 + y];
            c[x * 128 + y] = sum;
        }
    double total = (c[0] + c[16383] + c[8192]) * 1000000.0;
    printf("%lld\n", (long long)total);
    return 0;
}