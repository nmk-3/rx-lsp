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
fn open(uri: &str, text: &str) -> Value {
    notification(
        "textDocument/didOpen",
        json!({
            "textDocument":{"uri":uri,"version":1,"languageId":"go","text":text}
        }),
    )
}
fn change(uri: &str, text: &str) -> Value {
    notification(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":text}]
        }),
    )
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
#[test]
fn large_update_and_close_drop_obsolete_index_entries() {
    let a = "file:///w/a.go";
    let b = "file:///w/b.go";
    let oversized = format!(
        "package main\n//{}\nfunc New(){{}}",
        "x".repeat(1024 * 1024)
    );
    let replies = session(vec![
        open(a, "package main\nfunc Old() {}\n"),
        open(b, "package main\nfunc main(){Old()}\n"),
        request(1, "textDocument/definition", at(b, 1, 14)),
        change(a, &oversized),
        request(2, "textDocument/definition", at(b, 1, 14)),
        notification("textDocument/didClose", json!({"textDocument":{"uri":a}})),
        request(3, "textDocument/definition", at(b, 1, 14)),
        request(4, "workspace/symbol", json!({"query":"Old"})),
    ]);
    assert_eq!(reply(&replies, 1)["result"][0]["uri"], a);
    for id in 2..=4 {
        assert_eq!(
            reply(&replies, id)["result"],
            json!([]),
            "{}",
            reply(&replies, id)
        );
    }
}
#[test]
fn hover_refreshes_deferred_edits_in_other_open_files() {
    let a = "file:///w/a.go";
    let b = "file:///w/b.go";
    let bigger = format!("package main\n//{}\nfunc New(){{}}", "x".repeat(300000));
    let replies = session(vec![
        open(a, "package main\nfunc Old() {}\n"),
        open(b, "package main\nfunc main(){Old()}\n"),
        change(a, &bigger),
        request(1, "textDocument/hover", at(b, 1, 14)),
        request(2, "textDocument/definition", at(b, 1, 14)),
    ]);
    assert!(
        reply(&replies, 1)["result"].is_null(),
        "{}",
        reply(&replies, 1)
    );
    assert_eq!(reply(&replies, 2)["result"], json!([]));
}
#[test]
fn rename_rejects_conflicting_package_and_receiver_candidates() {
    let p = "file:///w/p/a.go";
    let q = "file:///w/q/b.go";
    let use_file = "file:///w/p/c.go";
    let conflict = "file:///w/p/d.go";
    let replies = session(vec![
        open(
            p,
            "package p\ntype Item struct { Count int }\nfunc Old() {}\n",
        ),
        open(q, "package q\ntype Item struct { Count int }\n"),
        open(use_file, "package p\nfunc run(i Item){ _ = i.Count }\n"),
        open(conflict, "package p\nfunc New() {}\n"),
        request(1, "textDocument/rename", rename(use_file, 1, 26, "Total")),
        request(2, "textDocument/prepareRename", at(use_file, 1, 26)),
        request(3, "textDocument/rename", rename(p, 2, 6, "New")),
        request(4, "textDocument/rename", rename(p, 1, 21, "Total")),
        request(5, "textDocument/rename", rename(p, 2, 6, "Fresh")),
    ]);
    assert_eq!(reply(&replies, 1)["error"]["code"], -32803);
    assert!(reply(&replies, 2)["result"].is_null());
    assert_eq!(reply(&replies, 3)["error"]["code"], -32803);
    assert_eq!(reply(&replies, 4)["error"]["code"], -32803);
    assert_eq!(
        reply(&replies, 5)["result"]["changes"][p][0]["newText"],
        "Fresh"
    );
}

