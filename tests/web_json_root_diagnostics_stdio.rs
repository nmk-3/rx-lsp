//! JSON single-root diagnostic regressions through the public stdio protocol.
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

fn pos(src: &str, byte: usize) -> Value {
    let before = &src[..byte];
    let line = before.bytes().filter(|&c| c == b'\n').count();
    let column = before.rsplit('\n').next().unwrap().encode_utf16().count();
    json!({"line":line,"character":column})
}

#[test]
fn json_complete_root_values_share_conservative_json5_rules() {
    let valid = [
        ("json", "null"),
        ("json", "true"),
        ("json", "-123.45"),
        ("json", "1e+1000"),
        ("json", r#""🌱日本語""#),
        ("json", r#"{"items":[1,true,null]}"#),
        ("json", "[1,2]"),
        ("jsonc", "/* prefix */ true // suffix"),
        ("json5", "+Infinity"),
        ("json5", "-NaN"),
        ("json5", "-0xA"),
        ("json5", ".5"),
        ("json5", "1."),
        ("json5", "1.e-3"),
        ("json5", "'single'"),
        ("json5", "{a:1,}"),
        // The conservative parser intentionally declines incomplete or
        // lexically unsupported documents rather than pile on diagnostics.
        ("json", ""),
        ("json", "tru"),
        ("json", "-"),
        ("json", r#""unfinished"#),
        ("json5", r#"{} \u0061"#),
        ("json5", "{élève:1}"),
        ("jsonc", "true /* unfinished"),
    ];
    let invalid = [
        ("json", "01", "01", "Invalid JSON numeric literal."),
        ("json5", "-0b10", "-0b10", "Invalid JSON numeric literal."),
        ("json5", "0x ", "0x", "Invalid JSON numeric literal."),
        ("json", "1e+ ", "1e+", "Invalid JSON numeric literal."),
        (
            "json",
            "undefined",
            "undefined",
            "Expected a JSON literal value.",
        ),
        ("json", "foo", "foo", "Expected a JSON literal value."),
        (
            "json",
            "true false",
            "false",
            "Expected end of document after the root value.",
        ),
        (
            "json",
            "null,",
            ",",
            "Expected end of document after the root value.",
        ),
        (
            "json",
            "[1] [2]",
            "[",
            "Expected end of document after the root value.",
        ),
        (
            "json",
            "{} null",
            "null",
            "Expected end of document after the root value.",
        ),
        (
            "json",
            r#""🌱" "次""#,
            r#""次""#,
            "Expected end of document after the root value.",
        ),
        (
            "json",
            "1 -2",
            "-2",
            "Expected end of document after the root value.",
        ),
        (
            "jsonc",
            "// prefix\ntrue /* comment */ false",
            "false",
            "Expected end of document after the root value.",
        ),
        ("json", ",", ",", "Expected a value."),
        // Existing complete-container diagnostics retain their exact span
        // and message rather than being replaced with a root error.
        (
            "json",
            r#"{"a" 1}"#,
            "1",
            "Expected ':' after the object key.",
        ),
        ("json", "[1 2]", "2", "Expected ',' between values."),
        (
            "json5",
            "{a: undefined}",
            "undefined",
            "Expected a JSON literal value.",
        ),
    ];
    let mut frames = initialized();
    for (i, (lang, src)) in valid.iter().enumerate() {
        frames.push(open(&format!("untitled:root-valid-{i}"), lang, src));
    }
    for (i, (lang, src, _, _)) in invalid.iter().enumerate() {
        frames.push(open(&format!("untitled:root-invalid-{i}"), lang, src));
    }
    let changed = "untitled:root-invalid-10";
    frames.push(replace(changed, 2, r#""🌱""#));
    frames.push(replace(changed, 1, r#""🌱" "次""#));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (_, src)) in valid.iter().enumerate() {
        let uri = format!("untitled:root-valid-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), 1, "{src:?}: {pubs:?}");
        assert_eq!(pubs[0]["diagnostics"], json!([]), "{src:?}");
    }
    for (i, (_, src, span, message)) in invalid.iter().enumerate() {
        let uri = format!("untitled:root-invalid-{i}");
        let pubs = publications(&replies, &uri);
        let items = pubs[0]["diagnostics"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{src:?}: {items:?}");
        let start = src.rfind(span).unwrap();
        assert_eq!(
            items[0]["range"],
            json!({"start":pos(src,start),"end":pos(src,start+span.len())})
        );
        assert_eq!(items[0]["message"], *message);
        if uri == changed {
            assert_eq!(pubs.len(), 2, "{pubs:?}");
            assert_eq!(pubs[1]["version"], 2);
            assert_eq!(pubs[1]["diagnostics"], json!([]));
        }
    }
}

#[test]
fn json_root_incremental_prefixes_defer_until_token_is_complete_or_terminated() {
    type EditStep = (&'static str, Option<&'static str>);
    type IncrementalCase = (&'static str, &'static str, &'static [EditStep]);
    let cases: &[IncrementalCase] = &[
        (
            "json",
            "t",
            &[("r", None), ("u", None), ("e", None), (" ", None)],
        ),
        (
            "json",
            "tru",
            &[(" ", Some("Expected a JSON literal value."))],
        ),
        ("json", "1", &[("e", None), ("+", None), ("2", None)]),
        (
            "json",
            "1e+",
            &[(" ", Some("Invalid JSON numeric literal."))],
        ),
        ("json5", "0", &[("x", None), ("A", None)]),
        (
            "json5",
            "0x",
            &[(" ", Some("Invalid JSON numeric literal."))],
        ),
        (
            "json",
            "-",
            &[("1", None), ("e", None), ("-", None), ("2", None)],
        ),
        ("json", r#"""#, &[("x", None), ("\"", None)]),
        (
            "json",
            "true",
            &[
                (" ", None),
                ("f", Some("Expected end of document after the root value.")),
                (
                    "alse",
                    Some("Expected end of document after the root value."),
                ),
            ],
        ),
    ];
    let mut messages = initialized();
    for (i, (lang, start, steps)) in cases.iter().enumerate() {
        let uri = format!("untitled:root-incremental-{i}");
        let mut source = start.to_string();
        messages.push(open(&uri, lang, &source));
        for (j, (suffix, _)) in steps.iter().enumerate() {
            let at = pos(&source, source.len());
            messages.push(json!({
                "jsonrpc":"2.0","method":"textDocument/didChange","params":{
                    "textDocument":{"uri":uri,"version":2+j},
                    "contentChanges":[{"range":{"start":at,"end":at},"text":suffix}]
                }
            }));
            source.push_str(suffix);
        }
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (_, start, steps)) in cases.iter().enumerate() {
        let uri = format!("untitled:root-incremental-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), steps.len() + 1, "{start}: {pubs:?}");
        assert_eq!(pubs[0]["diagnostics"], json!([]), "{start}");
        let mut source = start.to_string();
        for (j, (suffix, expected)) in steps.iter().enumerate() {
            source.push_str(suffix);
            let items = pubs[j + 1]["diagnostics"].as_array().unwrap();
            match expected {
                Some(message) => {
                    assert_eq!(items.len(), 1, "{source:?}: {items:?}");
                    assert_eq!(items[0]["message"], *message);
                }
                None => assert!(items.is_empty(), "{source:?}: {items:?}"),
            }
        }
    }
}
