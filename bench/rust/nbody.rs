fn main() {
    let mut px = [1.0f64, -1.0, 0.5, -0.5];
    let mut py = [0.0f64, 0.0, 1.0, -1.0];
    let mut vx = [0.0f64; 4];
    let mut vy = [0.0f64; 4];
    for _step in 0..20000 {
        for i in 0..4 {
            for j in i + 1..4 {
                let dx = px[i] - px[j];
                let dy = py[i] - py[j];
                let f = 1.0 / (dx * dx + dy * dy + 0.01);
                vx[i] -= dx * f * 0.001;
                vy[i] -= dy * f * 0.001;
                vx[j] += dx * f * 0.001;
                vy[j] += dy * f * 0.001;
            }
        }
        for k in 0..4 {
            px[k] += vx[k] * 0.01;
            py[k] += vy[k] * 0.01;
        }
    }
    let e = (vx[0] * vx[0] + vy[0] * vy[0] + vx[1] * vx[1] + vy[1] * vy[1] + vx[2] * vx[2] + vy[2] * vy[2] + vx[3] * vx[3] + vy[3] * vy[3] + px[0] + py[3]) * 1000000.0;
    println!("{}", e as i64);
}