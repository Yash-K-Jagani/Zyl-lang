// zlisp -- a small Lisp interpreter (Rust counterpart of zlisp.zyl).

use std::env;
use std::fs;
use std::process;

#[derive(Clone)]
enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    Sym(String),
    List(Vec<Value>),
    Closure {
        params: Vec<String>,
        body: Vec<Value>,
        env: usize,
    },
    Builtin(String),
}

struct Frame {
    parent: Option<usize>,
    names: Vec<String>,
    vals: Vec<Value>,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

fn parse_error() -> String {
    "parse error".to_string()
}

fn arity_error() -> String {
    "wrong number of arguments".to_string()
}

fn type_error() -> String {
    "type error".to_string()
}

fn is_int_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if bytes[0] == b'-' {
        if bytes.len() == 1 {
            return false;
        }
        i = 1;
    }
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            return false;
        }
        i += 1;
    }
    true
}

impl Parser {
    fn skip_space(&mut self) {
        loop {
            if self.pos >= self.chars.len() {
                break;
            }
            let c = self.chars[self.pos];
            if c == ' ' || c == '\t' || c == '\n' || c == '\r' {
                self.pos += 1;
            } else if c == ';' {
                while self.pos < self.chars.len() && self.chars[self.pos] != '\n' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn parse_expr(&mut self) -> Result<Value, String> {
        self.skip_space();
        if self.pos >= self.chars.len() {
            return Err(parse_error());
        }
        let c = self.chars[self.pos];
        if c == '(' {
            self.pos += 1;
            let mut items = Vec::new();
            loop {
                self.skip_space();
                if self.pos >= self.chars.len() {
                    return Err(parse_error());
                }
                if self.chars[self.pos] == ')' {
                    self.pos += 1;
                    break;
                }
                items.push(self.parse_expr()?);
            }
            if items.is_empty() {
                return Ok(Value::Nil);
            }
            return Ok(Value::List(items));
        }
        if c == ')' {
            return Err(parse_error());
        }
        if c == '\'' {
            self.pos += 1;
            let inner = self.parse_expr()?;
            return Ok(Value::List(vec![Value::Sym("quote".to_string()), inner]));
        }
        let start = self.pos;
        while self.pos < self.chars.len() {
            let ch = self.chars[self.pos];
            if ch == ' '
                || ch == '\t'
                || ch == '\n'
                || ch == '\r'
                || ch == '('
                || ch == ')'
                || ch == '\''
                || ch == ';'
            {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err(parse_error());
        }
        let atom: String = self.chars[start..self.pos].iter().collect();
        if is_int_token(&atom) {
            match atom.parse::<i64>() {
                Ok(n) => Ok(Value::Int(n)),
                Err(_) => Err(parse_error()),
            }
        } else {
            Ok(Value::Sym(atom))
        }
    }

    fn parse_all(&mut self) -> Result<Vec<Value>, String> {
        let mut forms = Vec::new();
        self.skip_space();
        while self.pos < self.chars.len() {
            forms.push(self.parse_expr()?);
            self.skip_space();
        }
        Ok(forms)
    }
}

fn display(value: &Value) -> String {
    match value {
        Value::Nil => "()".to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Sym(s) => s.clone(),
        Value::List(items) => {
            let mut out = String::from("(");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(' ');
                }
                out.push_str(&display(item));
            }
            out.push(')');
            out
        }
        Value::Closure { .. } => "<lambda>".to_string(),
        Value::Builtin(name) => format!("<builtin:{name}>"),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Nil => false,
        _ => true,
    }
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Sym(x), Value::Sym(y)) => x == y,
        (Value::List(xs), Value::List(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| values_equal(x, y))
        }
        _ => false,
    }
}

fn int_at(args: &[Value], index: usize) -> Result<i64, String> {
    match &args[index] {
        Value::Int(n) => Ok(*n),
        _ => Err(type_error()),
    }
}

