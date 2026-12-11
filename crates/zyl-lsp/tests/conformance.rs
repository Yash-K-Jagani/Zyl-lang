//! LSP conformance: a scripted session over the framed stdio protocol.

use std::io::Cursor;

use zyl_lsp::json::Value;

fn frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
}

fn read_frames(output: &[u8]) -> Vec<Value> {
    let text = String::from_utf8_lossy(output);
    let mut messages = Vec::new();
    let mut rest = text.as_ref();
    while let Some(header_end) = rest.find("\r\n\r\n") {
        let header = &rest[..header_end];
        let length: usize = header
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length:").map(str::trim))
            .expect("content length header")
            .parse()
            .expect("numeric content length");
        let body_start = header_end + 4;
        let body = &rest[body_start..body_start + length];
        messages.push(zyl_lsp::json::parse(body).expect("valid response JSON"));
        rest = &rest[body_start + length..];
    }
    messages
}

fn by_id(messages: &[Value], id: f64) -> &Value {
    messages
        .iter()
        .find(|message| message.get("id") == Some(&Value::Num(id)))
        .expect("response with id")
}

const SEEDED: &str =
    "fn f() -> int {\n    let x = 1;\n    x;\n}\nfn main() -> () { print(f()); }\n";
const CLEAN: &str =
    "fn parse() -> int { 3 }\nfn main() -> () { print(parse()); print(parse()); }\n";
const URI: &str = "file:///tmp/main.zyl";

