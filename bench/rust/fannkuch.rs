fn fact(n: i64) -> i64 {
    (2..=n).product()
}
fn main() {
    let mut checksum: i64 = 0;
    for r in 0..50000i64 {
        let mut avail: Vec<i64> = (0..9).collect();
        let mut perm = vec![0i64; 9];
        let mut rest = r;
        for i in 0..9usize {
            let f = fact((8 - i) as i64);
            let idx = (rest / f) as usize;
            rest %= f;
            perm[i] = avail[idx];
            avail.remove(idx);
        }
        let mut flips = 0i64;
        while perm[0] != 0 {
            let top = perm[0] as usize;
            perm[..=top].reverse();
            flips += 1;
        }
        if r % 2 == 0 {
            checksum += flips;
        } else {
            checksum -= flips;
        }
    }
    println!("{checksum}");
}