fn main() {
    let mut count = 0i64;
    for y in 0..600i64 {
        for x in 0..600i64 {
            let cx = x as f64 * 0.015 - 2.2;
            let cy = y as f64 * 0.015 - 1.5;
            let (mut zr, mut zi) = (0.0f64, 0.0f64);
            let mut iter = 0;
            while iter < 80 && zr * zr + zi * zi < 4.0 {
                let next_r = zr * zr - zi * zi + cx;
                zi = 2.0 * zr * zi + cy;
                zr = next_r;
                iter += 1;
            }
            if iter == 80 {
                count += 1;
            }
        }
    }
    println!("{count}");
}