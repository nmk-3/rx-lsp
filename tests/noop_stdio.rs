//! End-to-end no-op edit and local diagnostic cache lifecycle regressions.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn session(mut frames: Vec<Value>, pull: bool) -> Vec<Value> {
    let capabilities = if pull {
        json!({"textDocument":{"diagnostic":{}}})
    } else {
        json!({})
    };
    let mut messages = vec![
        request(0, "initialize", json!({"capabilities":capabilities})),
        notification("initialized", json!({})),
    ];
    messages.append(&mut frames);
    messages.extend([
        request(999, "shutdown", Value::Null),
        notification("exit", Value::Null),
    ]);

    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for message in messages {
                let body = message.to_string();
                write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        server.wait_with_output().unwrap()
    });
    assert!(output.status.success());
    let mut bytes = output.stdout.as_slice();
    let mut replies = Vec::new();
    while !bytes.is_empty() {
        let mut length = None;
        loop {
            let mut header = String::new();
            assert_ne!(bytes.read_line(&mut header).unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            let (name, value) = header.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        let message: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(message["jsonrpc"], "2.0");
        replies.push(message);
    }
    replies
}

fn request(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params})
}
fn open(uri: &str, lang: &str, version: i64, text: &str) -> Value {
    notification(
        "textDocument/didOpen",
        json!({
            "textDocument":{"uri":uri,"languageId":lang,"version":version,"text":text}
        }),
    )
}
fn close(uri: &str) -> Value {
    notification("textDocument/didClose", json!({"textDocument":{"uri":uri}}))
}
fn change(uri: &str, version: i64, edits: Vec<Value>) -> Value {
    notification(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":version},"contentChanges":edits
        }),
    )
}
fn edit(line: u32, start: usize, end: usize, text: &str) -> Value {
    json!({"range":{"start":{"line":line,"character":start},"end":{"line":line,"character":end}},"text":text})
}
fn doc(id: u32, method: &str, uri: &str) -> Value {
    request(id, method, json!({"textDocument":{"uri":uri}}))
}
fn diag(id: u32, uri: &str) -> Value {
    doc(id, "textDocument/diagnostic", uri)
}
fn hover(id: u32, uri: &str) -> Value {
    request(
        id,
        "textDocument/hover",
        json!({
            "textDocument":{"uri":uri},"position":{"line":1,"character":13}
        }),
    )
}
fn result(replies: &[Value], id: u32) -> &Value {
    let r = replies.iter().find(|r| r["id"] == id).unwrap();
    r.get("result")
        .unwrap_or_else(|| panic!("request {id} failed: {r}"))
}

#[test]
fn identical_incremental_edits_preserve_live_features_and_versions() {
    let a = "file:///rx-lsp-noop/a.rs";
    let b = "file:///rx-lsp-noop/b.rs";
    let prefix = "fn f(){ let value: bool = ";
    let col = prefix.encode_utf16().count();
    let bad = format!("// 🌱\r\n{prefix}1; }}");
    let good = format!("// 🌱\r\n{prefix}true; }}");
    let bad_b = "fn g(){ let number: i32 = \"bad\"; }";
    let replies = session(
        vec![
            open(a, "rust", 1, &bad),
            open(b, "rust", 1, bad_b),
            diag(10, a),
            diag(11, b),
            diag(12, a),
            hover(13, a),
            doc(14, "textDocument/documentSymbol", a),
            doc(15, "textDocument/semanticTokens/full", a),
            // Same UTF-16 scalar, then a batch of exact no-op edits.
            change(a, 2, vec![edit(0, 3, 5, "🌱")]),
            change(
                a,
                3,
                vec![edit(1, col, col + 1, "1"), edit(1, col, col, "")],
            ),
            diag(16, a),
            diag(17, b),
            hover(18, a),
            doc(19, "textDocument/documentSymbol", a),
            doc(20, "textDocument/semanticTokens/full", a),
            // Both equal and older versions must remain ignored despite
            // optimization of the no-op update.
            change(a, 3, vec![json!({"text":good})]),
            change(a, 2, vec![json!({"text":good})]),
            diag(21, a),
            change(a, 4, vec![edit(1, col, col + 1, "true")]),
            diag(22, a),
            diag(23, b),
            // A legal equal-content full replacement remains synchronized
            // and advances the version. It need not preserve Arc identity.
            change(a, 5, vec![json!({"text":good})]),
            change(a, 4, vec![json!({"text":bad})]),
            diag(24, a),
            // A no-op in an invalid batch is not a successful update.
            change(a, 6, vec![edit(0, 3, 5, "🌱"), edit(0, 4, 5, "bad")]),
            diag(25, a),
            diag(26, b),
            doc(27, "textDocument/documentSymbol", a),
            // A range-only change cannot recover an unavailable document.
            change(a, 7, vec![edit(1, col, col + 4, "true")]),
            diag(28, a),
            change(a, 8, vec![json!({"text":bad})]),
            diag(29, a),
            diag(30, b),
            doc(31, "textDocument/documentSymbol", a),
        ],
        true,
    );
    let items = |id| &result(&replies, id)["items"];
    let baseline = items(10);
    let other = items(11);
    assert_eq!(baseline.as_array().unwrap().len(), 1);
    assert_eq!(other.as_array().unwrap().len(), 1);
    assert_ne!(baseline, other);
    for id in [12, 16, 21, 29] {
        assert_eq!(items(id), baseline, "diagnostic {id}");
    }
    for id in [17, 23, 26, 30] {
        assert_eq!(items(id), other, "other document {id}");
    }
    for id in [22, 24] {
        assert_eq!(items(id), &json!([]));
    }
    assert_eq!(items(25).as_array().unwrap().len(), 1);
    assert_eq!(items(25)[0]["severity"], 2);
    assert_eq!(items(28), items(25));
    assert!(!result(&replies, 13).is_null());
    assert_eq!(result(&replies, 13), result(&replies, 18));
    let symbols = result(&replies, 14);
    assert!(!symbols.as_array().unwrap().is_empty());
    assert_eq!(symbols, result(&replies, 19));
    assert_eq!(symbols, result(&replies, 31));
    assert!(result(&replies, 27).is_null()); // Unavailable source is not an empty outline.
    let tokens = &result(&replies, 15)["data"];
    assert!(!tokens.as_array().unwrap().is_empty());
    assert_eq!(tokens, &result(&replies, 20)["data"]);
    assert!(!replies
        .iter()
        .any(|r| r["method"] == "textDocument/publishDiagnostics"));
}

