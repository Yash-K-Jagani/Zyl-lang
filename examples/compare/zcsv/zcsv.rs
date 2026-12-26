// zcsv — summarize a sales CSV.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::process;

const HEADER: &str = "region,product,units,revenue";

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    process::exit(code);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        fail("usage: zcsv <csvfile>", 2);
    }
    let text = match fs::read_to_string(&args[1]) {
        Ok(value) => value,
        Err(_) => fail("error: cannot read file", 2),
    };

    let mut regions: BTreeMap<String, (i64, i64, i64)> = BTreeMap::new();
    let mut products: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut rows: i64 = 0;
    let mut units_total: i64 = 0;
    let mut revenue_total: i64 = 0;
    let mut header_seen = false;
    for (index, raw) in text.split('\n').enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if !header_seen {
            if line != HEADER {
                fail("error: invalid header", 1);
            }
            header_seen = true;
            continue;
        }
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() != 4 {
            fail(&format!("error: malformed row {}", index + 1), 1);
        }
        let Ok(units) = fields[2].parse::<i64>() else {
            fail(&format!("error: malformed row {}", index + 1), 1);
        };
        let Ok(revenue) = fields[3].parse::<i64>() else {
            fail(&format!("error: malformed row {}", index + 1), 1);
        };
        rows += 1;
        units_total += units;
        revenue_total += revenue;
        let region = regions.entry(fields[0].to_string()).or_insert((0, 0, 0));
        region.0 += 1;
        region.1 += units;
        region.2 += revenue;
        let product = products.entry(fields[1].to_string()).or_insert((0, 0));
        product.0 += units;
        product.1 += revenue;
    }
    if !header_seen {
        fail("error: invalid header", 1);
    }

    println!("rows: {rows}");
    println!("units: {units_total}");
    println!("revenue: {revenue_total}");
    println!("regions:");
    for (region, (count, units, revenue)) in &regions {
        println!("  {region} {count} {units} {revenue}");
    }
    println!("products:");
    let mut top: Vec<(&String, &(i64, i64))> = products.iter().collect();
    top.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| a.0.cmp(b.0)));
    for (product, (units, revenue)) in top.into_iter().take(3) {
        println!("  {product} {units} {revenue}");
    }
}
