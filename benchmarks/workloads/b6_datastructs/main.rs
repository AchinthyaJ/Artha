// B6: datastructs (Rust paired equivalent, identical algorithm).

fn hash_u64(x: u64) -> u64 {
    let mut z = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9u64);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111ebu64);
    z ^ (z >> 31)
}

fn run_hashmap(n: usize) -> u64 {
    const CAP: usize = 131072;
    const MASK: usize = CAP - 1;
    let mut keys = Vec::<u64>::with_capacity(CAP);
    let mut vals = Vec::<u64>::with_capacity(CAP);
    let mut used = Vec::<u8>::with_capacity(CAP);
    for _ in 0..CAP {
        keys.push(0);
        vals.push(0);
        used.push(0);
    }

    for i in 0..n {
        let k = hash_u64((i as u64) + 1);
        let v = (i as u64).wrapping_mul(7).wrapping_add(3);
        let mut slot = (k as usize) & MASK;
        loop {
            let u = unsafe { *used.as_ptr().add(slot) };
            if u == 0 {
                unsafe {
                    *used.as_mut_ptr().add(slot) = 1;
                    *keys.as_mut_ptr().add(slot) = k;
                    *vals.as_mut_ptr().add(slot) = v;
                }
                break;
            }
            let ek = unsafe { *keys.as_ptr().add(slot) };
            if ek == k {
                unsafe { *vals.as_mut_ptr().add(slot) = v; }
                break;
            }
            slot = (slot + 1) & MASK;
        }
    }

    let mut sum = 0u64;
    for i in 0..n {
        let k = hash_u64((i as u64) + 1);
        let mut slot = (k as usize) & MASK;
        loop {
            let u = unsafe { *used.as_ptr().add(slot) };
            let ek = unsafe { *keys.as_ptr().add(slot) };
            if u == 0 {
                break;
            }
            if ek == k {
                unsafe { sum = sum.wrapping_add(*vals.as_ptr().add(slot)); }
                break;
            }
            slot = (slot + 1) & MASK;
        }
    }
    sum
}

fn run_radix(n: usize) -> u64 {
    let mut a = Vec::<u32>::with_capacity(n);
    let mut b = Vec::<u32>::with_capacity(n);
    let mut state = 0x12345678u32;
    for _ in 0..n {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        a.push(state);
        b.push(0);
    }

    let mut counts = [0usize; 256];
    let mut pass = 0u32;
    while pass < 4 {
        let shift = pass * 8;
        for c in 0..256 {
            counts[c] = 0;
        }
        for i in 0..n {
            let v = unsafe { *a.as_ptr().add(i) };
            let bucket = ((v >> shift) & 255) as usize;
            counts[bucket] += 1;
        }
        let mut total = 0usize;
        for c in 0..256 {
            let old = counts[c];
            counts[c] = total;
            total += old;
        }
        for i in 0..n {
            let v = unsafe { *a.as_ptr().add(i) };
            let bucket = ((v >> shift) & 255) as usize;
            let pos = counts[bucket];
            counts[bucket] = pos + 1;
            unsafe { *b.as_mut_ptr().add(pos) = v; }
        }
        std::mem::swap(&mut a, &mut b);
        pass += 1;
    }

    let mut acc = 0u64;
    for i in 0..n {
        let v = unsafe { *a.as_ptr().add(i) };
        if (i & 255) == 0 {
            acc = acc.wrapping_mul(131).wrapping_add(v as u64);
        }
    }
    acc
}

fn main() {
    let h = run_hashmap(80_000);
    let r = run_radix(200_000);
    println!("{} {}", h, r);
}
