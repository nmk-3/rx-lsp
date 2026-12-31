//! Exact Python container literals through the public LSP transport.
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
fn python_exact_container_members_are_read_only_and_utf16_correct() {
    let positives = [
        ("result = [].append(1)", "append", "list"),
        ("result = [1, 2].count(1)", "count", "list"),
        ("result = [\"🌱\"].index(\"🌱\")", "index", "list"),
        ("result = ([1, 2]).copy()", "copy", "list"),
        (
            "result = [True, False, None, 1.5, 'abc',].reverse()",
            "reverse",
            "list",
        ),
        ("def f():\n    return [1, 2].copy()", "copy", "list"),
        ("result = {}.get(\"key\")", "get", "dict"),
        ("result = {\"key\": 2}.keys()", "keys", "dict"),
        ("result = ({\"key\": 2}).values()", "values", "dict"),
        ("result = {True: None, 1.5: '🌱',}.items()", "items", "dict"),
        ("result = \"🌱\".upper()", "upper", "str"),
        (
            "def f():\n    xs = [1, 2]\n    return xs.copy()",
            "copy",
            "list",
        ),
        (
            "def f():\n    x = {'key': 2}\n    return x.get('key')",
            "get",
            "dict",
        ),
        (
            "def f():\n    items = ['🌱']; items.append(1)",
            "append",
            "list",
        ),
        (
            "def f(other):\n    items = [1, 2]\n    items.reverse()",
            "reverse",
            "list",
        ),
        (
            "def f():\n    data = {'x': 1}\n    result = data.get('x')",
            "get",
            "dict",
        ),
    ];
    let uri = "untitled:python-container.py";
    let mut frames = init();
    for (i, (text, name, _)) in positives.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let prefix = position(text, at + 2);
        let id = 10 + i as u32 * 10;
        frames.push(open(uri, "python", text));
        frames.push(ask(uri, id, "completion", &prefix));
        frames.push(ask(uri, id + 1, "hover", &prefix));
        frames.push(ask(uri, id + 2, "definition", &prefix));
        frames.push(ask(uri, id + 3, "prepareRename", &prefix));
        frames.push(ask(uri, id + 4, "completion", &position(text, at)));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (text, name, owner)) in positives.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let id = 10 + i as u32 * 10;
        let items = response(&replies, id)["result"]["items"]
            .as_array()
            .unwrap();
        let item = items
            .iter()
            .find(|x| x["label"] == *name)
            .unwrap_or_else(|| panic!("{text:?}: {items:?}"));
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
fn python_container_catalog_declines_subscripts_calls_dynamic_entries_and_rebindings() {
    let negatives = [
        ("def f(xs):\n    return xs[0].append(1)", "append"),
        (
            "def f(factory):\n    return factory([1]).append(1)",
            "append",
        ),
        ("def f(factory):\n    return factory({}).get('x')", "get"),
        ("def f(xs):\n    return xs[[1]].append(1)", "append"),
        (
            "def f(other):\n    x = [1]\n    x = other\n    return x.append(2)",
            "append",
        ),
        (
            "def f(factory):\n    return [factory()].append(1)",
            "append",
        ),
        ("def f(xs):\n    return [x for x in xs].append(1)", "append"),
        ("def f(xs):\n    return [*xs].append(1)", "append"),
        ("def f(xs):\n    return {**xs}.get('x')", "get"),
        ("def f(x):\n    return {'x':x}.get('x')", "get"),
        ("def f(x):\n    return {x:1}.keys()", "keys"),
        ("result = {1,2}.get(1)", "get"),
        ("result = ([1],).append(1)", "append"),
        ("result = ([1] + [2]).append(1)", "append"),
        ("result = [[1]].append(1)", "append"),
        ("result = [b'x'].append(1)", "append"),
        ("result = ['a' 'b'].append(1)", "append"),
        ("result = [1, # comment\n2].append(1)", "append"),
        ("result = [1,2].get('x')", "get"), // no dict member for list
        ("items=[1,2]\nitems.append(1)", "append"),
        (
            "def f(items):\n    items=[1]\n    return items.copy()",
            "copy",
        ),
        (
            "def f(other):\n    items=[1]\n    items.append(1)\n    items=other",
            "append",
        ),
        (
            "def f():\n    items=[1]\n    alias=items\n    return items.copy()",
            "copy",
        ),
        (
            "def f():\n    items=[1]\n    items.append(1)\n    alias=items",
            "append",
        ),
        (
            "def f(flag):\n    if flag:\n        items=[1]\n    return items.copy()",
            "copy",
        ),
        (
            "def f(xs):\n    for x in xs:\n        items=[1]\n        items.append(1)",
            "append",
        ),
        (
            "def f():\n    items=[1]\n    def g():\n        return items.copy()",
            "copy",
        ),
        (
            "def f():\n    global items\n    items=[1]\n    items.append(1)",
            "append",
        ),
        (
            "def f():\n    items=[1]\n    return items[0].copy()",
            "copy",
        ),
        (
            "def f():\n    items=[1]\n    items[0]=2\n    items.append(1)",
            "append",
        ),
        (
            "def f():\n    items=[1]\n    items.append(1)\n    items[0]=2",
            "append",
        ),
        (
            "def f():\n    items=[1]\n    locals()\n    return items.copy()",
            "copy",
        ),
        (
            "def f():\n    items=[1]\n    result=unknown(items)\n    items.append(1)",
            "append",
        ),
        (
            "def f():\n    items=[1]\n    return alias.items.copy()",
            "copy",
        ),
        (
            "def f():\n    items=[1]\n    other=2\n    return items.copy()",
            "copy",
        ),
        (
            "def f():\n    items=[1]\n    # intervening comment\n    return items.copy()",
            "copy",
        ),
        (
            "def f(other=1):\n    items=[1]\n    return items.copy()",
            "copy",
        ),
        (
            "def f():\n    items=[unknown()]\n    return items.copy()",
            "copy",
        ),
        (
            "def f():\n    items=[1]\n    return items.copy() if unknown else None",
            "copy",
        ),
        (
            "def outer():\n    def f():\n        items=[1]\n        return items.copy()",
            "copy",
        ),
        (
            "def f():\n    items='abc'\n    return items.upper()",
            "upper",
        ),
    ];
    let uri = "untitled:python-container-negative.py";
    let mut frames = init();
    for (i, (text, name)) in negatives.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let id = 10 + i as u32 * 10;
        frames.push(open(uri, "python", text));
        frames.push(ask(uri, id, "completion", &position(text, at + 2)));
        frames.push(ask(uri, id + 1, "hover", &position(text, at + 2)));
        frames.push(ask(uri, id + 2, "definition", &position(text, at + 2)));
        frames.push(ask(uri, id + 3, "prepareRename", &position(text, at + 2)));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (text, name)) in negatives.iter().enumerate() {
        let id = 10 + i as u32 * 10;
        let result = &response(&replies, id)["result"];
        if *name == "get" && text.starts_with("result = [") {
            assert!(
                !result["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|x| x["label"] == *name && item_has_catalog(x)),
                "{text:?}: {result:?}"
            );
        } else {
            assert!(!has_catalog(result), "{text:?}: {result:?}");
        }
        let hover = &response(&replies, id + 1)["result"];
        assert!(
            !hover["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .contains("standard library candidate"),
            "{text:?}: {hover:?}"
        );
        assert_eq!(response(&replies, id + 2)["result"], json!([]), "{text:?}");
        assert!(response(&replies, id + 3)["result"].is_null(), "{text:?}");
    }
}

#[test]
fn python_container_catalog_tracks_current_receiver_after_edits() {
    let uri = "untitled:python-container-edit.py";
    let mut frames = init();
    let sources = [
        (
            "out=[1,2].copy()",
            Some("list · standard library candidate"),
        ),
        (
            "out={'a':1}.copy()",
            Some("dict · standard library candidate"),
        ),
        ("out=unknown.copy()", None),
        (
            "out=[1,2].copy()",
            Some("list · standard library candidate"),
        ),
    ];
    for (i, (text, _)) in sources.iter().enumerate() {
        if i == 0 {
            frames.push(open(uri, "python", text));
        } else {
            frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":i+1},"contentChanges":[{"text":text}]}}));
        }
        frames.push(ask(
            uri,
            10 + i as u32,
            "completion",
            &position(text, text.rfind("copy").unwrap() + 2),
        ));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (_, expect)) in sources.iter().enumerate() {
        let result = &response(&replies, 10 + i as u32)["result"];
        let catalog = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == "copy" && item_has_catalog(x));
        if let Some(detail) = expect {
            assert_eq!(catalog.expect("missing copy hint")["detail"], *detail);
        } else {
            assert!(catalog.is_none(), "{result:?}");
        }
    }
}

#[test]
fn python_adjacent_literal_local_rebinding_clears_catalog_after_edits() {
    let uri = "untitled:python-local-edit.py";
    let sources = [
        ("def f():\n    items=[1]\n    return items.copy()", true),
        (
            "def f():\n    items=[1]\n    items=other\n    return items.copy()",
            false,
        ),
        ("def f():\n    items=[1]\n    return items.copy()", true),
    ];
    let mut frames = init();
    for (i, (text, _)) in sources.iter().enumerate() {
        if i == 0 {
            frames.push(open(uri, "python", text));
        } else {
            frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":i+1},"contentChanges":[{"text":text}]}}));
        }
        frames.push(ask(
            uri,
            10 + i as u32,
            "completion",
            &position(text, text.rfind("copy").unwrap() + 2),
        ));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (_, expect)) in sources.iter().enumerate() {
        let result = &response(&replies, 10 + i as u32)["result"];
        assert_eq!(has_catalog(result), *expect, "{result:?}");
    }
}