#[test]
fn no_op_cache_never_crosses_exact_alias_close_or_language_reopen() {
    let a = "file:///rx-lsp-noop/a.rs";
    let alias = "file:///rx-lsp-noop/%61.rs";
    let b = "file:///rx-lsp-noop/b.rs";
    let bad = "fn f(){let value: bool = 1;}";
    let good = "fn f(){let value: bool = true;}";
    let replies = session(
        vec![
            open(a, "rust", 1, bad),
            open(b, "rust", 1, bad),
            diag(10, a),
            diag(11, b),
            // Simultaneous alternate URI is rejected; the original exact
            // source and its diagnostic result must not be replaced.
            open(alias, "rust", 1, good),
            diag(12, alias),
            diag(13, a),
            close(alias),
            diag(14, a),
            close(a),
            diag(15, a),
            diag(16, b),
            open(alias, "rust", 1, good),
            diag(17, alias),
            change(alias, 2, vec![edit(0, 3, 4, "f")]),
            diag(18, alias),
            diag(19, b),
            close(alias),
            diag(20, alias),
            open(a, "rust", 1, bad),
            diag(21, a),
            close(a),
            // Equal raw source with a new explicit language ID must not
            // borrow the previous Rust Source or semantic cache entry.
            open(a, "go", 1, bad),
            diag(22, a),
            close(a),
            open(a, "rust", 1, bad),
            diag(23, a),
            diag(24, b),
        ],
        true,
    );
    let items = |id| &result(&replies, id)["items"];
    let expected = items(10);
    assert_eq!(expected.as_array().unwrap().len(), 1);
    for id in [11, 13, 14, 16, 19, 21, 23, 24] {
        assert_eq!(items(id), expected, "diagnostic {id}");
    }
    for id in [12, 15, 17, 18, 20, 22] {
        assert_eq!(items(id), &json!([]), "diagnostic {id}");
    }
}

#[test]
fn push_no_op_reports_exact_new_version_and_does_not_accept_stale_edits() {
    let uri = "file:///rx-lsp-noop/push.rs";
    let bad = "fn f(){let value: bool = 1;}";
    let good = "fn f(){let value: bool = true;}";
    let replies = session(
        vec![
            open(uri, "rust", 1, bad),
            change(uri, 2, vec![edit(0, 3, 4, "f")]),
            change(uri, 2, vec![json!({"text":good})]),
            change(uri, 1, vec![json!({"text":good})]),
            change(uri, 3, vec![json!({"text":good})]),
            close(uri),
        ],
        false,
    );
    let p: Vec<_> = replies
        .iter()
        .filter(|f| f["method"] == "textDocument/publishDiagnostics")
        .map(|f| &f["params"])
        .collect();
    assert_eq!(p.len(), 4);
    assert_eq!(p[0]["version"], 1);
    assert_eq!(p[1]["version"], 2);
    assert_eq!(p[0]["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(p[0]["diagnostics"], p[1]["diagnostics"]);
    assert_eq!(p[2]["version"], 3);
    assert_eq!(p[2]["diagnostics"], json!([]));
    assert_eq!(p[3]["diagnostics"], json!([]));
}
