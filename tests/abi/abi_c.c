#include <stdint.h>
#include <stdio.h>

typedef struct { uint8_t a; uint8_t b; uint8_t c; } S3;
typedef struct { int32_t a; float b; } Mixed8;
typedef struct { float x; float y; } Vec2f;
typedef struct { double d; int32_t a; int32_t b; } SseInt16;
typedef struct { int64_t a; double d; } IntSse16;
typedef struct { double a; double b; } SseSse16;
typedef struct { int64_t a; uint8_t b; } Padded16;
typedef struct { int64_t a; int64_t b; uint8_t c; } Big24;

// Implemented in Artha (C -> Artha direction!)
extern Mixed8 artha_make_mixed8(int32_t a, float b);
extern Vec2f artha_add_vec2f(Vec2f a, Vec2f b);
extern SseInt16 artha_swap_si16(SseInt16 s);
extern IntSse16 artha_make_is16(int64_t a, double d);
extern SseSse16 artha_scale_ss16(SseSse16 s, double k);
extern Big24 artha_make_big24(int64_t a, int64_t b, uint8_t c);
extern int64_t artha_sum_many(
    int64_t a0, int64_t a1, int64_t a2, int64_t a3,
    int64_t a4, IntSse16 straddle, int64_t a6, int64_t a7);
extern double artha_sum_f64_10(
    double f0, double f1, double f2, double f3, double f4,
    double f5, double f6, double f7, double f8, double f9);
extern int32_t artha_call_c_suite(void);

// Implemented in C (Artha -> C direction!)
S3 c_roundtrip_s3(S3 s) { S3 r = { (uint8_t)(s.a + 1), (uint8_t)(s.b + 2), (uint8_t)(s.c + 3) }; return r; }
Mixed8 c_bump_mixed8(Mixed8 m) { Mixed8 r = { m.a + 10, m.b + 2.5f }; return r; }
Vec2f c_add_vec2f(Vec2f a, Vec2f b) { Vec2f r = { a.x + b.x, a.y + b.y }; return r; }
Padded16 c_pad16(Padded16 p) { Padded16 r = { p.a * 3, (uint8_t)(p.b + 7) }; return r; }
Big24 c_bump_big24(Big24 x) { Big24 r = { x.a + 100, x.b + 200, (uint8_t)(x.c + 5) }; return r; }
SseInt16 c_check_si16(SseInt16 s) { SseInt16 r = { s.d * 2.0, s.a + 1, s.b + 2 }; return r; }
int64_t c_straddle(int64_t a0, int64_t a1, int64_t a2, int64_t a3, int64_t a4, IntSse16 s, int64_t a6) {
    return a0 + a1 + a2 + a3 + a4 + s.a + (int64_t)s.d + a6;
}

int main(void) {
    // Verify C -> Artha across all SysV AMD64 classes:
    Mixed8 m = artha_make_mixed8(7, 3.5f);
    if (m.a != 7 || m.b != 3.5f) { fprintf(stderr, "fail mixed8\n"); return 1; }

    Vec2f v = artha_add_vec2f((Vec2f){1.25f, 2.5f}, (Vec2f){3.75f, 4.5f});
    if (v.x != 5.0f || v.y != 7.0f) { fprintf(stderr, "fail vec2f\n"); return 2; }

    SseInt16 si = artha_swap_si16((SseInt16){4.5, 11, 22});
    if (si.d != 9.0 || si.a != 22 || si.b != 11) { fprintf(stderr, "fail si16\n"); return 3; }

    IntSse16 is = artha_make_is16(123456789LL, 6.25);
    if (is.a != 123456789LL || is.d != 6.25) { fprintf(stderr, "fail is16\n"); return 4; }

    SseSse16 ss = artha_scale_ss16((SseSse16){2.0, 5.0}, 3.0);
    if (ss.a != 6.0 || ss.b != 15.0) { fprintf(stderr, "fail ss16\n"); return 5; }

    Big24 b = artha_make_big24(1111LL, 2222LL, 42);
    if (b.a != 1111LL || b.b != 2222LL || b.c != 42) { fprintf(stderr, "fail big24\n"); return 6; }

    int64_t sm = artha_sum_many(1, 2, 3, 4, 5, (IntSse16){100, 10.0}, 6, 7);
    if (sm != 138) { fprintf(stderr, "fail straddle got %lld\n", (long long)sm); return 7; }

    double sf = artha_sum_f64_10(1,2,3,4,5,6,7,8,9,10);
    if (sf != 55.0) { fprintf(stderr, "fail sse spill got %f\n", sf); return 8; }

    // Verify Artha -> C direction!
    int32_t rc = artha_call_c_suite();
    if (rc != 0) { fprintf(stderr, "fail artha_call_c_suite rc=%d\n", rc); return 10 + rc; }

    printf("sysv abi bidirectional ok\n");
    return 0;
}
