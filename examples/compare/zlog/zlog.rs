// zlog — summarize an access log.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::process;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        eprint!("usage: zlog <logfile>\n");
        process::exit(2);
    }
    let text = match fs::read_to_string(&args[1]) {
        Ok(value) => value,
        Err(_) => {
            eprint!("error: cannot read file\n");
            process::exit(2);
        }
    };

    let mut requests: i64 = 0;
    let mut errors: i64 = 0;
    let mut total_ms: i64 = 0;
    let mut methods: BTreeMap<String, i64> = BTreeMap::new();
    let mut paths: BTreeMap<String, i64> = BTreeMap::new();
    for raw in text.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split(' ').collect();
        if fields.len() < 5 {
            continue;
        }
        let Ok(status) = fields[3].parse::<i64>() else {
            continue;
        };
        let Ok(latency) = fields[4].parse::<i64>() else {
            continue;
        };
        requests += 1;
        if status >= 400 {
            errors += 1;
        }
        total_ms += latency;
        *methods.entry(fields[1].to_string()).or_insert(0) += 1;
        *paths.entry(fields[2].to_string()).or_insert(0) += 1;
    }

    println!("requests: {requests}");
    println!("errors: {errors}");
    println!("avg_ms: {}", if requests > 0 { total_ms / requests } else { 0 });
    println!("methods:");
    for (key, count) in &methods {
        println!("  {key} {count}");
    }
    println!("paths:");
    let mut top: Vec<(&String, &i64)> = paths.iter().collect();
    top.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    for (path, count) in top.into_iter().take(3) {
        println!("  {count} {path}");
    }
}
