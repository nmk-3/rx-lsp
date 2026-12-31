//! Exact ordinary PHP missing-required-argument diagnostics.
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

fn position(text: &str, at: usize) -> Value {
    let p = &text[..at];
    json!({"line":p.matches('\n').count(),"character":p.rsplit('\n').next().unwrap().encode_utf16().count()})
}
#[test]
fn exact_php_required_call_reports_only_missing_fixed_arguments() {
    let positives = [
        (
            "<?php function f(int $a, string $b): int { return $a; } f(1);",
            2,
            1,
        ),
        ("<?php function f($a) { return $a; } f();", 1, 0),
        (
            "<?php\nfunction f(array $a, $b) { return $a; }\nf([1, 2]);",
            2,
            1,
        ),
        ("<?php function f($a,$b) { return '🌱'; } f('hi');", 2, 1),
        ("<?php function f($a,$b,$c) { return $a; } f(1,);", 3, 1),
    ];
    let negatives = [
        "<?php function f($a,$b) { return $a; } f(1,2);",
        "<?php function f($a) { return $a; } f(1,2);",
        "<?php function f($a=1) { return $a; } f();",
        "<?php function f(...$a) { return $a; } f();",
        "<?php function f($a,$b) { return $a; } f(a: 1);",
        "<?php function f($a,$b) { return $a; } f(...[1]);",
        "<?php function f(&$a) { return $a; } f();",
        "<?php function f($a) { return $a; } F();",
        "<?php namespace App; function f($a) { return $a; } f();",
        "<?php if (true) { function f($a) { return $a; } } f();",
        "<?php function f($a) { return $a; } echo 2; f();",
        "<?php function f($a) { return $a; } $f();",
        "<?php function f($a,$b) { return $a; } f(g());",
        "<?php function f($a,$b) { return $a; } f($x);",
        "<?php function f($a) { return $a; } f()",
        "<?php function f($a) { return $a; } f(); echo 1;",
        "<?php function f($a) { return $a; } f(); ?>",
    ];
    let mut frames = initialized();
    for (i, (text, _, _)) in positives.iter().enumerate() {
        frames.push(open(&format!("untitled:php-call-p{i}.php"), "php", text));
    }
    for (i, text) in negatives.iter().enumerate() {
        frames.push(open(&format!("untitled:php-call-n{i}.php"), "php", text));
    }
    let uri = "untitled:php-call-edit.php";
    frames.push(open(uri, "php", positives[0].0));
    frames.push(replace(uri, 2, negatives[0]));
    frames.push(replace(uri, 3, positives[0].0));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (text, required, received)) in positives.iter().enumerate() {
        let p = publications(&replies, &format!("untitled:php-call-p{i}.php"));
        assert_eq!(p.len(), 1);
        let diag = p[0]["diagnostics"].as_array().unwrap();
        assert_eq!(diag.len(), 1, "{text}: {diag:?}");
        let at = text.rfind("f(").unwrap();
        assert_eq!(
            diag[0]["range"],
            json!({"start":position(text,at),"end":position(text,at+1)})
        );
        assert_eq!(diag[0]["message"],format!("Function f requires at least {required} positional arguments; received {received}."));
    }
    for (i, text) in negatives.iter().enumerate() {
        let p = publications(&replies, &format!("untitled:php-call-n{i}.php"));
        assert_eq!(p.len(), 1);
        let diag = p[0]["diagnostics"].as_array().unwrap();
        assert!(
            !diag.iter().any(|d| d["message"]
                .as_str()
                .unwrap_or("")
                .contains("requires at least")),
            "{text}: {diag:?}"
        );
    }
    let p = publications(&replies, uri);
    assert_eq!(p.len(), 3);
    assert_eq!(p[0]["diagnostics"], p[2]["diagnostics"]);
    assert_eq!(p[1]["diagnostics"], json!([]));
}
