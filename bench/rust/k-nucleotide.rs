fn main() {
    let mut seq = vec![0u8; 8192];
    let mut state: i64 = 12345;
    for i in 0..8192 {
        state = (state * 1103515245 + 12345) % 2147483648;
        seq[i] = ((state / 65536) % 4) as u8;
    }
    let (mut c0, mut c1, mut c2, mut c3) = (0i64, 0i64, 0i64, 0i64);
    for k in 0..8190 {
        let code = seq[k] as i64 * 16 + seq[k + 1] as i64 * 4 + seq[k + 2] as i64;
        match code {
            0 => c0 += 1,
            57 => c1 += 1,
            27 => c2 += 1,
            60 => c3 += 1,
            _ => {}
        }
    }
    println!("{}", c0 * 31 + c1 * 17 + c2 * 13 + c3 * 7);
}