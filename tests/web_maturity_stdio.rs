//! Web-language maturity regressions through the public stdio protocol.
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
fn web_numeric_literals_and_zero_parameter_void_calls() {
    let cases = [
        ("json", "[0, -0, 1e+1000, .5, 1., -0xA, 1.e-3]", None),
        (
            "json",
            "{a: -0b10}",
            Some(("-0b10", "Invalid JSON numeric literal.")),
        ),
        (
            "json",
            "[1e+]",
            Some(("1e+", "Invalid JSON numeric literal.")),
        ),
        (
            "json",
            "[01]",
            Some(("01", "Invalid JSON numeric literal.")),
        ),
        (
            "json",
            "[.5 1.]",
            Some(("1.", "Expected ',' between values.")),
        ),
        (
            "typescript",
            "function refresh():void{} refresh(1);",
            Some((
                "refresh",
                "Function `refresh` expects 0 arguments, but received 1.",
            )),
        ),
        ("typescript", "function refresh():void{} refresh();", None),
        ("javascript", "function refresh(){} refresh(1);", None),
        ("typescript", "function refresh():any{} refresh(1);", None),
    ];
    let mut messages = initialized();
    for (i, (lang, source, _)) in cases.iter().enumerate() {
        let uri = format!("untitled:web-maturity-{i}");
        messages.push(open(&uri, lang, source));
    }
    messages.push(replace("untitled:web-maturity-1", 2, "{a: -0x10}"));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (_, source, expected)) in cases.iter().enumerate() {
        let uri = format!("untitled:web-maturity-{i}");
        let pubs = publications(&replies, &uri);
        let items = pubs[0]["diagnostics"].as_array().unwrap();
        if let Some((span, detail)) = expected {
            assert_eq!(items.len(), 1, "{source}: {items:?}");
            let start = source.rfind(span).unwrap();
            assert_eq!(
                items[0]["range"],
                json!({"start":{"line":0,"character":start},
                "end":{"line":0,"character":start + span.len()}})
            );
            assert_eq!(items[0]["message"], *detail);
        } else {
            assert!(items.is_empty(), "{source}: {items:?}");
        }
        if i == 1 {
            assert_eq!(pubs[1]["diagnostics"], json!([]));
        }
    }
}

#[test]
fn web_builtins_completion_has_exact_prefix_edits() {
    let cases = [
        (
            "html",
            "<button commandf></button>",
            "commandf",
            "commandfor",
        ),
        (
            "html",
            "<div aria-describ></div>",
            "aria-describ",
            "aria-describedby",
        ),
        (
            "css",
            "a{margin-inline-st:0}",
            "margin-inline-st",
            "margin-inline-start",
        ),
        (
            "css",
            "a{scroll-snap-al:none}",
            "scroll-snap-al",
            "scroll-snap-align",
        ),
        (
            "javascript",
            "const decoder = TextDec;",
            "TextDec",
            "TextDecoder",
        ),
        ("typescript", "type R = NonNull;", "NonNull", "NonNullable"),
    ];
    let mut messages = initialized();
    for (i, (lang, source, prefix, _)) in cases.iter().enumerate() {
        let uri = format!("untitled:web-complete-{i}");
        messages.push(open(&uri, lang, source));
        let end = source.find(prefix).unwrap() + prefix.len();
        messages.push(
            json!({"jsonrpc":"2.0","id":10+i,"method":"textDocument/completion",
            "params":{"textDocument":{"uri":uri},"position":{"line":0,"character":end}}}),
        );
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (_, source, prefix, expected)) in cases.iter().enumerate() {
        let reply = replies.iter().find(|r| r["id"] == 10 + i).unwrap();
        let items = reply["result"]["items"].as_array().unwrap();
        let item = items
            .iter()
            .find(|x| x["label"] == *expected)
            .unwrap_or_else(|| panic!("{source}: {items:?}"));
        let start = source.find(prefix).unwrap();
        assert_eq!(
            item["textEdit"]["range"],
            json!({"start":{"line":0,"character":start},
            "end":{"line":0,"character":start+prefix.len()}})
        );
        assert_eq!(item["textEdit"]["newText"], *expected);
    }
}

#[test]
fn web_css_formatting_preserves_selector_bytes() {
    let src = "li:nth-child(2n + 1)::marker{color:red}";
    let formatted = "li:nth-child(2n + 1)::marker {\n  color: red\n}";
    let bad = "li:nth-child(2 n + 1)::marker{color:red}";
    let uri = "untitled:web-format";
    let request = |id| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/formatting",
        "params":{"textDocument":{"uri":uri},"options":{"tabSize":2,"insertSpaces":true}}})
    };
    let mut messages = initialized();
    messages.push(open(uri, "css", src));
    messages.push(request(11));
    messages.push(replace(uri, 2, formatted));
    messages.push(request(12));
    messages.push(replace(uri, 3, bad));
    messages.push(request(13));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    let reply = |id| &replies.iter().find(|r| r["id"] == id).unwrap()["result"];
    let edits = reply(11).as_array().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["newText"], formatted);
    assert_eq!(
        edits[0]["range"],
        json!({"start":{"line":0,"character":0},"end":{"line":0,"character":src.len()}})
    );
    assert_eq!(reply(12), &json!([]));
    assert_eq!(reply(13), &json!([]));
}