fn call_builtin(name: &str, args: Vec<Value>) -> Result<Value, String> {
    match name {
        "+" => {
            let mut total = 0i64;
            for i in 0..args.len() {
                total = total.wrapping_add(int_at(&args, i)?);
            }
            Ok(Value::Int(total))
        }
        "*" => {
            let mut total = 1i64;
            for i in 0..args.len() {
                total = total.wrapping_mul(int_at(&args, i)?);
            }
            Ok(Value::Int(total))
        }
        "-" => {
            if args.is_empty() {
                return Err(arity_error());
            }
            let first = int_at(&args, 0)?;
            if args.len() == 1 {
                return Ok(Value::Int(first.wrapping_neg()));
            }
            let mut total = first;
            for i in 1..args.len() {
                total = total.wrapping_sub(int_at(&args, i)?);
            }
            Ok(Value::Int(total))
        }
        "/" | "%" => {
            if args.len() != 2 {
                return Err(arity_error());
            }
            let a = int_at(&args, 0)?;
            let b = int_at(&args, 1)?;
            if b == 0 {
                return Err("division by zero".to_string());
            }
            if name == "/" {
                Ok(Value::Int(a.wrapping_div(b)))
            } else {
                Ok(Value::Int(a.wrapping_rem(b)))
            }
        }
        "=" => {
            if args.len() != 2 {
                return Err(arity_error());
            }
            Ok(Value::Bool(values_equal(&args[0], &args[1])))
        }
        "<" | ">" | "<=" | ">=" => {
            if args.len() != 2 {
                return Err(arity_error());
            }
            let a = int_at(&args, 0)?;
            let b = int_at(&args, 1)?;
            let result = match name {
                "<" => a < b,
                ">" => a > b,
                "<=" => a <= b,
                _ => a >= b,
            };
            Ok(Value::Bool(result))
        }
        "list" => {
            if args.is_empty() {
                Ok(Value::Nil)
            } else {
                Ok(Value::List(args))
            }
        }
        "cons" => {
            if args.len() != 2 {
                return Err(arity_error());
            }
            match &args[1] {
                Value::Nil => Ok(Value::List(vec![args[0].clone()])),
                Value::List(items) => {
                    let mut out = Vec::with_capacity(items.len() + 1);
                    out.push(args[0].clone());
                    out.extend(items.iter().cloned());
                    Ok(Value::List(out))
                }
                _ => Err("cons expects a list".to_string()),
            }
        }
        "car" => {
            if args.len() != 1 {
                return Err(arity_error());
            }
            match &args[0] {
                Value::List(items) => {
                    if items.is_empty() {
                        return Err("car of empty list".to_string());
                    }
                    Ok(items[0].clone())
                }
                Value::Nil => Err("car of empty list".to_string()),
                _ => Err(type_error()),
            }
        }
        "cdr" => {
            if args.len() != 1 {
                return Err(arity_error());
            }
            match &args[0] {
                Value::List(items) => {
                    if items.len() <= 1 {
                        Ok(Value::Nil)
                    } else {
                        Ok(Value::List(items[1..].to_vec()))
                    }
                }
                Value::Nil => Err("cdr of empty list".to_string()),
                _ => Err(type_error()),
            }
        }
        "null?" => {
            if args.len() != 1 {
                return Err(arity_error());
            }
            Ok(Value::Bool(matches!(&args[0], Value::Nil)))
        }
        "list?" => {
            if args.len() != 1 {
                return Err(arity_error());
            }
            Ok(Value::Bool(matches!(
                &args[0],
                Value::List(_) | Value::Nil
            )))
        }
        _ => Err("not a function".to_string()),
    }
}

struct Interp {
    frames: Vec<Frame>,
}

impl Interp {
    fn new() -> Interp {
        let mut interp = Interp {
            frames: vec![Frame {
                parent: None,
                names: Vec::new(),
                vals: Vec::new(),
            }],
        };
        for name in [
            "+", "-", "*", "/", "%", "=", "<", ">", "<=", ">=", "list", "cons", "car", "cdr",
            "null?", "list?",
        ] {
            interp.define(0, name, Value::Builtin(name.to_string()));
        }
        interp
    }

    fn define(&mut self, env: usize, name: &str, value: Value) {
        let frame = &mut self.frames[env];
        if let Some(index) = frame.names.iter().position(|n| n == name) {
            frame.vals[index] = value;
        } else {
            frame.names.push(name.to_string());
            frame.vals.push(value);
        }
    }

    fn lookup(&self, env: usize, name: &str) -> Option<Value> {
        let mut current = Some(env);
        while let Some(index) = current {
            let frame = &self.frames[index];
            if let Some(pos) = frame.names.iter().position(|n| n == name) {
                return Some(frame.vals[pos].clone());
            }
            current = frame.parent;
        }
        None
    }

    fn new_frame(&mut self, parent: usize) -> usize {
        self.frames.push(Frame {
            parent: Some(parent),
            names: Vec::new(),
            vals: Vec::new(),
        });
        self.frames.len() - 1
    }

    fn eval(&mut self, expr: &Value, env: usize) -> Result<Value, String> {
        match expr {
            Value::Nil | Value::Bool(_) | Value::Int(_) => Ok(expr.clone()),
            Value::Sym(name) => match self.lookup(env, name) {
                Some(value) => Ok(value),
                None => Err(format!("unbound symbol: {name}")),
            },
            Value::List(items) => self.eval_list(items, env),
            Value::Closure { .. } | Value::Builtin(_) => Ok(expr.clone()),
        }
    }

    fn eval_list(&mut self, items: &[Value], env: usize) -> Result<Value, String> {
        if items.is_empty() {
            return Ok(Value::Nil);
        }
        if let Value::Sym(name) = &items[0] {
            match name.as_str() {
                "quote" => {
                    if items.len() != 2 {
                        return Err(arity_error());
                    }
                    return Ok(items[1].clone());
                }
                "if" => return self.eval_if(items, env),
                "define" => return self.eval_define(items, env),
                "lambda" => return self.eval_lambda(items, env),
                "let" => return self.eval_let(items, env),
                "begin" => {
                    let mut result = Value::Nil;
                    for item in &items[1..] {
                        result = self.eval(item, env)?;
                    }
                    return Ok(result);
                }
                _ => {}
            }
        }
        let func = self.eval(&items[0], env)?;
        let mut args = Vec::with_capacity(items.len() - 1);
        for item in &items[1..] {
            args.push(self.eval(item, env)?);
        }
        self.apply(func, args)
    }

