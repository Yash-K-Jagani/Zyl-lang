fn fact(n: i64) -> i64 {
    let mut r = 1i64;
    let mut i = 2i64;
    while i <= n {
        r *= i;
        i += 1;
    }
    r
}
fn main() {
    let mut checksum = 0i64;
    let mut r = 0i64;
    while r < 50_000 {
        let mut avail = [0i64, 1, 2, 3, 4, 5, 6, 7, 8];
        let mut perm = [0i64; 9];
        let mut rest = r;
        for i in 0..9usize {
            let f = fact(8 - i as i64);
            let idx = rest / f;
            rest %= f;
            perm[i] = avail[idx as usize];
            let mut k = idx as usize;
            while k < 8 - i {
                avail[k] = avail[k + 1];
                k += 1;
            }
        }
        let mut flips = 0i64;
        while perm[0] != 0 {
            let top = perm[0] as usize;
            let (mut lo, mut hi) = (0usize, top);
            while lo < hi {
                perm.swap(lo, hi);
                lo += 1;
                hi -= 1;
            }
            flips += 1;
        }
        if r % 2 == 0 {
            checksum += flips;
        } else {
            checksum -= flips;
        }
        r += 1;
    }
    println!("{checksum}");
}