#[test]
fn scripted_session_diagnostics_hover_actions_and_references() {
    let mut input = String::new();
    input.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    ));
    input.push_str(&frame(
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    ));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{URI}","text":{}}}}}}}"#,
        zyl_common::json::quote(SEEDED)
    )));
    // Hover on the name `f` (line 0, character 3).
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{URI}"}},"position":{{"line":0,"character":3}}}}}}"#
    )));
    // Code action at the stray `;` (line 2, character 5).
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"textDocument/codeAction","params":{{"textDocument":{{"uri":"{URI}"}},"range":{{"start":{{"line":2,"character":5}},"end":{{"line":2,"character":6}}}},"context":{{"diagnostics":[]}}}}}}"#
    )));
    // Replace the buffer with the clean program, then ask references
    // for `parse` from its definition (line 0, character 4).
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{URI}"}},"contentChanges":[{{"text":{}}}]}}}}"#,
        zyl_common::json::quote(CLEAN)
    )));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":4,"method":"textDocument/references","params":{{"textDocument":{{"uri":"{URI}"}},"position":{{"line":0,"character":4}},"context":{{"includeDeclaration":true}}}}}}"#
    )));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":5,"method":"textDocument/completion","params":{{"textDocument":{{"uri":"{URI}"}},"position":{{"line":1,"character":0}}}}}}"#
    )));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":7,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{URI}"}},"position":{{"line":0,"character":4}},"newName":"scan"}}}}"#
    )));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":8,"method":"textDocument/semanticTokens/full","params":{{"textDocument":{{"uri":"{URI}"}}}}}}"#
    )));
    // Malformed text must not kill the session: the parse error becomes a
    // diagnostic, and a later request still gets a response.
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{URI}"}},"contentChanges":[{{"text":{}}}]}}}}"#,
        zyl_common::json::quote("fn main( -> () {")
    )));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":9,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{URI}"}},"position":{{"line":0,"character":0}}}}}}"#
    )));
    input.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":6,"method":"shutdown","params":null}"#,
    ));
    input.push_str(&frame(r#"{"jsonrpc":"2.0","method":"exit"}"#));

    let mut output: Vec<u8> = Vec::new();
    let code = zyl_lsp::serve(Cursor::new(input.into_bytes()), &mut output);
    assert_eq!(code, 0, "clean shutdown exits 0");
    let messages = read_frames(&output);

    let initialize = by_id(&messages, 1.0);
    let capabilities = initialize
        .get("result")
        .and_then(|result| result.get("capabilities"))
        .expect("capabilities");
    assert_eq!(capabilities.get("hoverProvider"), Some(&Value::Bool(true)));

    // The seeded buffer published E2003; the clean change cleared it.
    let publishes: Vec<&Value> = messages
        .iter()
        .filter(|message| {
            message.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
        })
        .collect();
    assert_eq!(
        publishes.len(),
        3,
        "open + clean + broken publishes: {publishes:?}"
    );
    let first = publishes[0]
        .get("params")
        .and_then(|p| p.get("diagnostics"));
    let first = first.and_then(Value::as_arr).expect("diagnostics array");
    assert!(
        first
            .iter()
            .any(|diagnostic| { diagnostic.get("code").and_then(Value::as_str) == Some("E2003") }),
        "seeded diagnostic: {first:?}"
    );
    let second = publishes[1]
        .get("params")
        .and_then(|p| p.get("diagnostics"));
    assert_eq!(second.and_then(Value::as_arr).map(<[Value]>::len), Some(0));
    let third = publishes[2]
        .get("params")
        .and_then(|p| p.get("diagnostics"))
        .and_then(Value::as_arr)
        .expect("diagnostics array");
    assert!(
        third
            .iter()
            .any(|diagnostic| diagnostic.get("code").and_then(Value::as_str) == Some("E0001")),
        "parse diagnostic after malformed change: {third:?}"
    );
    let after_break = by_id(&messages, 9.0);
    assert!(
        after_break.get("error").is_none(),
        "server stays alive: {after_break:?}"
    );

    let hover = by_id(&messages, 2.0);
    let hover_text = hover
        .get("result")
        .and_then(|result| result.get("contents"))
        .and_then(|contents| contents.get("value"))
        .and_then(Value::as_str)
        .expect("hover text");
    assert!(hover_text.contains("fn f()"), "hover: {hover_text}");

    let action = by_id(&messages, 3.0);
    let action_text = action.to_string();
    assert!(
        action_text.contains("quickfix"),
        "code action: {action_text}"
    );
    assert!(
        action_text.contains("newText"),
        "code action: {action_text}"
    );

    let references = by_id(&messages, 4.0);
    let references = references
        .get("result")
        .and_then(Value::as_arr)
        .expect("references array");
    assert_eq!(references.len(), 2, "two call sites: {references:?}");

    let completion = by_id(&messages, 5.0);
    let completion_text = completion.to_string();
    assert!(
        completion_text.contains("parse"),
        "completion: {completion_text}"
    );
    assert!(
        completion_text.contains("while"),
        "completion: {completion_text}"
    );

    let rename = by_id(&messages, 7.0);
    let rename_text = rename.to_string();
    assert!(rename_text.contains("\"scan\""), "rename: {rename_text}");
    let edits = rename
        .get("result")
        .and_then(|result| result.get("changes"))
        .and_then(|changes| changes.get(URI))
        .and_then(Value::as_arr)
        .expect("rename edits");
    assert_eq!(edits.len(), 3, "definition + two call sites: {edits:?}");

    let tokens = by_id(&messages, 8.0);
    let data = tokens
        .get("result")
        .and_then(|result| result.get("data"))
        .and_then(Value::as_arr)
        .expect("semantic token data");
    assert!(!data.is_empty(), "tokens: {tokens:?}");
    // First token is `fn` at 0:0, length 2, type 0 (keyword).
    assert_eq!(data[0], Value::Num(0.0));
    assert_eq!(data[2], Value::Num(2.0));
    assert_eq!(data[3], Value::Num(0.0));
}

#[test]
fn unknown_requests_get_method_not_found_and_exit_without_shutdown_is_1() {
    let mut input = String::new();
    input.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":9,"method":"textDocument/formatting","params":{}}"#,
    ));
    input.push_str(&frame(r#"{"jsonrpc":"2.0","method":"exit"}"#));
    let mut output: Vec<u8> = Vec::new();
    let code = zyl_lsp::serve(Cursor::new(input.into_bytes()), &mut output);
    assert_eq!(code, 1, "exit without shutdown is 1");
    let messages = read_frames(&output);
    let response = by_id(&messages, 9.0);
    let error_code = response
        .get("error")
        .and_then(|error| error.get("code"))
        .cloned();
    assert_eq!(error_code, Some(Value::Num(-32601.0)), "{response:?}");
}
