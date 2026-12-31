//! Read-only exact Bash literal source path hover.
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

fn position(text: &str, at: usize) -> Value {
    let p = &text[..at];
    json!({"line":p.matches('\n').count(),"character":p.rsplit('\n').next().unwrap().encode_utf16().count()})
}
#[test]
fn bash_literal_source_hover_is_lexical_only() {
    let positive = [
        ("source ./helper.sh\n", "./helper.sh", "./helper.sh"),
        (
            ". './lib/helper.sh'\n",
            "'./lib/helper.sh'",
            "./lib/helper.sh",
        ),
        (
            "source \"../lib/my-file.sh\"\n",
            "\"../lib/my-file.sh\"",
            "../lib/my-file.sh",
        ),
        (
            "printf '%s' '🌱'; source ./lib_2/tool.sh\n",
            "./lib_2/tool.sh",
            "./lib_2/tool.sh",
        ),
        ("source ./missing.sh\n", "./missing.sh", "./missing.sh"),
    ];
    let negative = [
        ("source \"$DIR/helper.sh\"\n", "helper"),
        ("echo './helper.sh'\n", "helper"),
        ("printf '%s' './helper.sh'\n", "helper"),
        ("source ./lib/*.sh\n", "lib"),
        ("source ./foo\\ bar.sh\n", "foo"),
        ("source ./foo\"bar\".sh\n", "foo"),
        ("source /tmp/helper.sh\n", "helper"),
        ("source helper.sh\n", "helper"),
        ("source './my folder/helper.sh'\n", "helper"),
        ("source './🌱.sh'\n", "🌱"),
        ("# source ./helper.sh\n", "helper"),
        ("source ./helper.sh\n", "source"),
    ];
    let mut frames = initialized();
    for (i, (text, raw, _)) in positive.iter().enumerate() {
        let uri = format!("untitled:bash-source-hover-p{i}.sh");
        frames.push(open(&uri, "shellscript", text));
        let at = text.find(raw).unwrap() + 2;
        frames.push(json!({"jsonrpc":"2.0","id":100+i,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":position(text,at)}}));
    }
    for (i, (text, mark)) in negative.iter().enumerate() {
        let uri = format!("untitled:bash-source-hover-n{i}.sh");
        frames.push(open(&uri, "shellscript", text));
        let at = text.find(mark).unwrap();
        frames.push(json!({"jsonrpc":"2.0","id":200+i,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":position(text,at)}}));
    }
    let uri = "untitled:bash-source-hover-edit.sh";
    frames.push(open(uri, "shellscript", positive[0].0));
    frames.push(replace(uri, 2, negative[0].0));
    frames.push(json!({"jsonrpc":"2.0","id":300,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":14}}}));
    frames.push(replace(uri, 3, positive[0].0));
    frames.push(json!({"jsonrpc":"2.0","id":301,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":10}}}));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let result = |id| &replies.iter().find(|m| m["id"] == id).unwrap()["result"];
    for (i, (text, raw, path)) in positive.iter().enumerate() {
        let r = result(100 + i);
        let at = text.find(raw).unwrap();
        assert_eq!(r["contents"]["kind"], "plaintext", "{text}: {r}");
        assert!(
            r["contents"]["value"]
                .as_str()
                .unwrap()
                .starts_with(&format!("Bash source-path candidate: {path}\n")),
            "{text}: {r}"
        );
        assert!(r["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("not verified"));
        assert_eq!(
            r["range"],
            json!({"start":position(text,at),"end":position(text,at+raw.len())})
        );
    }
    for (i, (text, _)) in negative.iter().enumerate() {
        assert!(
            !result(200 + i)["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .contains("Bash source-path candidate:"),
            "{text}"
        );
    }
    assert!(!result(300)["contents"]["value"]
        .as_str()
        .unwrap_or("")
        .contains("Bash source-path candidate:"));
    assert_eq!(result(301), result(100));
}
