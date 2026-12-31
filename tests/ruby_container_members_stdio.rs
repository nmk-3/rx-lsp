//! Exact Ruby Array/Hash literal member candidates through public LSP.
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

fn init() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}

fn position(text: &str, n: usize) -> Value {
    let before = &text[..n];
    json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn open(uri: &str, lang: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}}})
}

fn ask(uri: &str, id: u32, method: &str, pos: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":uri},"position":pos}})
}

fn finish(frames: &mut Vec<Value>) {
    frames.push(json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}

fn response(frames: &[Value], id: u32) -> &Value {
    frames.iter().find(|f| f["id"] == id).unwrap()
}
fn item_has_catalog(item: &Value) -> bool {
    item["detail"]
        .as_str()
        .is_some_and(|s| s.contains("standard library"))
}
fn has_catalog(result: &Value) -> bool {
    result["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(item_has_catalog))
}

#[test]
fn ruby_exact_container_members_keep_informational_utf16_ranges() {
    let positives = [
        ("out = [].empty?", "empty?", "Array"),
        ("out = [1, 2].length", "length", "Array"),
        ("out = [\"🌱\"].first", "first", "Array"),
        ("out = ([1, 2]).reverse", "reverse", "Array"),
        ("out = [true, nil, :name, 1.5,].compact", "compact", "Array"),
        ("out = {}.keys", "keys", "Hash"),
        ("out = {\"a\" => 1}.keys", "keys", "Hash"),
        ("out = {name: 1, live: true,}.values", "values", "Hash"),
        ("out = ({:name => \"🌱\"}).fetch(:name)", "fetch", "Hash"),
        ("out = {1 => nil, :two => false}.size", "size", "Hash"),
        ("out = \"abc\".upcase", "upcase", "String"),
    ];
    let uri = "untitled:ruby-container.rb";
    let mut frames = init();
    for (i, (text, name, _)) in positives.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let id = 10 + i as u32 * 10;
        frames.push(open(uri, "ruby", text));
        frames.push(ask(uri, id, "completion", &position(text, at + 2)));
        frames.push(ask(uri, id + 1, "hover", &position(text, at + 2)));
        frames.push(ask(uri, id + 2, "definition", &position(text, at + 2)));
        frames.push(ask(uri, id + 3, "prepareRename", &position(text, at + 2)));
        frames.push(ask(uri, id + 4, "completion", &position(text, at)));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (text, name, owner)) in positives.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let id = 10 + i as u32 * 10;
        let result = &response(&replies, id)["result"];
        let item = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == *name)
            .unwrap_or_else(|| panic!("{text:?}: {result:?}"));
        assert_eq!(item["kind"], 2);
        assert_eq!(
            item["detail"],
            format!("{owner} · standard library candidate")
        );
        assert_eq!(
            item["textEdit"]["range"],
            json!({"start":position(text,at),"end":position(text,at+2)})
        );
        let hover = &response(&replies, id + 1)["result"];
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .contains(&format!("**{owner}.{name}** (standard library candidate)")),
            "{text:?}: {hover:?}"
        );
        assert_eq!(
            hover["range"],
            json!({"start":position(text,at),"end":position(text,at+name.len())})
        );
        assert_eq!(response(&replies, id + 2)["result"], json!([]), "{text:?}");
        assert!(response(&replies, id + 3)["result"].is_null(), "{text:?}");
        assert!(
            has_catalog(&response(&replies, id + 4)["result"]),
            "{text:?}"
        );
    }
}

#[test]
fn ruby_container_member_candidates_decline_uncertain_receivers() {
    let negatives = [
        ("out = factory([1]).length", "length"),
        ("out = xs[0].length", "length"),
        ("out = xs[[1]].length", "length"),
        ("out = [factory()].first", "first"),
        ("out = [*items].length", "length"),
        ("out = {key => 1}.keys", "keys"),
        ("out = {key: value}.keys", "keys"),
        ("out = {**items}.keys", "keys"),
        ("out = ([1]+[2]).length", "length"),
        ("out = [[1]].length", "length"),
        ("out = %w[a b].length", "length"),
        ("out = [\"#{name}\"].length", "length"),
        ("out = [1, # comment\n2].length", "length"),
        ("def f\n x=[1,2]\n x.length\nend", "length"),
        ("class Array\nend\nout = [1].length", "length"),
        ("class Hash\nend\nout = {}.keys", "keys"),
        ("eval(code)\nout = [1].length", "length"),
    ];
    let uri = "untitled:ruby-container-negative.rb";
    let mut frames = init();
    for (i, (text, name)) in negatives.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let id = 10 + i as u32 * 10;
        frames.push(open(uri, "ruby", text));
        frames.push(ask(uri, id, "completion", &position(text, at + 2)));
        frames.push(ask(uri, id + 1, "hover", &position(text, at + 2)));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (text, _)) in negatives.iter().enumerate() {
        let id = 10 + i as u32 * 10;
        let result = &response(&replies, id)["result"];
        assert!(!has_catalog(result), "{text:?}: {result:?}");
        let hover = &response(&replies, id + 1)["result"];
        assert!(
            !hover["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .contains("standard library candidate"),
            "{text:?}: {hover:?}"
        );
    }
}

#[test]
fn ruby_literal_container_hints_follow_current_receiver() {
    let uri = "untitled:ruby-container-edit.rb";
    let source = [
        ("out=[1,2].size", Some("Array · standard library candidate")),
        ("out={a:1}.size", Some("Hash · standard library candidate")),
        ("out=unknown.size", None),
        ("out=[1,2].size", Some("Array · standard library candidate")),
    ];
    let mut frames = init();
    for (i, (text, _)) in source.iter().enumerate() {
        if i == 0 {
            frames.push(open(uri, "ruby", text));
        } else {
            frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":i+1},"contentChanges":[{"text":text}]}}));
        }
        frames.push(ask(
            uri,
            10 + i as u32,
            "completion",
            &position(text, text.rfind("size").unwrap() + 2),
        ));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (_, expect)) in source.iter().enumerate() {
        let result = &response(&replies, 10 + i as u32)["result"];
        let catalog = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == "size" && item_has_catalog(x));
        if let Some(detail) = expect {
            assert_eq!(catalog.expect("missing size candidate")["detail"], *detail);
        } else {
            assert!(catalog.is_none(), "{result:?}");
        }
    }
}
