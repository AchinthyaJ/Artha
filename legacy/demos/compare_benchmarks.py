import subprocess
import time

def time_python_loop():
    t0 = time.perf_counter()
    i = 0
    s = 0
    while i < 10000000:
        s += i
        i += 1
    t1 = time.perf_counter()
    return t1 - t0, s

def add(a, b):
    return a + b

def time_python_func():
    t0 = time.perf_counter()
    i = 0
    s = 0
    while i < 1000000:
        s = add(s, i)
        i += 1
    t1 = time.perf_counter()
    return t1 - t0, s

def fib(n):
    if n <= 1:
        return n
    return fib(n - 1) + fib(n - 2)

def time_python_fib():
    t0 = time.perf_counter()
    res = fib(28)
    t1 = time.perf_counter()
    return t1 - t0, res

class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y

def time_python_obj():
    t0 = time.perf_counter()
    i = 0
    s = 0
    p = Point(10, 20)
    while i < 1000000:
        p.x = p.x + 1
        s += p.x
        i += 1
    t1 = time.perf_counter()
    return t1 - t0, s

def time_python_list():
    t0 = time.perf_counter()
    lst = []
    i = 0
    while i < 1000000:
        lst.append(i)
        i += 1
    s = 0
    i = 0
    while i < 1000000:
        s += lst[i]
        i += 1
    t1 = time.perf_counter()
    return t1 - t0, s

def run_artha(file_path):
    t0 = time.perf_counter()
    res = subprocess.run(["./target/release/artha", file_path], capture_output=True, text=True)
    t1 = time.perf_counter()
    return t1 - t0, res.stdout.strip()

def run_all():
    print("=" * 65)
    print(f"{'Benchmark':<20} | {'Python 3.12':<12} | {'Artha (Rust VM)':<15} | {'Speedup':<10}")
    print("=" * 65)
    
    benchmarks = [
        ("Loop 10M", time_python_loop, "bench_loop_10m.artha"),
        ("Func Calls 1M", time_python_func, "bench_func_1m.artha"),
        ("Fibonacci (fib 28)", time_python_fib, "bench_fib28.artha"),
        ("Object Access 1M", time_python_obj, "bench_obj_1m.artha"),
        ("List Ops 1M", time_python_list, "bench_list_1m.artha")
    ]
    
    total_py = 0
    total_artha = 0
    
    for name, py_fn, artha_file in benchmarks:
        # Run 3 times, pick minimum time for accuracy
        py_times = []
        for _ in range(3):
            t_py, _ = py_fn()
            py_times.append(t_py)
        t_py = min(py_times)
        
        artha_times = []
        for _ in range(3):
            t_artha, out = run_artha(artha_file)
            artha_times.append(t_artha)
        t_artha = min(artha_times)
        
        total_py += t_py
        total_artha += t_artha
        
        diff_pct = ((t_py - t_artha) / t_py) * 100
        if t_artha < t_py:
            speed_str = f"{diff_pct:+.1f}% faster"
        else:
            speed_str = f"{-diff_pct:+.1f}% slower"
            
        print(f"{name:<20} | {t_py:8.4f} s    | {t_artha:11.4f} s    | {speed_str}")
        
    print("=" * 65)
    overall_diff = ((total_py - total_artha) / total_py) * 100
    print(f"Total Execution Time: Python = {total_py:.4f}s | Artha = {total_artha:.4f}s")
    if total_artha < total_py:
        print(f"Overall Artha is {overall_diff:.1f}% FASTER than Python!")
    else:
        print(f"Overall Artha is {-overall_diff:.1f}% SLOWER than Python!")
    print("=" * 65)

if __name__ == "__main__":
    run_all()
