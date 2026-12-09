fn main() {
    let mut a = vec![0i64; 2048];
    let mut state: i64 = 999;
    for i in 0..2048 {
        state = (state * 1103515245 + 12345) % 2147483648;
        a[i] = (state / 65536) % 100000;
    }
    for x in 1..2048 {
        let v = a[x];
        let mut j = x as i64 - 1;
        while j >= 0 && a[j as usize] > v {
            a[(j + 1) as usize] = a[j as usize];
            j -= 1;
        }
        a[(j + 1) as usize] = v;
    }
    let mut total = 0i64;
    for k in 0..2048 {
        total = (total + a[k] * (k as i64 + 1)) % 1_000_000_007;
    }
    println!("{total}");
}