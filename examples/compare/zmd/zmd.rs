// zmd — render a small Markdown subset to HTML.

use std::env;
use std::fs;
use std::process;

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    process::exit(code);
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let mut j = i + 2;
            while j + 1 < chars.len() && !(chars[j] == '*' && chars[j + 1] == '*') {
                j += 1;
            }
            if j + 1 < chars.len() && chars[j] == '*' && chars[j + 1] == '*' {
                let inner: String = chars[i + 2..j].iter().collect();
                out.push_str("<strong>");
                out.push_str(&escape(&inner));
                out.push_str("</strong>");
                i = j + 2;
            } else {
                out.push_str(&escape(&c.to_string()));
                i += 1;
            }
        } else if c == '*' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '*' {
                j += 1;
            }
            if j < chars.len() {
                let inner: String = chars[i + 1..j].iter().collect();
                out.push_str("<em>");
                out.push_str(&escape(&inner));
                out.push_str("</em>");
                i = j + 1;
            } else {
                out.push_str(&escape(&c.to_string()));
                i += 1;
            }
        } else if c == '`' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '`' {
                j += 1;
            }
            if j < chars.len() {
                let inner: String = chars[i + 1..j].iter().collect();
                out.push_str("<code>");
                out.push_str(&escape(&inner));
                out.push_str("</code>");
                i = j + 1;
            } else {
                out.push_str(&escape(&c.to_string()));
                i += 1;
            }
        } else if c == '[' {
            let mut close_text = i + 1;
            while close_text < chars.len() && chars[close_text] != ']' {
                close_text += 1;
            }
            if close_text < chars.len()
                && close_text + 1 < chars.len()
                && chars[close_text + 1] == '('
            {
                let mut close_url = close_text + 2;
                while close_url < chars.len() && chars[close_url] != ')' {
                    close_url += 1;
                }
                if close_url < chars.len() {
                    let label: String = chars[i + 1..close_text].iter().collect();
                    let url: String = chars[close_text + 2..close_url].iter().collect();
                    out.push_str("<a href=\"");
                    out.push_str(&escape(&url));
                    out.push_str("\">");
                    out.push_str(&escape(&label));
                    out.push_str("</a>");
                    i = close_url + 1;
                } else {
                    out.push_str(&escape(&c.to_string()));
                    i += 1;
                }
            } else {
                out.push_str(&escape(&c.to_string()));
                i += 1;
            }
        } else {
            out.push_str(&escape(&c.to_string()));
            i += 1;
        }
    }
    out
}

fn heading_level(line: &str) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let mut level = 0;
    while level < 3 && level < chars.len() && chars[level] == '#' {
        level += 1;
    }
    if level > 0 && level < chars.len() && chars[level] == ' ' {
        level
    } else {
        0
    }
}

fn is_bullet(line: &str) -> bool {
    line.starts_with("- ")
}

fn ordered_marker(line: &str) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let mut digits = 0;
    while digits < chars.len() && chars[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0
        && digits + 1 < chars.len()
        && chars[digits] == '.'
        && chars[digits + 1] == ' '
    {
        digits + 2
    } else {
        0
    }
}

fn is_block_start(line: &str) -> bool {
    heading_level(line) > 0 || is_bullet(line) || ordered_marker(line) > 0
}

fn convert(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        if line.is_empty() {
            i += 1;
        } else if heading_level(line) > 0 {
            let level = heading_level(line);
            let tag = format!("h{level}");
            let body: String = line.chars().skip(level + 1).collect();
            out.push_str(&format!("<{tag}>{}</{tag}>\n", inline(&body)));
            i += 1;
        } else if is_bullet(line) {
            out.push_str("<ul>\n");
            while i < lines.len() {
                let item = lines[i].trim();
                if item.is_empty() || !is_bullet(item) {
                    break;
                }
                let body: String = item.chars().skip(2).collect();
                out.push_str(&format!("<li>{}</li>\n", inline(&body)));
                i += 1;
            }
            out.push_str("</ul>\n");
        } else if ordered_marker(line) > 0 {
            out.push_str("<ol>\n");
            while i < lines.len() {
                let item = lines[i].trim();
                if item.is_empty() {
                    break;
                }
                let marker = ordered_marker(item);
                if marker == 0 {
                    break;
                }
                let body: String = item.chars().skip(marker).collect();
                out.push_str(&format!("<li>{}</li>\n", inline(&body)));
                i += 1;
            }
            out.push_str("</ol>\n");
        } else {
            let mut para = String::new();
            while i < lines.len() {
                let part = lines[i].trim();
                if part.is_empty() || is_block_start(part) {
                    break;
                }
                if !para.is_empty() {
                    para.push(' ');
                }
                para.push_str(part);
                i += 1;
            }
            out.push_str(&format!("<p>{}</p>\n", inline(&para)));
        }
    }
    out
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        fail("usage: zmd <file>", 2);
    }
    let text = match fs::read_to_string(&args[1]) {
        Ok(value) => value,
        Err(_) => fail("error: cannot read file", 2),
    };
    print!("{}", convert(&text));
}
