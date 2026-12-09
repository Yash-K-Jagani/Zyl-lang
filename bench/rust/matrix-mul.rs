fn main() {
    let mut a = vec![0.0f64; 16384];
    let mut b = vec![0.0f64; 16384];
    let mut c = vec![0.0f64; 16384];
    for i in 0..128 {
        for j in 0..128 {
            a[i * 128 + j] = ((i * 7 + j * 13) % 17) as f64 * 0.25;
            b[i * 128 + j] = ((i * 11 + j * 5) % 13) as f64 * 0.5;
        }
    }
    for x in 0..128 {
        for y in 0..128 {
            let mut sum = 0.0;
            for k in 0..128 {
                sum += a[x * 128 + k] * b[k * 128 + y];
            }
            c[x * 128 + y] = sum;
        }
    }
    let total = (c[0] + c[16383] + c[8192]) * 1000000.0;
    println!("{}", total as i64);
}