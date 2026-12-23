// B1: nbody_primes (Rust paired equivalent, identical algorithm & checks).

fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut g = x;
    if g < 1.0 {
        g = 1.0;
    }
    for _ in 0..12 {
        g = 0.5 * (g + x / g);
    }
    g
}

fn run_primes(limit: usize) -> u64 {
    let mut is_prime = Vec::<u8>::with_capacity(limit + 1);
    for _ in 0..(limit + 1) {
        is_prime.push(1u8);
    }
    is_prime[0] = 0u8;
    is_prime[1] = 0u8;
    let mut p = 2usize;
    while p * p <= limit {
        let val = unsafe { *is_prime.as_ptr().add(p) };
        if val == 1u8 {
            let mut m = p * p;
            while m <= limit {
                unsafe { *is_prime.as_mut_ptr().add(m) = 0u8; }
                m += p;
            }
        }
        p += 1;
    }
    let mut acc = 0u64;
    let mut count = 0u64;
    for iu in 2..(limit + 1) {
        let v = unsafe { *is_prime.as_ptr().add(iu) };
        if v == 1u8 {
            count += 1;
            acc = (acc.wrapping_mul(131).wrapping_add(iu as u64)) & 0xFFFFFFFFFFFFu64;
        }
    }
    count ^ acc
}

fn run_nbody(steps: i32) -> i64 {
    let mut px = [0.1f64, -0.5, 1.2, -2.0, 0.7, 1.8, -1.1, 0.4];
    let mut py = [0.3f64, 1.4, -0.8, 0.2, -1.6, 0.9, 1.1, -0.7];
    let mut pz = [-0.2f64, 0.6, 0.5, -1.3, 0.9, -0.4, 0.8, 1.5];
    let mut vx = [0.01f64, -0.02, 0.015, -0.005, 0.02, -0.01, 0.007, -0.012];
    let mut vy = [-0.01f64, 0.015, -0.008, 0.02, -0.012, 0.005, -0.015, 0.009];
    let mut vz = [0.005f64, 0.008, -0.01, 0.012, -0.006, 0.014, -0.009, 0.003];
    let mass = [1.0f64, 0.8, 1.3, 0.5, 1.1, 0.9, 0.7, 1.2];
    let dt = 0.01f64;
    for _ in 0..steps {
        for i in 0..8 {
            for j in (i + 1)..8 {
                let dx = px[i] - px[j];
                let dy = py[i] - py[j];
                let dz = pz[i] - pz[j];
                let dsq = dx * dx + dy * dy + dz * dz + 0.001;
                let dist = sqrt_f64(dsq);
                let mag = dt / (dsq * dist);
                let mi = mass[j] * mag;
                let mj = mass[i] * mag;
                vx[i] -= dx * mi;
                vy[i] -= dy * mi;
                vz[i] -= dz * mi;
                vx[j] += dx * mj;
                vy[j] += dy * mj;
                vz[j] += dz * mj;
            }
        }
        for i in 0..8 {
            px[i] += dt * vx[i];
            py[i] += dt * vy[i];
            pz[i] += dt * vz[i];
        }
    }
    let mut energy = 0.0f64;
    for i in 0..8 {
        energy += 0.5 * mass[i] * (vx[i] * vx[i] + vy[i] * vy[i] + vz[i] * vz[i]);
        for j in (i + 1)..8 {
            let dx = px[i] - px[j];
            let dy = py[i] - py[j];
            let dz = pz[i] - pz[j];
            energy -= (mass[i] * mass[j]) / sqrt_f64(dx * dx + dy * dy + dz * dz + 0.001);
        }
    }
    (energy * 1000000.0) as i64
}

fn main() {
    let p = run_primes(2_000_000);
    let nb = run_nbody(20_000);
    println!("{} {}", p, nb);
}
