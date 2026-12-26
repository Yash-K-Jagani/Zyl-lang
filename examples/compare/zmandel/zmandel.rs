// zmandel — print an ASCII Mandelbrot set using fixed-point arithmetic.

use std::env;
use std::process;

const PALETTE: &[u8] = b" .:-=+*#%@";

fn usage() -> ! {
    eprint!("usage: zmandel <width> <height> <max_iter>\n");
    process::exit(2);
}

fn parse_arg(text: &str) -> i64 {
    text.parse::<i64>().unwrap_or(0)
}

fn tdiv(a: i64, b: i64) -> i64 {
    if a >= 0 { a / b } else { -((-a) / b) }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        usage();
    }
    let width = parse_arg(&args[1]);
    let height = parse_arg(&args[2]);
    let max_iter = parse_arg(&args[3]);
    if width < 2 || height < 2 || max_iter < 1 {
        usage();
    }

    let scale: i64 = 1024;
    let min_x = -2 * scale;
    let max_x = scale;
    let min_y = -scale;
    let max_y = scale;
    let limit = 4 * scale * scale;
    let span_x = max_x - min_x;
    let span_y = max_y - min_y;

    for py in 0..height {
        let ci = max_y - (py * span_y) / (height - 1);
        let mut line = String::with_capacity(width as usize);
        for px in 0..width {
            let cr = min_x + (px * span_x) / (width - 1);
            let mut zr = 0i64;
            let mut zi = 0i64;
            let mut iteration = 0i64;
            while iteration < max_iter {
                let zr2 = tdiv(zr * zr, scale);
                let zi2 = tdiv(zi * zi, scale);
                if zr2 + zi2 > limit {
                    break;
                }
                let cross = tdiv(2 * zr * zi, scale);
                zr = zr2 - zi2 + cr;
                zi = cross + ci;
                iteration += 1;
            }
            let index = if iteration >= max_iter {
                9
            } else {
                (iteration % 9) as usize
            };
            line.push(PALETTE[index] as char);
        }
        println!("{line}");
    }
}
