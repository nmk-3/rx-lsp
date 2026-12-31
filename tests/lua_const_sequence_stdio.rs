//! Bounded ordinary Lua 5.4 constant-assignment sequences.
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
fn exact_nonadjacent_lua_const_targets_keep_lexical_identity_and_utf16() {
    let positives = [
        "local x<const> = 1; local y=2; x=3",
        "local x<const> = 1\nlocal y=2\nx=3",
        "local x<close> = nil; local y=false; x=3",
        "do local x<const> = 1; local y=2; x=3 end",
        "local function f() local x<const> = 1; local y=2; local z='a'; x=3 end",
        "local note='🌱'; local x<const> = 1; local y=2; x=3",
        "local x<const> = 1; x=3",
    ];
    let negatives = [
        "local x<const> = 1; local y=2; return x",
        "local x<const> = 1; local y=2; local x=3; x=4",
        "local x<const> = 1; local y=f(); x=3",
        "local x<const> = 1; do local y=2; x=3 end",
        "local x<const> = 1; local y=2; y=3; x=4",
        "local x<const> = 1; local y,z=2,3; x=4",
        "local x<const> = 1; local y; x=4",
        "local x<const> = 1; local y=2; x=3+4",
        "local x=1; local y=2; x=3",
    ];
    let mut frames = initialized();
    for (i, s) in positives.iter().enumerate() {
        frames.push(open(&format!("untitled:lua-const-seq-{i}"), "lua", s));
    }
    for (i, s) in negatives.iter().enumerate() {
        frames.push(open(&format!("untitled:lua-const-neg-{i}"), "lua", s));
    }
    let uri = "untitled:lua-const-edit";
    frames.push(open(uri, "lua", positives[0]));
    frames.push(replace(uri, 2, negatives[0]));
    frames.push(replace(uri, 3, positives[0]));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, s) in positives.iter().enumerate() {
        let p = publications(&replies, &format!("untitled:lua-const-seq-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        let at = s.rfind("x=").unwrap();
        assert_eq!(d.len(), 1, "{s:?}: {d:?}");
        assert_eq!(d[0]["message"], "Cannot assign to constant 'x'.");
        assert_eq!(
            d[0]["range"],
            json!({"start":position(s,at),"end":position(s,at+1)})
        );
    }
    for (i, s) in negatives.iter().enumerate() {
        assert_eq!(
            publications(&replies, &format!("untitled:lua-const-neg-{i}"))[0]["diagnostics"],
            json!([]),
            "{s:?}"
        );
    }
    let p = publications(&replies, uri);
    assert_eq!(p.len(), 3);
    assert_eq!(p[0]["diagnostics"], p[2]["diagnostics"]);
    assert_eq!(p[0]["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(p[1]["diagnostics"], json!([]));
}
