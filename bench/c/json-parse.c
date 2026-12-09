#include <stdio.h>
#include <string.h>
int main(void) {
    const char *text = "{\"alpha\": [1, 22, 333], \"beta\": {\"gamma\": true}, \"delta\": null}";
    int n = (int)strlen(text);
    long long keys = 0, numbers = 0, depth = 0, max_depth = 0;
    for (int rep = 0; rep < 20000; rep++) {
    keys = 0; numbers = 0; depth = 0; max_depth = 0;
    int in_number = 0;
    for (int i = 0; i < n; i++) {
        unsigned char b = (unsigned char)text[i];
        if (b == 34 && (i == 1 || text[i - 2] == 44 || text[i - 2] == 123)) keys++;
        if (b >= 48 && b <= 57) {
            if (!in_number) { numbers++; in_number = 1; }
        } else in_number = 0;
        if (b == 123 || b == 91) { depth++; if (depth > max_depth) max_depth = depth; }
        if (b == 125 || b == 93) depth--;
    }
    }
    printf("%lld\n", keys * 100 + numbers * 10 + max_depth);
    return 0;
}
