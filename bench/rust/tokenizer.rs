fn main() {
    let mut bytes = vec![0u8; 8192];
    let mut state: i64 = 4242;
    for i in 0..8192 {
        state = (state * 1103515245 + 12345) % 2147483648;
        let v = (state / 65536) % 100;
        bytes[i] = if v < 15 {
            32
        } else if v < 40 {
            (48 + v % 10) as u8
        } else {
            (97 + v % 26) as u8
        };
    }
    let (mut tokens, mut letters, mut digits) = (0i64, 0i64, 0i64);
    let mut in_token = false;
    for &b in &bytes {
        let is_letter = (97..=122).contains(&b);
        let is_digit = (48..=57).contains(&b);
        if is_letter {
            letters += 1;
        }
        if is_digit {
            digits += 1;
        }
        if is_letter || is_digit {
            if !in_token {
                tokens += 1;
                in_token = true;
            }
        } else {
            in_token = false;
        }
    }
    println!("{}", tokens * 1000000 + letters * 1000 + digits);
}