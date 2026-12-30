use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::process::{Command, Stdio};

fn exchange(messages: &[Value]) -> Vec<Value> {
    exchange_with(&["--stdio"], messages)
}

fn exchange_with(args: &[&str], messages: &[Value]) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    // Drain stdout while sending frames so neither pipe can block the other.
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

    let mut frames = output.stdout.as_slice();
    let mut replies = Vec::new();
    while !frames.is_empty() {
        let mut length = None;
        loop {
            let mut header = String::new();
            assert_ne!(frames.read_line(&mut header).unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            let (name, value) = header.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        frames.read_exact(&mut body).unwrap();
        let message: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(message["jsonrpc"], "2.0");
        replies.push(message);
    }
    replies
}

fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params})
}
fn request(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
fn at(uri: &str, line: u32, character: u32) -> Value {
    json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}})
}
fn session(mut frames: Vec<Value>) -> Vec<Value> {
    let mut msg = vec![request(0, "initialize", json!({"capabilities":{}}))];
    msg.append(&mut frames);
    msg.extend([
        request(999, "shutdown", json!(null)),
        notification("exit", json!(null)),
    ]);
    exchange(&msg)
}
fn reply(replies: &[Value], id: u32) -> &Value {
    replies.iter().find(|r| r["id"] == id).unwrap()
}
fn rename(uri: &str, line: u32, character: u32, new: &str) -> Value {
    let mut p = at(uri, line, character);
    p["newName"] = new.into();
    p
}

