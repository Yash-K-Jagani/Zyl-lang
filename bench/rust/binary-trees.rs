const MODULUS: i64 = 1_000_000_007;
fn walk(depth: i64, seed: i64) -> i64 {
    if depth == 0 {
        seed
    } else {
        (walk(depth - 1, (seed * 2 + 1) % MODULUS)
            + walk(depth - 1, (seed * 2 + 2) % MODULUS))
            % MODULUS
    }
}
fn main() {
    let mut total = 0i64;
    for d in 0..=20 {
        total = (total + walk(d, 1)) % MODULUS;
    }
    println!("{total}");
}