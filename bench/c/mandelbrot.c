#include <stdio.h>
int main(void) {
    long long count = 0;
    for (int y = 0; y < 600; y++) {
        for (int x = 0; x < 600; x++) {
            double cx = x * 0.015 - 2.2;
            double cy = y * 0.015 - 1.5;
            double zr = 0.0, zi = 0.0;
            int iter = 0;
            while (iter < 80 && zr * zr + zi * zi < 4.0) {
                double next_r = zr * zr - zi * zi + cx;
                zi = 2.0 * zr * zi + cy;
                zr = next_r;
                iter++;
            }
            if (iter == 80) count++;
        }
    }
    printf("%lld\n", count);
    return 0;
}