#[test]
fn go_external_test_package_is_not_the_same_namespace() {
    let a = "file:///w/p/a.go";
    let t = "file:///w/p/a_test.go";
    let b = "file:///w/p/b.go";
    let replies = session(vec![
        open(a, "package p\nfunc Helper() {}\n"),
        open(
            t,
            "package p_test\nimport \"m/p\"\nfunc Helper() {}\nfunc test(){Helper();p.Helper()}\n",
        ),
        open(b, "package p\nfunc run(){Helper()}\n"),
        request(1, "textDocument/definition", at(b, 1, 13)),
        request(2, "textDocument/definition", at(t, 3, 14)),
        request(3, "textDocument/definition", at(t, 3, 24)),
        request(4, "textDocument/references", at(b, 1, 13)),
        request(5, "textDocument/rename", rename(b, 1, 13, "Fresh")),
    ]);
    for (id, uri) in [(1, a), (2, t), (3, a)] {
        let v = reply(&replies, id);
        assert_eq!(v["result"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["result"][0]["uri"], uri, "{v}");
    }
    let references = reply(&replies, 4)["result"].as_array().unwrap();
    assert_eq!(references.len(), 3, "{references:?}");
    let external = references.iter().find(|v| v["uri"] == t).unwrap();
    assert_eq!(external["range"]["start"]["character"], 23);
    let edits = &reply(&replies, 5)["result"]["changes"];
    assert_eq!(edits[a].as_array().unwrap().len(), 1);
    assert_eq!(edits[b].as_array().unwrap().len(), 1);
    assert_eq!(edits[t].as_array().unwrap().len(), 1);
    assert_eq!(edits[t][0]["range"]["start"]["character"], 23);
}

#[test]
fn go_unknown_package_fails_closed_and_same_package_test_is_visible() {
    let a = "file:///w/p/a.go";
    let t = "file:///w/p/a_test.go";
    let bad = "file:///w/p/broken.go";
    let replies = session(vec![
        open(a, "package p\nfunc Helper() {}\n"),
        open(t, "package p\nfunc test(){Helper()}\n"),
        open(bad, "func Helper() {}\nfunc use(){Helper()}\n"),
        request(1, "textDocument/definition", at(t, 1, 14)),
        request(2, "textDocument/rename", rename(a, 1, 6, "Fresh")),
        request(3, "textDocument/rename", rename(bad, 0, 6, "Fresh")),
    ]);
    assert_eq!(reply(&replies, 1)["result"].as_array().unwrap().len(), 1);
    assert_eq!(reply(&replies, 1)["result"][0]["uri"], a);
    for id in [2, 3] {
        assert_eq!(reply(&replies, id)["error"]["code"], -32803);
    }
}

#[test]
fn equivalent_file_uri_cannot_replace_an_open_document() {
    let a = "file:///w/%61.go";
    let b = "file:///w/a.go";
    let replies = session(vec![
        open(a, "package p\nfunc Alpha(){}\n"),
        open(b, "package p\nfunc Beta(){}\n"),
        request(
            1,
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":a}}),
        ),
        request(
            2,
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":b}}),
        ),
        request(3, "textDocument/rename", rename(a, 1, 6, "Renamed")),
        request(4, "textDocument/rename", rename(b, 1, 6, "Renamed")),
        change(b, "package p\nfunc Wrong(){}\n"),
        notification("textDocument/didClose", json!({"textDocument":{"uri":b}})),
        request(
            5,
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":a}}),
        ),
        notification("textDocument/didClose", json!({"textDocument":{"uri":a}})),
        open(b, "package p\nfunc Beta(){}\n"),
        request(
            6,
            "textDocument/documentSymbol",
            json!({"textDocument":{"uri":b}}),
        ),
    ]);
    assert_eq!(reply(&replies, 1)["result"][0]["name"], "Alpha");
    assert!(reply(&replies, 2)["result"].is_null());
    assert_eq!(
        reply(&replies, 3)["result"]["changes"][a][0]["newText"],
        "Renamed"
    );
    assert!(reply(&replies, 3)["result"]["changes"][b].is_null());
    assert!(reply(&replies, 4)["result"].is_null());
    assert_eq!(reply(&replies, 5)["result"][0]["name"], "Alpha");
    assert_eq!(reply(&replies, 6)["result"][0]["name"], "Beta");
}

#[test]
fn cpp_ambiguous_namespaced_owner_cannot_rename_unrelated_fields() {
    let uri = "file:///w/ambiguous.cpp";
    let source="namespace a { struct Item { int count; }; }\nnamespace b { struct Item { int count; }; }\nvoid f(a::Item i){ i.count=1; }\n";
    let replies = session(vec![
        notification(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"languageId":"cpp","version":1,"text":source}}),
        ),
        request(1, "textDocument/definition", at(uri, 2, 23)),
        request(2, "textDocument/rename", rename(uri, 2, 23, "total")),
        request(3, "textDocument/rename", rename(uri, 0, 34, "total")),
        request(4, "textDocument/prepareRename", at(uri, 2, 23)),
        request(5, "textDocument/definition", at(uri, 0, 34)),
    ]);
    assert_eq!(reply(&replies, 1)["result"], json!([]));
    assert_eq!(reply(&replies, 2)["error"]["code"], -32803);
    assert_eq!(reply(&replies, 3)["error"]["code"], -32803);
    assert!(reply(&replies, 4)["result"].is_null());
    assert_eq!(reply(&replies, 5)["result"].as_array().unwrap().len(), 1);
    assert_eq!(reply(&replies, 5)["result"][0]["range"]["start"]["line"], 0);
}

#[test]
fn go_local_references_keep_captures_but_exclude_sibling_scopes() {
    let uri = "file:///w/shadow.go";
    let text="package p\nfunc f(){\n { x := 1; _ = x }\n { x := 2; func(){ _ = x }(); { x := 3; _ = x }; _ = x }\n { x := 4; _ = x }\n}\n";
    let replies = session(vec![
        open(uri, text),
        request(1, "textDocument/references", at(uri, 3, 3)),
        request(2, "textDocument/rename", rename(uri, 3, 3, "chosen")),
    ]);
    let refs = reply(&replies, 1)["result"].as_array().unwrap();
    assert_eq!(refs.len(), 3, "{refs:?}");
    let edits = reply(&replies, 2)["result"]["changes"][uri]
        .as_array()
        .unwrap();
    assert_eq!(edits.len(), 3, "{edits:?}");
    for place in refs.iter().chain(edits) {
        assert_eq!(place["range"]["start"]["line"], 3);
    }
    let columns: Vec<_> = edits
        .iter()
        .map(|e| e["range"]["start"]["character"].as_u64().unwrap())
        .collect();
    assert_eq!(columns, [3, 23, 53]);
}

#[test]
fn go_many_same_named_locals_rename_only_the_selected_scope() {
    let uri = "file:///w/many.go";
    let count = 5_000u32;
    let text = format!(
        "package p\nfunc f(){{\n{}}}\n",
        " { x := 1; _ = x }\n".repeat(count as usize)
    );
    let selected = count + 1;
    let replies = session(vec![
        open(uri, &text),
        request(1, "textDocument/references", at(uri, selected, 3)),
        request(2, "textDocument/rename", rename(uri, selected, 3, "chosen")),
    ]);
    let refs = reply(&replies, 1)["result"].as_array().unwrap();
    let edits = reply(&replies, 2)["result"]["changes"][uri]
        .as_array()
        .unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!(edits.len(), 2);
    assert!(refs
        .iter()
        .chain(edits)
        .all(|v| v["range"]["start"]["line"] == selected));
}