fn open_text(uri: &str, lang: &str, text: &str) -> Value {
    notification(
        "textDocument/didOpen",
        json!({"textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}}),
    )
}
#[test]
fn japanese_path_common_prefix_never_panics() {
    for (a, b) in [
        ("file:///w/あ/main.py", "file:///w/い/util.py"),
        ("file:///w/%E3%81%82/main.py", "file:///w/%E3%81%84/util.py"),
    ] {
        let replies = session(vec![
            open_text(a, "python", "import util\nutil.test()\n"),
            open_text(b, "python", "def test():\n    return 1\n"),
            request(1, "textDocument/definition", at(a, 0, 8)),
            request(2, "textDocument/definition", at(a, 1, 6)),
        ]);
        for id in [1, 2] {
            let response = reply(&replies, id);
            assert!(response.get("result").is_some(), "{response}");
            for loc in response["result"].as_array().into_iter().flatten() {
                assert_eq!(loc["uri"], b, "{response}");
            }
        }
    }
}
#[test]
fn rename_rejects_nonexistent_line_and_split_utf16_scalar() {
    let uri = "file:///w/a.js";
    let replies = session(vec![
        open_text(uri, "javascript", "const target='🌱';\ntarget"),
        request(1, "textDocument/rename", rename(uri, 999, 999, "fresh")),
        request(2, "textDocument/prepareRename", at(uri, 999, 999)),
        request(3, "textDocument/rename", rename(uri, 0, 15, "fresh")),
        request(4, "textDocument/rename", rename(uri, 1, 2, "fresh")),
    ]);
    assert_eq!(reply(&replies, 1)["error"]["code"], -32602);
    assert!(reply(&replies, 2)["result"].is_null());
    assert_eq!(reply(&replies, 3)["error"]["code"], -32602);
    assert_eq!(
        reply(&replies, 4)["result"]["changes"][uri]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn invalid_newer_change_invalidates_until_full_resync() {
    let a = "file:///w/a.js";
    let b = "file:///w/b.js";
    let original = "const p='🌱';\nexport const target=1;\ntarget";
    let replies = session(vec![
        open_text(a, "javascript", original),
        open_text(b, "javascript", "import {target} from './a.js';\ntarget"),
        request(1, "textDocument/definition", at(b, 1, 2)),
        notification(
            "textDocument/didChange",
            json!({"textDocument":{"uri":a,"version":2},
            "contentChanges":[{"range":{"start":{"line":0,"character":10},"end":{"line":0,"character":11}},"text":"x"}]}),
        ),
        request(2, "textDocument/rename", rename(a, 2, 1, "fresh")),
        request(3, "textDocument/definition", at(b, 1, 2)),
        request(4, "workspace/symbol", json!({"query":"target"})),
        notification(
            "textDocument/didChange",
            json!({"textDocument":{"uri":a,"version":3},
            "contentChanges":[{"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":6}},"text":"wrong"}]}),
        ),
        request(5, "textDocument/rename", rename(a, 2, 1, "fresh")),
        notification(
            "textDocument/didChange",
            json!({"textDocument":{"uri":a,"version":4},"contentChanges":[
            {"text":original},{"range":{"start":{"line":0,"character":6},"end":{"line":0,"character":7}},"text":"q"}]}),
        ),
        request(6, "textDocument/definition", at(b, 1, 2)),
        request(7, "textDocument/rename", rename(a, 2, 1, "fresh")),
    ]);
    assert_eq!(reply(&replies, 1)["result"][0]["uri"], a);
    assert!(reply(&replies, 2)["result"].is_null());
    assert!(reply(&replies, 3)["result"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|loc| loc["uri"] != a));
    assert_eq!(reply(&replies, 4)["result"], json!([]));
    assert!(reply(&replies, 5)["result"].is_null());
    assert_eq!(reply(&replies, 6)["result"][0]["uri"], a);
    assert_eq!(
        reply(&replies, 7)["result"]["changes"][a]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn native_stdio_open_count_limit_keeps_local_edit_available() {
    let mut frames = Vec::new();
    for i in 0..257 {
        frames.push(open_text(
            &format!("file:///w/f{i:03}.go"),
            "go",
            &format!("package p\nfunc Item{i}(){{ x:=1;_ = x }}\n"),
        ));
    }
    let retained = "file:///w/f000.go";
    let rejected = "file:///w/f256.go";
    frames.extend([
        request(
            1,
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":rejected}}),
        ),
        request(2, "textDocument/rename", rename(retained, 1, 6, "Fresh")),
        request(3, "textDocument/rename", rename(retained, 1, 14, "local")),
    ]);
    let replies = session(frames);
    assert!(reply(&replies, 1)["result"].is_null());
    assert_eq!(reply(&replies, 2)["error"]["code"], -32803);
    assert_eq!(
        reply(&replies, 3)["result"]["changes"][retained]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(replies
        .iter()
        .any(|r| r["params"]["uri"] == rejected && r["params"]["diagnostics"][0]["severity"] == 2));
}

#[test]
fn unsupported_workspace_root_does_not_claim_complete_global_index() {
    let uri = "file:///w/a.go";
    let replies = exchange(&[
        request(0, "initialize", json!({"rootUri":"file:///w/a%2Fb"})),
        open_text(uri, "go", "package p\nfunc Old(){x:=1;_ = x}\n"),
        request(1, "textDocument/rename", rename(uri, 1, 6, "Fresh")),
        request(2, "textDocument/rename", rename(uri, 1, 11, "local")),
        request(999, "shutdown", json!(null)),
        notification("exit", json!(null)),
    ]);
    assert_eq!(reply(&replies, 1)["error"]["code"], -32803);
    let message = reply(&replies, 1)["error"]["message"].as_str().unwrap();
    assert!(message.contains("索引が不完全"));
    assert!(message.contains("再起動"));
    assert!(!message.contains("ファイルが多すぎ"));
    assert_eq!(
        reply(&replies, 2)["result"]["changes"][uri]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn oversized_uri_before_normalization_cannot_consume_index_or_enable_global_edit() {
    let uri = "file:///w/a.go";
    let large = format!("file:///w/{}.go", "x".repeat(16 * 1024));
    let replies = session(vec![
        open_text(uri, "go", "package p\nfunc Old(){x:=1;_ = x}\n"),
        open_text(&large, "go", "package p\nfunc Hidden(){}"),
        request(
            1,
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":large}}),
        ),
        request(2, "textDocument/rename", rename(uri, 1, 6, "Fresh")),
        request(3, "textDocument/rename", rename(uri, 1, 11, "local")),
        request(4, "workspace/symbol", json!({"query":"Hidden"})),
    ]);
    assert_eq!(reply(&replies, 1)["error"]["code"], -32602);
    assert_eq!(reply(&replies, 2)["error"]["code"], -32803);
    assert_eq!(
        reply(&replies, 3)["result"]["changes"][uri]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(reply(&replies, 4)["result"], json!([]));
}
