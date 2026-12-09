fn main() {
    let mut keys = vec![-1i64; 4096];
    let mut vals = vec![0i64; 4096];
    for i in 0..20000i64 {
        let key = (i * 2654435761) % 100000;
        let mut slot = (key % 4096) as usize;
        let mut probes = 0;
        while keys[slot] != -1 && keys[slot] != key && probes < 4096 {
            slot = (slot + 1) % 4096;
            probes += 1;
        }
        keys[slot] = key;
        vals[slot] = i;
    }
    let mut total = 0i64;
    for j in 0..20000i64 {
        let key = (j * 2654435761) % 100000;
        let mut slot = (key % 4096) as usize;
        let mut probes = 0;
        while keys[slot] != key && probes < 4096 {
            slot = (slot + 1) % 4096;
            probes += 1;
        }
        if keys[slot] == key {
            total = (total + vals[slot]) % 1_000_000_007;
        }
    }
    println!("{total}");
}