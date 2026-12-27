// zword — count words in a text file and print the top five.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::process;

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    process::exit(code);
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_uppercase() || c.is_ascii_digit()
}

fn lower_ascii(c: char) -> char {
    if c.is_ascii_uppercase() {
        ((c as u32 + 32) as u8) as char
    } else {
        c
    }
}

fn add_word(word: &str, counts: &mut BTreeMap<String, usize>, seen: &mut Vec<String>, total: &mut usize) {
    *total += 1;
    if let Some(count) = counts.get_mut(word) {
        *count += 1;
    } else {
        seen.push(word.to_string());
        counts.insert(word.to_string(), 1);
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        fail("usage: zword <textfile>", 2);
    }
    let text = match fs::read_to_string(&args[1]) {
        Ok(value) => value,
        Err(_) => fail("error: cannot read file", 2),
    };

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen: Vec<String> = Vec::new();
    let mut total = 0;
    let mut token = String::new();
    for c in text.chars() {
        if is_word_char(c) {
            token.push(lower_ascii(c));
        } else if !token.is_empty() {
            add_word(&token, &mut counts, &mut seen, &mut total);
            token.clear();
        }
    }
    if !token.is_empty() {
        add_word(&token, &mut counts, &mut seen, &mut total);
    }

    let mut entries: Vec<(String, usize)> = seen
        .into_iter()
        .map(|word| {
            let count = counts.get(&word).copied().unwrap_or(0);
            (word, count)
        })
        .collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    println!("words: {total}");
    println!("unique: {}", entries.len());
    println!("top:");
    for (word, count) in entries.iter().take(5) {
        println!("  {word} {count}");
    }
}
