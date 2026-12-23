// B9: voxel_bench (Rust paired equivalent, identical algorithm & checks).

fn idx3(x: usize, y: usize, z: usize) -> usize {
    (z * 32 + y) * 32 + x
}

fn run_voxel() -> u64 {
    let mut grid = Vec::<u8>::with_capacity(32768);
    for _ in 0..32768 {
        grid.push(0u8);
    }
    for z in 0..32usize {
        for y in 0..32usize {
            for x in 0..32usize {
                let h = 10 + ((x * 7 + z * 13) % 12);
                if y < h {
                    let mut v = 1u8;
                    if (x + y + z) % 5 == 0 {
                        v = 2u8;
                    }
                    grid[idx3(x, y, z)] = v;
                }
            }
        }
    }

    let mut visible_faces = 0u64;
    let mut checksum = 0u64;
    for iter in 0..64i32 {
        for z in 1..31usize {
            for y in 1..31usize {
                for x in 1..31usize {
                    let c = unsafe { *grid.as_ptr().add(idx3(x, y, z)) };
                    if c != 0u8 {
                        unsafe {
                            if *grid.as_ptr().add(idx3(x + 1, y, z)) == 0u8 {
                                visible_faces += 1;
                            }
                            if *grid.as_ptr().add(idx3(x - 1, y, z)) == 0u8 {
                                visible_faces += 1;
                            }
                            if *grid.as_ptr().add(idx3(x, y + 1, z)) == 0u8 {
                                visible_faces += 1;
                            }
                            if *grid.as_ptr().add(idx3(x, y - 1, z)) == 0u8 {
                                visible_faces += 1;
                            }
                            if *grid.as_ptr().add(idx3(x, y, z + 1)) == 0u8 {
                                visible_faces += 1;
                            }
                            if *grid.as_ptr().add(idx3(x, y, z - 1)) == 0u8 {
                                visible_faces += 1;
                            }
                        }
                        checksum = checksum.wrapping_add((c as u64).wrapping_mul((iter + 1) as u64));
                    }
                }
            }
        }
    }
    visible_faces ^ checksum
}

fn main() {
    println!("{}", run_voxel());
}
