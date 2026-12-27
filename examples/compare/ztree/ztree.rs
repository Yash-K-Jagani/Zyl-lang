// ztree — print a sorted recursive directory inventory.

use std::env;
use std::fs;
use std::path::Path;
use std::process;

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    process::exit(code);
}

fn trim_trailing_slashes(path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    let mut end = chars.len();
    while end > 1 && (chars[end - 1] == '/' || chars[end - 1] == '\\') {
        end -= 1;
    }
    chars[..end].iter().collect()
}

struct Stats {
    files: usize,
    dirs: usize,
    bytes: usize,
}

fn walk(dir_path: &Path, depth: usize, stats: &mut Stats) {
    let mut names: Vec<String> = match fs::read_dir(dir_path) {
        Ok(entries) => entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry.file_name().to_string_lossy().into_owned()),
                Err(_) => None,
            })
            .collect(),
        Err(_) => fail("error: cannot read directory", 2),
    };
    names.sort();
    for name in names {
        let full = dir_path.join(&name);
        let indent = " ".repeat(depth * 2);
        if full.is_dir() {
            println!("{indent}{name}/");
            stats.dirs += 1;
            walk(&full, depth + 1, stats);
        } else {
            let data = match fs::read(&full) {
                Ok(value) => value,
                Err(_) => fail("error: cannot read file", 2),
            };
            println!("{indent}{name} {}", data.len());
            stats.files += 1;
            stats.bytes += data.len();
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        fail("usage: ztree <dir>", 2);
    }
    let root = trim_trailing_slashes(&args[1]);
    if !Path::new(&root).is_dir() {
        fail("error: not a directory", 2);
    }
    println!("{}", if root == "/" { "/".to_string() } else { format!("{root}/") });
    let mut stats = Stats { files: 0, dirs: 0, bytes: 0 };
    walk(Path::new(&root), 1, &mut stats);
    println!("files: {}", stats.files);
    println!("dirs: {}", stats.dirs);
    println!("bytes: {}", stats.bytes);
}
