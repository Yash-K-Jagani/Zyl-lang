#include <stdio.h>
int main(void) {
    double px[4] = {1.0, -1.0, 0.5, -0.5};
    double py[4] = {0.0, 0.0, 1.0, -1.0};
    double vx[4] = {0};
    double vy[4] = {0};
    for (int step = 0; step < 20000; step++) {
        for (int i = 0; i < 4; i++) {
            for (int j = i + 1; j < 4; j++) {
                double dx = px[i] - px[j];
                double dy = py[i] - py[j];
                double f = 1.0 / (dx * dx + dy * dy + 0.01);
                vx[i] -= dx * f * 0.001;
                vy[i] -= dy * f * 0.001;
                vx[j] += dx * f * 0.001;
                vy[j] += dy * f * 0.001;
            }
        }
        for (int k = 0; k < 4; k++) {
            px[k] += vx[k] * 0.01;
            py[k] += vy[k] * 0.01;
        }
    }
    double e = (vx[0] * vx[0] + vy[0] * vy[0] + vx[1] * vx[1] + vy[1] * vy[1] + vx[2] * vx[2] + vy[2] * vy[2] + vx[3] * vx[3] + vy[3] * vy[3] + px[0] + py[3]) * 1000000.0;
    printf("%lld\n", (long long)e);
    return 0;
}