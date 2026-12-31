#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

static int fib(int n) {
    if (n <= 1) return n;
    return fib(n - 1) + fib(n - 2);
}

static double mixed_many(
    int a, double b, int c, double d, int e, double f, int64_t g, float h, bool flag
) {
    double sum = (double)a + b + (double)c + d + (double)e + f + (double)g + (double)h;
    return flag ? sum * 2.0 : sum;
}

static int nested_loop_sum(int n) {
    int total = 0;
    for (int i = 0; i < n; i++) {
        for (int j = 0; j < n; j++) {
            if ((i + j) % 2 == 0) {
                total += i * 10 + j;
            } else {
                total += 1;
            }
        }
    }
    return total;
}

int main(void) {
    int a = 17;
    int b = 25;
    int arith = (a + b) * 3 - (b - a);
    double farith = (3.5 * 2.0) + (9.0 / 4.0) - 0.25;
    int f10 = fib(10);
    double mm = mixed_many(1, 2.5, 3, 4.5, 5, 6.5, 7, 8.5f, true);
    int nl = nested_loop_sum(5);

    size_t p_sz = sizeof(size_t);
    ptrdiff_t ptr_diff = 123 - 23;
    size_t u_val = 400 + p_sz;

    int arr[5] = {10, 20, 30, 40, 50};
    int arr_sum = 0;
    for (int i = 0; i < 5; i++) arr_sum += arr[i];

    printf("%d %g %d %g %d %llu %lld %llu %d\n",
           arith, farith, f10, mm, nl,
           (unsigned long long)p_sz,
           (long long)ptr_diff,
           (unsigned long long)u_val,
           arr_sum);
    return 0;
}
