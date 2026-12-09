fn main() {
    let mut buf = vec![0u8; 16384];
    let mut len = 0usize;
    let mut checksum: i64 = 0;
    for n in 0..2000i64 {
        let digits = n.to_string();
        for &b in digits.as_bytes() {
            buf[len] = b;
            checksum = (checksum + b as i64 * (len as i64 + 1)) % 1_000_000_007;
            len += 1;
        }
    }
    println!("{}", len as i64 * 1000003 + checksum);
}