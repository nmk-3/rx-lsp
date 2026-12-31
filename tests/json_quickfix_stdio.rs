//! Strict, versioned JSON object missing-comma quick fix, public stdio only.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn exchange(messages: Vec<Value>) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for msg in messages {
                let body = msg.to_string();
                write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        server.wait_with_output().unwrap()
    });
    assert!(output.status.success());
    let mut bytes = output.stdout.as_slice();
    let mut results = Vec::new();
    while !bytes.is_empty() {
        let mut head = String::new();
        let mut length = None;
        loop {
            head.clear();
            assert_ne!(bytes.read_line(&mut head).unwrap(), 0);
            if head == "\r\n" {
                break;
            }
            let (name, value) = head.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("Content-Length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        results.push(serde_json::from_slice(&body).unwrap());
    }
    results
}

#[cfg(windows)]
const URI: &str = "file:///C:/rx-lsp-quickfix-fixture.json";
#[cfg(not(windows))]
const URI: &str = "file:///rx-lsp-quickfix-fixture.json";
const CODE: &str = "rx-lsp.json.objectMissingComma";
const MESSAGE: &str = "Expected ',' between values.";

fn init(versioned: bool, kinds: Value, pull: bool) -> Vec<Value> {
    let mut caps = json!({"workspace":{"workspaceEdit":{"documentChanges":versioned}},
        "textDocument":{"codeAction":{"codeActionLiteralSupport":{"codeActionKind":{"valueSet":kinds}}}}});
    if pull {
        caps["textDocument"]["diagnostic"] = json!({});
    }
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":caps}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}
fn position(text: &str, n: usize) -> Value {
    let before = &text[..n];
    let mut line = 0;
    let mut start = 0;
    let bytes = before.as_bytes();
    for (i, b) in bytes.iter().copied().enumerate() {
        if b == b'\n' || (b == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
            line += 1;
            start = i + 1;
        }
    }
    json!({"line":line,"character":before[start..].encode_utf16().count()})
}
fn range(text: &str, lo: usize, hi: usize) -> Value {
    json!({"start":position(text,lo),"end":position(text,hi)})
}
fn diagnostic(text: &str, key: &str) -> Value {
    let at = text.rfind(key).unwrap();
    json!({"range":range(text,at,at+key.len()),"source":"rx-lsp","severity":1,"code":CODE,"message":MESSAGE})
}
fn open(uri: &str, text: &str, version: i64) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"json","version":version,"text":text}}})
}
fn change(uri: &str, text: &str, version: i64) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}})
}
fn ask(uri: &str, id: u32, selection: Value, diag: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/codeAction","params":{
        "textDocument":{"uri":uri},"range":selection,"context":{"diagnostics":[diag],"only":["quickfix"]}}})
}
fn finish(frames: &mut Vec<Value>) {
    frames.push(json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}
fn response(frames: &[Value], id: u32) -> &Value {
    frames.iter().find(|f| f["id"] == id).unwrap()
}
fn result(frames: &[Value], id: u32) -> &Value {
    &response(frames, id)["result"]
}
fn published(frames: &[Value], version: i64) -> &Value {
    &frames
        .iter()
        .find(|f| {
            f["method"] == "textDocument/publishDiagnostics" && f["params"]["version"] == version
        })
        .unwrap()["params"]["diagnostics"]
}
fn fix(frames: &[Value], id: u32, uri: &str, text: &str, at: usize, version: i64, diag: &Value) {
    let actions = result(frames, id).as_array().unwrap();
    assert_eq!(actions.len(), 1, "{text}: {actions:?}");
    let a = &actions[0];
    assert_eq!(a["title"], "Insert missing comma");
    assert_eq!(a["kind"], "quickfix");
    assert_eq!(a["diagnostics"], json!([diag]));
    assert!(a.get("command").is_none());
    assert!(a["edit"].get("changes").is_none());
    assert_eq!(
        a["edit"]["documentChanges"],
        json!([{
            "textDocument":{"uri":uri,"version":version},"edits":[{"range":range(text,at,at),"newText":","}]
        }])
    );
    assert!(serde_json::from_str::<Value>(text).is_err());
    let mut corrected = text.to_owned();
    corrected.insert(at, ',');
    assert!(
        serde_json::from_str::<Value>(&corrected).is_ok(),
        "{corrected}"
    );
}
#[test]
fn exact_object_comma_proposal_preserves_bytes_and_utf16() {
    for (text, key, before) in [
        (r#"{"a":1 "b":2}"#, r#""b""#, r#"{"a":1"#),
        (
            r#"{"message":"🌱" "enabled":true}"#,
            r#""enabled""#,
            r#"{"message":"🌱""#,
        ),
        (
            "{\"a\":{\"x\":1}\r\n  \"b\":2}",
            r#""b""#,
            r#"{"a":{"x":1}"#,
        ),
        (r#"{"outer":{"a":1 "b":2}}"#, r#""b""#, r#"{"outer":{"a":1"#),
        ("{\"a\":[1,2]\n \"b\":true}", r#""b""#, r#"{"a":[1,2]"#),
        (r#"{"a":1 "":2}"#, r#""""#, r#"{"a":1"#),
    ] {
        let diag = diagnostic(text, key);
        let mut frames = init(true, json!(["quickfix"]), false);
        frames.push(open(URI, text, 1));
        frames.push(ask(URI, 2, diag["range"].clone(), diag.clone()));
        // Request a second time without applying: server must not mutate.
        frames.push(ask(URI, 3, diag["range"].clone(), diag.clone()));
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(
            result(&got, 1)["capabilities"]["codeActionProvider"],
            json!({"codeActionKinds":["quickfix"],"resolveProvider":false})
        );
        assert_eq!(published(&got, 1), &json!([diag]));
        fix(&got, 2, URI, text, before.len(), 1, &diag);
        fix(&got, 3, URI, text, before.len(), 1, &diag);
    }
}

#[test]
fn strict_declines_non_object_non_json_and_multiple_errors() {
    for (ext, text, key, code_expected) in [
        ("json", "[1 2]", "2", false),
        ("json", r#"["a" "b"]"#, r#""b""#, false),
        ("json", r#"["a" "b":2]"#, r#""b""#, false),
        ("json", r#"{"a" 1}"#, "1", false),
        ("json", r#"{"a":1"#, "1", false),
        ("json", r#"{"a":1 "b":bad}"#, r#""b""#, true),
        ("json", r#"{"a":1 "b":2 "c":3}"#, r#""b""#, true),
        ("json", r#"{"a":1 "b":2,}"#, r#""b""#, true),
        ("json", r#"{"a":1 "b":'x'}"#, r#""b""#, true),
        ("json", r#"{"a":1"b":2}"#, r#""b""#, false),
        ("json", r#"{"a":1 /*comment*/ "b":2}"#, r#""b""#, false),
        ("jsonc", r#"{"a":1 "b":2}"#, r#""b""#, false),
        ("json5", "{a:1 b:2}", "b", false),
        ("json", r#"{"a":1,"b":2}"#, r#""b""#, false),
    ] {
        let uri = URI.strip_suffix("json").unwrap().to_owned() + ext;
        let diag = diagnostic(text, key);
        let mut frames = init(true, json!(["quickfix"]), false);
        frames.push(open(&uri, text, 1));
        frames.push(ask(&uri, 2, diag["range"].clone(), diag));
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(result(&got, 2), &json!([]), "{text}");
        assert_eq!(
            published(&got, 1)
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == CODE),
            code_expected,
            "{text}: {}",
            published(&got, 1)
        );
    }
}
#[test]
fn client_capabilities_diagnostic_context_and_exact_range_are_required() {
    let text = r#"{"message":"🌱" "enabled":true}"#;
    let diag = diagnostic(text, r#""enabled""#);
    for (versioned, kinds) in [
        (false, json!(["quickfix"])),
        (true, json!(["refactor"])),
        (true, json!([])),
    ] {
        let mut frames = init(versioned, kinds, false);
        frames.push(open(URI, text, 1));
        frames.push(ask(URI, 2, diag["range"].clone(), diag.clone()));
        finish(&mut frames);
        let got = exchange(frames);
        assert!(result(&got, 1)["capabilities"]
            .get("codeActionProvider")
            .is_none());
        assert_eq!(result(&got, 2), &json!([]));
    }
    let mut frames = init(true, json!(["quickfix"]), false);
    frames.push(open(URI, text, 1));
    let mut wrong = diag.clone();
    wrong["code"] = json!("other");
    frames.push(ask(URI, 2, diag["range"].clone(), wrong));
    let mut wrong = diag.clone();
    wrong["source"] = json!("another-server");
    frames.push(ask(URI, 3, diag["range"].clone(), wrong));
    let mut wrong = diag.clone();
    wrong["range"] = range(text, 0, 1);
    frames.push(ask(URI, 4, diag["range"].clone(), wrong));
    frames.push(ask(URI, 5, range(text, 0, 1), diag.clone()));
    let mut other = ask(URI, 6, diag["range"].clone(), diag.clone());
    other["params"]["context"]["only"] = json!(["refactor"]);
    frames.push(other);
    let mut empty = ask(URI, 7, diag["range"].clone(), diag.clone());
    empty["params"]["context"]["diagnostics"] = json!([]);
    frames.push(empty);
    let emoji = text.find('🌱').unwrap();
    let mut inside = position(text, emoji);
    inside["character"] = json!(inside["character"].as_u64().unwrap() + 1);
    frames.push(ask(
        URI,
        8,
        json!({"start":inside,"end":inside}),
        diag.clone(),
    ));
    let at = text.find(" \"enabled").unwrap();
    frames.push(ask(URI, 9, diag["range"].clone(), diag.clone()));
    let mut wrong = diag.clone();
    wrong["message"] = json!("other diagnostic");
    frames.push(ask(URI, 10, diag["range"].clone(), wrong));
    let point = diag["range"]["start"].clone();
    frames.push(ask(
        URI,
        11,
        json!({"start":point,"end":point}),
        diag.clone(),
    ));
    frames.push(ask(
        URI,
        12,
        json!({"start":diag["range"]["end"],"end":diag["range"]["start"]}),
        diag.clone(),
    ));
    finish(&mut frames);
    let got = exchange(frames);
    for id in 2..=7 {
        assert_eq!(result(&got, id), &json!([]), "{id}");
    }
    assert_eq!(response(&got, 8)["error"]["code"], -32602);
    fix(&got, 9, URI, text, at, 1, &diag);
    assert_eq!(result(&got, 10), &json!([]));
    fix(&got, 11, URI, text, at, 1, &diag);
    assert_eq!(response(&got, 12)["error"]["code"], -32602);
}
#[test]
fn open_snapshot_lifecycle_version_and_pull_diagnostic() {
    let old = r#"{"a":1 "b":2}"#;
    let old_diag = diagnostic(old, r#""b""#);
    let new = r#"{"a":10 "b":2}"#;
    let new_diag = diagnostic(new, r#""b""#);
    let mut frames = init(true, json!(["quickfix"]), false);
    // Unopened URI cannot be read from disk.
    frames.push(ask(URI, 2, old_diag["range"].clone(), old_diag.clone()));
    frames.push(open(URI, old, 1));
    frames.push(ask(URI, 3, old_diag["range"].clone(), old_diag.clone()));
    frames.push(change(URI, r#"{"a":1,"b":2}"#, 2));
    frames.push(ask(URI, 4, old_diag["range"].clone(), old_diag.clone()));
    frames.push(change(URI, new, 3));
    frames.push(ask(URI, 5, old_diag["range"].clone(), old_diag.clone()));
    frames.push(ask(URI, 6, new_diag["range"].clone(), new_diag.clone()));
    // A malformed incremental notification makes the live buffer unavailable.
    frames.push(
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":URI,"version":4},"contentChanges":null}}),
    );
    frames.push(ask(URI, 7, new_diag["range"].clone(), new_diag.clone()));
    frames.push(change(URI, new, 5));
    frames.push(ask(URI, 8, new_diag["range"].clone(), new_diag.clone()));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":URI}}}));
    frames.push(ask(URI, 9, new_diag["range"].clone(), new_diag.clone()));
    finish(&mut frames);
    let got = exchange(frames);
    for id in [2, 4, 5, 7, 9] {
        assert_eq!(result(&got, id), &json!([]), "{id}");
    }
    fix(&got, 3, URI, old, 6, 1, &old_diag);
    fix(&got, 6, URI, new, 7, 3, &new_diag);
    fix(&got, 8, URI, new, 7, 5, &new_diag);
    let mut frames = init(true, json!(["quickfix"]), true);
    frames.push(open(URI, old, 21));
    frames.push(json!({"jsonrpc":"2.0","id":2,"method":"textDocument/diagnostic","params":{"textDocument":{"uri":URI}}}));
    frames.push(ask(URI, 3, old_diag["range"].clone(), old_diag.clone()));
    finish(&mut frames);
    let got = exchange(frames);
    assert_eq!(result(&got, 2)["items"], json!([old_diag]));
    fix(&got, 3, URI, old, 6, 21, &old_diag);
}

#[test]
fn quickfix_limits_decline_large_bytes_and_tokens() {
    let large = format!("{}{}", " ".repeat(64 * 1024), r#"{"a":1 "b":2}"#);
    let many = format!(
        "{{\"items\":[{}],\"a\":1 \"b\":2}}",
        vec!["0"; 4100].join(",")
    );
    for text in [large, many] {
        let diag = diagnostic(&text, r#""b""#);
        let mut frames = init(true, json!(["quickfix"]), false);
        frames.push(open(URI, &text, 1));
        frames.push(ask(URI, 2, diag["range"].clone(), diag));
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(result(&got, 2), &json!([]));
        assert!(published(&got, 1)
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"] == MESSAGE));
        assert!(!published(&got, 1)
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == CODE));
    }
}
