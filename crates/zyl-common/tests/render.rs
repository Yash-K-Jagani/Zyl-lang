use zyl_common::{
    Diagnostic, SourceMap, Span,
    diagnostic::{Edit, Fix},
    render::render_human,
};

fn sample() -> (SourceMap, Diagnostic) {
    let mut map = SourceMap::new();
    let file = map.add("sample.zyl", "fn main() {\n    let x = a + b;\n}\n");
    let diagnostic = Diagnostic::error(
        "E2002",
        "cannot apply `+` to `int` and `float`",
        Span::new(file, 24, 29),
    )
    .with_primary_label("both operands must have the same type")
    .with_secondary(Span::new(file, 24, 25), "`a` is `int`")
    .with_help("convert one side explicitly")
    .with_fix(Fix {
        description: "insert ` as float` after `a` at 2:13".to_string(),
        edits: vec![Edit {
            span: Span::empty(file, 25),
            expected: String::new(),
            replacement: " as float".to_string(),
        }],
    });
    (map, diagnostic)
}

#[test]
fn renders_header_location_source_caret_help_and_fix() {
    let (map, diagnostic) = sample();
    let text = render_human(&diagnostic, &map);
    let expected = "\
error[E2002]: cannot apply `+` to `int` and `float`
  --> sample.zyl:2:13
  |
2 |     let x = a + b;
  |             ^^^^^ both operands must have the same type, `a` is `int`
  |
  = help: convert one side explicitly
  = fix: insert ` as float` after `a` at 2:13
";
    assert_eq!(text, expected);
}

#[test]
fn renders_an_empty_line_and_end_of_file() {
    let mut map = SourceMap::new();
    let file = map.add("empty.zyl", "");
    let diagnostic = Diagnostic::error("E0001", "unexpected end of file", Span::empty(file, 0))
        .with_help("expected an item, found the end of the file");
    let text = render_human(&diagnostic, &map);
    let expected = "\
error[E0001]: unexpected end of file
  --> empty.zyl:1:1
  |
1 |
  | ^
  |
  = help: expected an item, found the end of the file
";
    assert_eq!(text, expected);
}

#[test]
fn json_is_stable() {
    let (map, diagnostic) = sample();
    let json = zyl_common::json::diagnostic_to_json(&diagnostic, &map);
    let expected = concat!(
        r#"{"code":"E2002","severity":"error","message":"cannot apply `+` to `int` and `float`","#,
        r#""primary":{"span":{"file":"sample.zyl","start":24,"end":29},"message":"both operands must have the same type"},"#,
        r#""secondary":[{"span":{"file":"sample.zyl","start":24,"end":25},"message":"`a` is `int`"}],"#,
        r#""help":"convert one side explicitly","#,
        r#""fix":{"description":"insert ` as float` after `a` at 2:13","#,
        r#""edits":[{"span":{"file":"sample.zyl","start":25,"end":25},"expected":"","expected_hash":"cbf29ce484222325","replacement":" as float"}]}"#,
        r#","schema":1}"#
    );
    assert_eq!(json, expected);
}
