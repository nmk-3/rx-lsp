//! Exact standalone JS/TS literal numeric diagnostics through stdio.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn exchange(args: &[&str], messages: Vec<Value>) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .args(args)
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
        let frame: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        replies.push(frame);
    }
    replies
}

fn initialized() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}

fn finish(frames: &mut Vec<Value>) {
    frames.push(json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}

fn open(uri: &str, lang: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}
    }})
}

fn replace(uri: &str, version: i64, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
    }})
}

fn publications<'a>(frames: &'a [Value], uri: &str) -> Vec<&'a Value> {
    frames
        .iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri)
        .map(|m| &m["params"])
        .collect()
}

#[test]
fn definite_js_and_ts_intrinsic_numeric_errors() {
    let cases = [
        ("1n + 2", "+"),
        ("1 + 2n", "+"),
        ("1n - 2", "-"),
        ("3n * 2", "*"),
        ("3n / 2", "/"),
        ("3n % 2", "%"),
        ("3n ** 2", "**"),
        ("1n & 2", "&"),
        ("1n | 2", "|"),
        ("1n ^ 2", "^"),
        ("1n << 2", "<<"),
        ("1n >> 2", ">>"),
        ("1n >>> 2n", ">>>"),
        ("1n >>> 2", ">>>"),
        ("2 >>> 1n", ">>>"),
        ("+1n", "+"),
        ("1n + 2.5", "+"),
    ];
    let mut messages = initialized();
    let mut expected = Vec::new();
    for lang in ["javascript", "typescript"] {
        for (expr, op) in cases {
            let n = expected.len();
            let uri = format!("untitled:js-numeric-{n}");
            let src = format!("/* 🌱 */ const value = {expr};");
            let start = src.find(expr).unwrap() + expr.find(op).unwrap();
            let col = src[..start].encode_utf16().count();
            messages.push(open(&uri, lang, &src));
            messages.push(replace(&uri, 2, "const value = 1n + 2n;"));
            expected.push((uri, src, op, col));
        }
    }
    for (src, lang, op) in [
        ("const value:number = 1n + 2;", "typescript", "+"),
        ("function f() { let value=1n * 2; }", "javascript", "*"),
        ("let value = 1n / 2;", "javascript", "/"),
    ] {
        let uri = format!("untitled:js-numeric-{}", expected.len());
        messages.push(open(&uri, lang, src));
        messages.push(replace(&uri, 2, "const value=1n+2n;"));
        expected.push((uri, src.to_string(), op, src.find(op).unwrap()));
    }
    finish(&mut messages);
    let got = exchange(&["--stdio"], messages);
    for (uri, src, op, col) in expected {
        let p = publications(&got, &uri);
        assert_eq!(p.len(), 2, "{src}: {p:?}");
        let items = p[0]["diagnostics"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{src}: {items:?}");
        assert!(
            items[0]["message"].as_str().unwrap().contains("bigint"),
            "{src}: {items:?}"
        );
        assert_eq!(
            items[0]["range"],
            json!({"start":{"line":0,"character":col},"end":{"line":0,"character":col+op.len()}}),
            "{src}"
        );
        assert_eq!(p[1]["diagnostics"], json!([]), "{src}");
    }
}

#[test]
fn valid_js_coercion_and_unproven_initializer_unchanged() {
    let cases = [
        "const value=1n + 2n;",
        "const value=1n + '2';",
        "const value=1n < 2;",
        "const value=1n == 1;",
        "const value=1n ** 2n;",
        "const value=-1n;",
        "const value=1n && 2;",
        "const value=1n || 2;",
        "const value=1n >> 2n;",
        "const value=1 >> 2;",
        "const value=1 >>> 2;",
        "const value=+1;",
        "const value=1n + unknown;",
        "const value=1n + 2",
        "const value=1n + /* c */ 2;",
        "const value=1n +\n2;",
        "const value=(1n + 2);",
        "const value=1n + 2 + 3;",
        "const value=1n + 2, other=3;",
        "let value; value=1n+2;",
        "for (let value=1n+2; ; ) {}",
        "const value='1n + 2';",
        "// const value=1n + 2;",
        "const value=1n + 2 as any;",
        "const value=1n + true;",
        "const value=1n / 0n;",
    ];
    let mut messages = initialized();
    let mut uris = Vec::new();
    for lang in ["javascript", "typescript"] {
        for src in cases {
            let uri = format!("untitled:js-numeric-control-{}", uris.len());
            messages.push(open(&uri, lang, src));
            uris.push((uri, src));
        }
    }
    finish(&mut messages);
    let got = exchange(&["--stdio"], messages);
    for (uri, src) in uris {
        let items = publications(&got, &uri)[0]["diagnostics"]
            .as_array()
            .unwrap();
        assert!(
            items
                .iter()
                .all(|item| !item["message"].as_str().unwrap().contains("bigint literal")),
            "{src}: {items:?}"
        );
    }
}