    fn eval_if(&mut self, items: &[Value], env: usize) -> Result<Value, String> {
        if items.len() != 3 && items.len() != 4 {
            return Err(arity_error());
        }
        let cond = self.eval(&items[1], env)?;
        if truthy(&cond) {
            return self.eval(&items[2], env);
        }
        if items.len() == 4 {
            return self.eval(&items[3], env);
        }
        Ok(Value::Nil)
    }

    fn parse_params(sig: &[Value]) -> Result<Vec<String>, String> {
        let mut params = Vec::new();
        for item in sig {
            match item {
                Value::Sym(name) => params.push(name.clone()),
                _ => return Err(type_error()),
            }
        }
        Ok(params)
    }

    fn eval_define(&mut self, items: &[Value], env: usize) -> Result<Value, String> {
        if items.len() < 3 {
            return Err(arity_error());
        }
        match &items[1] {
            Value::Sym(name) => {
                if items.len() != 3 {
                    return Err(arity_error());
                }
                let value = self.eval(&items[2], env)?;
                self.define(env, name, value);
                Ok(Value::Nil)
            }
            Value::List(sig) => {
                if sig.is_empty() {
                    return Err(parse_error());
                }
                let name = match &sig[0] {
                    Value::Sym(name) => name.clone(),
                    _ => return Err(type_error()),
                };
                let params = Interp::parse_params(&sig[1..])?;
                let body = items[2..].to_vec();
                self.define(
                    env,
                    &name,
                    Value::Closure {
                        params,
                        body,
                        env,
                    },
                );
                Ok(Value::Nil)
            }
            _ => Err(type_error()),
        }
    }

    fn eval_lambda(&mut self, items: &[Value], env: usize) -> Result<Value, String> {
        if items.len() < 3 {
            return Err(arity_error());
        }
        let params = match &items[1] {
            Value::List(sig) => Interp::parse_params(sig)?,
            _ => return Err(type_error()),
        };
        Ok(Value::Closure {
            params,
            body: items[2..].to_vec(),
            env,
        })
    }

    fn eval_let(&mut self, items: &[Value], env: usize) -> Result<Value, String> {
        if items.len() < 3 {
            return Err(arity_error());
        }
        let bindings = match &items[1] {
            Value::List(bindings) => bindings,
            _ => return Err(type_error()),
        };
        let mut names = Vec::new();
        let mut vals = Vec::new();
        for binding in bindings {
            let pair = match binding {
                Value::List(pair) => pair,
                _ => return Err(type_error()),
            };
            if pair.len() != 2 {
                return Err(parse_error());
            }
            let name = match &pair[0] {
                Value::Sym(name) => name.clone(),
                _ => return Err(type_error()),
            };
            let value = self.eval(&pair[1], env)?;
            names.push(name);
            vals.push(value);
        }
        let child = self.new_frame(env);
        for (name, value) in names.iter().zip(vals.into_iter()) {
            self.define(child, name, value);
        }
        let mut result = Value::Nil;
        for item in &items[2..] {
            result = self.eval(item, child)?;
        }
        Ok(result)
    }

    fn apply(&mut self, func: Value, args: Vec<Value>) -> Result<Value, String> {
        match func {
            Value::Builtin(name) => call_builtin(&name, args),
            Value::Closure { params, body, env } => {
                if args.len() != params.len() {
                    return Err(arity_error());
                }
                let call_env = self.new_frame(env);
                for (name, value) in params.iter().zip(args.into_iter()) {
                    self.define(call_env, name, value);
                }
                let mut result = Value::Nil;
                for item in &body {
                    result = self.eval(item, call_env)?;
                }
                Ok(result)
            }
            _ => Err("not a function".to_string()),
        }
    }
}

fn is_define_form(expr: &Value) -> bool {
    match expr {
        Value::List(items) => matches!(
            items.first(),
            Some(Value::Sym(name)) if name == "define"
        ),
        _ => false,
    }
}

fn read_or_exit(path: &str) -> String {
    match fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => {
            eprint!("error: cannot read file\n");
            process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        eprint!("usage: zlisp <program>\n");
        process::exit(2);
    }
    let source = read_or_exit(&args[1]);
    let mut parser = Parser {
        chars: source.chars().collect(),
        pos: 0,
    };
    let forms = match parser.parse_all() {
        Ok(forms) => forms,
        Err(_) => {
            eprint!("error: parse error\n");
            process::exit(1);
        }
    };
    let mut interp = Interp::new();
    for form in &forms {
        match interp.eval(form, 0) {
            Ok(value) => {
                if !is_define_form(form) {
                    println!("{}", display(&value));
                }
            }
            Err(message) => {
                eprint!("error: {message}\n");
                process::exit(1);
            }
        }
    }
}
