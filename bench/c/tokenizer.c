#include <stdio.h>
int main(void) {
    unsigned char bytes[8192];
    long long state = 4242;
    for (int i = 0; i < 8192; i++) {
        state = (state * 1103515245LL + 12345) % 2147483648LL;
        long long v = (state / 65536) % 100;
        if (v < 15) bytes[i] = 32;
        else if (v < 40) bytes[i] = (unsigned char)(48 + v % 10);
        else bytes[i] = (unsigned char)(97 + v % 26);
    }
    long long tokens = 0, letters = 0, digits = 0;
    int in_token = 0;
    for (int k = 0; k < 8192; k++) {
        unsigned char b = bytes[k];
        int is_letter = b >= 97 && b <= 122;
        int is_digit = b >= 48 && b <= 57;
        if (is_letter) letters++;
        if (is_digit) digits++;
        if (is_letter || is_digit) {
            if (!in_token) { tokens++; in_token = 1; }
        } else in_token = 0;
    }
    printf("%lld\n", tokens * 1000000 + letters * 1000 + digits);
    return 0;
}