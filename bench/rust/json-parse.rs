fn main() {
    let bytes: &[u8] = b"{\"alpha\": [1, 22, 333], \"beta\": {\"gamma\": true}, \"delta\": null}";
    let (mut keys, mut numbers, mut depth, mut max_depth) = (0i64, 0i64, 0i64, 0i64);
    for _rep in 0..20000 {
    keys = 0; numbers = 0; depth = 0; max_depth = 0;
    let mut in_number = false;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if b == 34 && (i == 1 || bytes[i - 2] == 44 || bytes[i - 2] == 123) {
            keys += 1;
        }
        if (48..=57).contains(&b) {
            if !in_number { numbers += 1; in_number = true; }
        } else { in_number = false; }
        if b == 123 || b == 91 {
            depth += 1;
            if depth > max_depth { max_depth = depth; }
        }
        if b == 125 || b == 93 { depth -= 1; }
    }
    }
    println!("{}", keys * 100 + numbers * 10 + max_depth);
}
