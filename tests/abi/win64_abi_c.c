#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

typedef struct { uint8_t a; } S1;
typedef struct { uint8_t a; uint8_t b; } S2;
typedef struct { uint8_t a; uint8_t b; uint8_t c; } S3;
typedef struct { float x; } F4;
typedef struct { uint8_t a; uint8_t b; uint8_t c; uint8_t d; uint8_t e; } S5;
typedef struct { double d; } F8;
typedef struct { float x; float y; } Vec2f;
typedef struct { int32_t a; float b; } Mixed8;
typedef struct { uint8_t tag; uint32_t val; } Padded8;
typedef struct { double d; int32_t a; int32_t b; } SseInt16;
typedef struct { int64_t a; double d; } IntSse16;
typedef struct { double a; double b; } SseSse16;
typedef struct { int64_t a; uint8_t b; } Padded16;
typedef struct { int64_t a; int64_t b; uint8_t c; } Big24;
typedef struct { Mixed8 head; S3 mid; double tail; } OuterNested;
typedef struct { const uint8_t *ptr; size_t len; } PtrPair;

// Exported by Artha (C -> Artha)
extern S1 artha_make_s1(uint8_t a);
extern S2 artha_swap_s2(S2 s);
extern S3 artha_mutate_s3(S3 s);
extern F4 artha_triple_f4(F4 v);
extern S5 artha_bump_s5(S5 s);
extern F8 artha_half_f8(F8 v);
extern Vec2f artha_add_vec2f(Vec2f a, Vec2f b);
extern Mixed8 artha_make_mixed8(int32_t a, float b);
extern Padded8 artha_bump_padded8(Padded8 p);
extern SseInt16 artha_swap_si16(SseInt16 s);
extern IntSse16 artha_make_is16(int64_t a, double d);
extern SseSse16 artha_scale_ss16(SseSse16 s, double k);
extern Big24 artha_make_big24(int64_t a, int64_t b, uint8_t c);
extern OuterNested artha_bump_nested(OuterNested o);
extern Big24 artha_exhaust_with_sret(
    int64_t a0, double f0, Vec2f v, S3 s3, int64_t a4, IntSse16 is16, double f6, int64_t a7);
extern double artha_sum_f64_10(
    double f0, double f1, double f2, double f3, double f4,
    double f5, double f6, double f7, double f8, double f9);
extern int32_t artha_call_c_suite(void);

// Implemented in C (Artha -> C). Indirect-passed params are deliberately mutated
// in place to verify caller-owned copy isolation.
S1 c_bump_s1(S1 s) { s.a = (uint8_t)(s.a + 3); return s; }
S2 c_bump_s2(S2 s) { S2 r = { (uint8_t)(s.a + 1), (uint8_t)(s.b + 2) }; return r; }
S3 c_mutate_and_return_s3(S3 s) {
    s.a = 100;
    s.b = (uint8_t)(s.b + 2);
    s.c = (uint8_t)(s.c + 3);
    return s;
}
F4 c_double_f4(F4 v) { F4 r = { v.x * 2.0f }; return r; }
S5 c_mutate_and_return_s5(S5 s) {
    s.a = 77;
    s.e = (uint8_t)(s.e + 5);
    return s;
}
F8 c_double_f8(F8 v) { F8 r = { v.d * 2.0 }; return r; }
Vec2f c_add_vec2f(Vec2f a, Vec2f b) { Vec2f r = { a.x + b.x, a.y + b.y }; return r; }
Mixed8 c_bump_mixed8(Mixed8 m) { Mixed8 r = { m.a + 10, m.b + 2.5f }; return r; }
Padded8 c_bump_padded8(Padded8 p) { Padded8 r = { (uint8_t)(p.tag + 1), p.val + 5u }; return r; }
SseInt16 c_check_si16(SseInt16 s) { SseInt16 r = { s.d * 2.0, s.a + 1, s.b + 2 }; return r; }
Padded16 c_pad16(Padded16 p) { Padded16 r = { p.a * 3, (uint8_t)(p.b + 7) }; return r; }
Big24 c_mutate_and_bump_big24(Big24 x) {
    x.a = 999;
    x.b += 200;
    x.c = (uint8_t)(x.c + 5);
    return x;
}
OuterNested c_transform_nested(OuterNested o) {
    o.head.a += 10;
    o.head.b += 1.0f;
    o.mid.a = (uint8_t)(o.mid.a + 10);
    o.mid.c = (uint8_t)(o.mid.c + 3);
    o.tail *= 2.0;
    return o;
}
size_t c_ptr_pair_score(PtrPair pp) { return pp.len + (size_t)(uintptr_t)pp.ptr; }
Big24 c_exhaust_with_sret(
    int64_t a0, double f0, Vec2f v, S3 s3, int64_t a4, IntSse16 is16, double f6, int64_t a7
) {
    Big24 r;
    r.a = a0 + (int64_t)f0 + (int64_t)v.x + (int64_t)v.y + (int64_t)s3.a;
    r.b = a4 + is16.a + (int64_t)is16.d + (int64_t)f6 + a7;
    r.c = s3.c;
    return r;
}

