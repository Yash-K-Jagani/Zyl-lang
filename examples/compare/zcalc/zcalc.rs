// zcalc — evaluate integer arithmetic expressions.

use std::env;
use std::process;

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn new(text: &str) -> Parser {
        Parser { chars: text.chars().collect(), pos: 0 }
    }

    fn skip_space(&mut self) {
        while self.pos < self.chars.len()
            && (self.chars[self.pos] == ' ' || self.chars[self.pos] == '\t')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_space();
        self.chars.get(self.pos).copied()
    }

    fn number(&mut self) -> Result<i64, String> {
        self.skip_space();
        let start = self.pos;
        let mut value: i64 = 0;
        while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
            value = value * 10 + (self.chars[self.pos] as i64 - '0' as i64);
            self.pos += 1;
        }
        if self.pos == start {
            Err("invalid expression".to_string())
        } else {
            Ok(value)
        }
    }

    fn factor(&mut self) -> Result<i64, String> {
        self.skip_space();
        if self.pos < self.chars.len() && self.chars[self.pos] == '-' {
            self.pos += 1;
            return self.factor().map(|v| -v);
        }
        if self.peek() == Some('(') {
            self.pos += 1;
            let inner = self.expr()?;
            self.skip_space();
            if self.pos >= self.chars.len() || self.chars[self.pos] != ')' {
                return Err("invalid expression".to_string());
            }
            self.pos += 1;
            return Ok(inner);
        }
        self.number()
    }

    fn term(&mut self) -> Result<i64, String> {
        let mut value = self.factor()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    value *= self.factor()?;
                }
                Some('/') => {
                    self.pos += 1;
                    let rhs = self.factor()?;
                    if rhs == 0 {
                        return Err("division by zero".to_string());
                    }
                    value /= rhs;
                }
                Some('%') => {
                    self.pos += 1;
                    let rhs = self.factor()?;
                    if rhs == 0 {
                        return Err("division by zero".to_string());
                    }
                    value %= rhs;
                }
                _ => break,
            }
        }
        Ok(value)
    }

    fn expr(&mut self) -> Result<i64, String> {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    value += self.term()?;
                }
                Some('-') => {
                    self.pos += 1;
                    value -= self.term()?;
                }
                _ => break,
            }
        }
        Ok(value)
    }
}

fn evaluate(text: &str) -> Result<i64, String> {
    let mut parser = Parser::new(text);
    let value = parser.expr()?;
    parser.skip_space();
    if parser.pos != parser.chars.len() {
        return Err("invalid expression".to_string());
    }
    Ok(value)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprint!("usage: zcalc <expression>...\n");
        process::exit(2);
    }
    for text in &args[1..] {
        match evaluate(text) {
            Ok(value) => println!("{value}"),
            Err(message) => {
                eprintln!("error: {message}");
                process::exit(1);
            }
        }
    }
}
