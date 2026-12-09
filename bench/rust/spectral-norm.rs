fn a(i: i64, j: i64) -> f64 {
    let n = (i + j) * (i + j + 1) / 2;
    1.0 / ((n + i + 1) as f64)
}
fn main() {
    let mut u = [1.0f64; 32];
    let mut v = [0.0f64; 32];
    let mut estimate = 0.0f64;
    for _ in 0..500 {
        for i in 0..32i64 {
            let mut sum = 0.0;
            for j in 0..32i64 {
                sum += a(i, j) * u[j as usize];
            }
            v[i as usize] = sum;
        }
        let vsum: f64 = v.iter().sum();
        let usum: f64 = u.iter().sum();
        estimate = vsum / usum;
        for m in 0..32 {
            u[m] = v[m] / vsum;
        }
    }
    println!("{}", (estimate * 1000000.0) as i64);
}