typedef Vec2f (*Vec2fCb)(Vec2f);
typedef Big24 (*Big24Cb)(Big24);

int64_t c_invoke_vec2f_cb(const uint8_t *fn_ptr, Vec2f v) {
    Vec2fCb cb = (Vec2fCb)fn_ptr;
    Vec2f r = cb(v);
    return (int64_t)r.x + (int64_t)r.y;
}

int64_t c_invoke_big24_cb(const uint8_t *fn_ptr, Big24 b) {
    Big24Cb cb = (Big24Cb)fn_ptr;
    Big24 r = cb(b);
    return r.a + r.b + (int64_t)r.c;
}

int main(void) {
    // Sanity-check LLP64 sizes expected on Windows x64.
    if (sizeof(S1) != 1 || sizeof(S2) != 2 || sizeof(S3) != 3 || sizeof(F4) != 4 ||
        sizeof(S5) != 5 || sizeof(F8) != 8 || sizeof(Vec2f) != 8 || sizeof(Mixed8) != 8 ||
        sizeof(Padded8) != 8 || sizeof(SseInt16) != 16 || sizeof(IntSse16) != 16 ||
        sizeof(Padded16) != 16 || sizeof(Big24) != 24 || sizeof(PtrPair) != 16) {
        fprintf(stderr, "unexpected struct layout size\n");
        return 99;
    }

    // ---- C -> Artha ----
    S1 s1 = artha_make_s1(41);
    if (s1.a != 42) return 1;

    S2 s2 = artha_swap_s2((S2){3, 8});
    if (s2.a != 8 || s2.b != 3) return 2;

    S3 orig3 = {1, 2, 3};
    S3 s3 = artha_mutate_s3(orig3);
    if (orig3.a != 1 || s3.a != 11 || s3.b != 22 || s3.c != 33) return 3;

    F4 f4 = artha_triple_f4((F4){2.5f});
    if (f4.x != 7.5f) return 4;

    S5 s5 = artha_bump_s5((S5){1, 2, 3, 4, 5});
    if (s5.a != 2 || s5.b != 4 || s5.c != 6 || s5.d != 8 || s5.e != 10) return 5;

    F8 f8 = artha_half_f8((F8){9.0});
    if (f8.d != 4.5) return 6;

    Vec2f v = artha_add_vec2f((Vec2f){1.25f, 2.5f}, (Vec2f){3.75f, 4.5f});
    if (v.x != 5.0f || v.y != 7.0f) return 7;

    Mixed8 m = artha_make_mixed8(7, 3.5f);
    if (m.a != 7 || m.b != 3.5f) return 8;

    Padded8 p8 = artha_bump_padded8((Padded8){5, 20u});
    if (p8.tag != 6 || p8.val != 120u) return 9;

    SseInt16 si = artha_swap_si16((SseInt16){4.5, 11, 22});
    if (si.d != 9.0 || si.a != 22 || si.b != 11) return 10;

    IntSse16 is = artha_make_is16(123456789LL, 6.25);
    if (is.a != 123456789LL || is.d != 6.25) return 11;

    SseSse16 ss = artha_scale_ss16((SseSse16){2.0, 5.0}, 3.0);
    if (ss.a != 6.0 || ss.b != 15.0) return 12;

    Big24 b = artha_make_big24(1111LL, 2222LL, 42);
    if (b.a != 1111LL || b.b != 2222LL || b.c != 42) return 13;

    OuterNested n = artha_bump_nested((OuterNested){{1, 2.0f}, {3, 4, 5}, 6.0});
    if (n.head.a != 2 || n.head.b != 2.5f || n.mid.a != 4 || n.mid.b != 6 || n.mid.c != 8 || n.tail != 10.0) return 14;

    Big24 ex = artha_exhaust_with_sret(1, 2.0, (Vec2f){3.0f, 4.0f}, (S3){5, 6, 7}, 8, (IntSse16){9, 10.0}, 11.0, 12);
    if (ex.a != 15 || ex.b != 50 || ex.c != 7) return 15;

    double sf = artha_sum_f64_10(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
    if (sf != 55.0) return 16;

    // ---- Artha -> C ----
    int32_t rc = artha_call_c_suite();
    if (rc != 0) {
        fprintf(stderr, "fail artha_call_c_suite rc=%d\n", rc);
        return 20 + rc;
    }

    printf("win64 abi bidirectional ok\n");
    return 0;
}
