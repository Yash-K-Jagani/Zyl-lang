#include <stdio.h>
static double a(int i, int j) {
    int n = (i + j) * (i + j + 1) / 2;
    return 1.0 / (double)(n + i + 1);
}
int main(void) {
    double u[32], v[32];
    for (int i = 0; i < 32; i++) u[i] = 1.0;
    double estimate = 0.0;
    for (int it = 0; it < 500; it++) {
        for (int i = 0; i < 32; i++) {
            double sum = 0.0;
            for (int j = 0; j < 32; j++) sum += a(i, j) * u[j];
            v[i] = sum;
        }
        double vsum = 0.0, usum = 0.0;
        for (int k = 0; k < 32; k++) { vsum += v[k]; usum += u[k]; }
        estimate = vsum / usum;
        for (int m = 0; m < 32; m++) u[m] = v[m] / vsum;
    }
    printf("%lld\n", (long long)(estimate * 1000000.0));
    return 0;
}