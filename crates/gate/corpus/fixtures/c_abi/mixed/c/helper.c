#include <stdint.h>

extern int32_t rust_mul(int32_t a, int32_t b);

int32_t c_add(int32_t a, int32_t b) { return a + b; }

int32_t c_chain(int32_t a, int32_t b) { return rust_mul(a, b) + c_add(a, b); }
