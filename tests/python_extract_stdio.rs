//! Versioned bounded extract-variable refactoring, public stdio only.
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

#[cfg(windows)]
const URI: &str = "file:///C:/rx-lsp-extract-fixture.py";
#[cfg(not(windows))]
const URI: &str = "file:///rx-lsp-extract-fixture.py";

fn position(text: &str, n: usize) -> Value {
    let before = &text[..n];
    let mut line = 0;
    let mut start = 0;
    let bytes = before.as_bytes();
    for (i, b) in bytes.iter().copied().enumerate() {
        if b == b'\n' || (b == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
            line += 1;
            start = i + 1;
        }
    }
    json!({"line":line,"character":before[start..].encode_utf16().count()})
}
fn range(text: &str, lo: usize, hi: usize) -> Value {
    json!({"start":position(text,lo),"end":position(text,hi)})
}

fn init(versioned: bool, kinds: Value) -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{
            "workspace":{"workspaceEdit":{"documentChanges":versioned}},
            "textDocument":{"codeAction":{"codeActionLiteralSupport":{"codeActionKind":{"valueSet":kinds}}}}
        }}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}

fn open(uri: &str, text: &str, version: i64) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"python","version":version,"text":text}}})
}

fn ask(uri: &str, id: u32, selection: Value, only: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/codeAction","params":{
        "textDocument":{"uri":uri},"range":selection,"context":{"diagnostics":[],"only":only}}})
}

fn finish(frames: &mut Vec<Value>) {
    frames.push(json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}

fn response(frames: &[Value], id: u32) -> &Value {
    frames.iter().find(|f| f["id"] == id).unwrap()
}

fn result(frames: &[Value], id: u32) -> &Value {
    &response(frames, id)["result"]
}

fn marked(s: &str) -> (String, Value) {
    let lo = s.find('§').unwrap();
    let s = s.replace('§', "");
    let hi = s.find('¶').unwrap();
    let s = s.replace('¶', "");
    let selected = range(&s, lo, hi);
    (s, selected)
}

fn assert_edit(src: &str, selected: &Value, proposal: &Value, version: i64, expect: &str) {
    let lo = src.find("return ").unwrap();
    let end = src[lo..].find(['\n', '\r']).map_or(src.len(), |n| lo + n);
    assert_eq!(selected["end"], position(src, end));
    assert_eq!(proposal.as_array().unwrap().len(), 1, "{src}: {proposal}");
    let a = &proposal[0];
    assert_eq!(a["kind"], "refactor.extract");
    assert!(a.get("command").is_none());
    assert!(a["edit"].get("changes").is_none());
    assert_eq!(
        a["edit"]["documentChanges"],
        json!([{"textDocument":{"uri":URI,"version":version},
        "edits":[{"range":range(src,lo,end),"newText":expect}]}])
    );
}

#[test]
fn exact_return_expression_extract_with_versioned_edit() {
    for (src, expect) in [
        (
            "def f(a,b):\n    return §a + b¶\n",
            "extracted_value = a + b\n    return extracted_value",
        ),
        (
            "def calculate():\n    return §(1 + 2) * 3¶",
            "extracted_value = (1 + 2) * 3\n    return extracted_value",
        ),
        (
            "def f(x):\r\n  return §x * 2¶\r\n",
            "extracted_value = x * 2\r\n  return extracted_value",
        ),
        (
            "# 🌱 日本語\ndef f(x):\n    return §(x // 2) % 3¶\n",
            "extracted_value = (x // 2) % 3\n    return extracted_value",
        ),
        (
            "def f(x,y):\n    return §x**2+y¶\n\ndef g():\n    return 10\n",
            "extracted_value = x**2+y\n    return extracted_value",
        ),
        ("SCALE = 2 + 3\n\ndef f(x):\n    return §x * 2¶\n\n# comment\ndef g(y):\n    return y\n", "extracted_value = x * 2\n    return extracted_value"),

    ] {
        let (text, selection) = marked(src);
        let mut frames = init(true, json!(["quickfix", "refactor.extract"]));
        frames.push(open(URI, &text, 7));
        frames.push(ask(URI, 2, selection.clone(), json!(["refactor.extract"])));
        frames.push(ask(URI, 3, selection.clone(), json!(["refactor"])));
        frames.push(ask(URI, 4, selection.clone(), json!(["quickfix"])));
        let mut all = ask(URI, 5, selection.clone(), json!(["refactor.extract"]));
        all["params"]["context"]
            .as_object_mut()
            .unwrap()
            .remove("only");
        frames.push(all);
        let mut diagnostic_context = ask(URI, 6, selection.clone(), json!(["refactor.extract"]));
        diagnostic_context["params"]["context"]["diagnostics"] =
            json!([{"message":"other finding","range":selection.clone()}]);
        frames.push(diagnostic_context);
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(
            result(&got, 1)["capabilities"]["codeActionProvider"],
            json!({"codeActionKinds":["quickfix","refactor.extract"],"resolveProvider":false})
        );
        assert_edit(&text, &selection, result(&got, 2), 7, expect);
        assert_eq!(result(&got, 2), result(&got, 3));
        assert_eq!(result(&got, 4), &json!([]));
        assert_eq!(result(&got, 5), result(&got, 2));
        assert_eq!(result(&got, 6), &json!([]));
    }
}

#[test]
fn uncertain_python_refactor_declines_instead_of_guessing() {
    for src in [
        "def f(x):\n    return §x¶ + 2\n",
        "def f(x):\n    return §x¶\n",
        "def f(x):\n    return §x + 2¶ # keep comment\n",
        "def f(x):\n    y=1\n    return §x + y¶\n",
        "def f(x):\n    return §x + 2¶\n    pass\n",
        "def f(x):\n    return §x + g()¶\n",
        "def f(x):\n    return §x.a + 2¶\n",
        "def f(x):\n    return §x[0] + 2¶\n",
        "def f(x):\n    return §x + global_x¶\n",
        "def f(x):\n    return §x + -2¶\n",
        "def f(x):\n    return §\"a\" + \"b\"¶\n",
        "def f(x):\n    return §x + 2¶; pass\n",
        "def f(x=1):\n    return §x + 2¶\n",
        "def f(x:int):\n    return §x + 2¶\n",
        "def f(x) -> int:\n    return §x + 2¶\n",
        "def f(x):\n    return §x + 2¶\ndef f(x):\n    return x + 3\n",
        "def f(f):\n    return §f + 2¶\n",
        "class extracted_value: pass\ndef f(x):\n    return §x + 2¶\n",
        "def g():\n    extracted_value=1\ndef f(x):\n    return §x + 2¶\n",
        "def f(*x):\n    return §x + 2¶\n",
        "async def f(x):\n    return §x + 2¶\n",
        "@decorator\ndef f(x):\n    return §x + 2¶\n",
        "class C:\n    def f(x):\n        return §x + 2¶\n",
        "def outer():\n    def f(x):\n        return §x + 2¶\n",
        "def f(x): return §x + 2¶\n",
        "def f(x):\n\treturn §x + 2¶\n",
        "def f(extracted_value):\n    return §extracted_value + 2¶\n",
        "def f(x):\n    return §x + 2¶\nprint(locals())\n",
        "def f(__debug__):\n    return §__debug__ + 2¶\n",
        "x = \\\ndef f(y):\n    return §y + 2¶\n",
        "def f(x):\n    return §x + 2¶\nfoo =\n",
        "def f(x):\n    return §x + 2¶\nfoo = 1 +\n",
        "def f(x):\n    return §x + 2¶\n\ndef g(__debug__):\n    return 1\n",
        "__debug__ = 1\ndef f(x):\n    return §x + 2¶\n",
        "# coding: not_an_encoding\ndef f(x):\n    return §x + 2¶\n",
        "# \0\ndef f(x):\n    return §x + 2¶\n",
        "def f(x):\n    return §x + ¶\n",
        "def f(x):\n    return §(x + 2¶\n",
        "def f(x):\n    return §x +\n    2¶\n",
    ] {
        let (text, selection) = marked(src);
        let mut frames = init(true, json!(["refactor.extract"]));
        frames.push(open(URI, &text, 1));
        frames.push(ask(URI, 2, selection, json!(["refactor.extract"])));
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(result(&got, 2), &json!([]), "{text}: {got:?}");
    }
}

#[test]
fn capability_and_uri_gates_preserve_previous_quickfix_contract() {
    let (text, selection) = marked("def f(x):\n    return §x + 2¶\n");
    for (versioned, kinds, uri, provider) in [
        (false, json!(["refactor.extract"]), URI, Value::Null),
        (true, json!(["refactor"]), URI, Value::Null),
        (true, json!(["quickfix"]), URI, json!(["quickfix"])),
        (
            true,
            json!(["refactor.extract"]),
            "file:///sample.pyi",
            json!(["refactor.extract"]),
        ),
    ] {
        let mut frames = init(versioned, kinds);
        frames.push(open(uri, &text, 1));
        frames.push(ask(uri, 2, selection.clone(), json!(["refactor.extract"])));
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(
            result(&got, 1)["capabilities"]["codeActionProvider"]["codeActionKinds"],
            provider
        );
        assert_eq!(result(&got, 2), &json!([]));
    }
}

#[test]
fn invalid_range_and_live_version_proof() {
    let (text, selection) = marked("# 😀\ndef f(x):\n    return §x + 2¶\n");
    let mut frames = init(true, json!(["refactor.extract"]));
    frames.push(open(URI, &text, 4));
    frames.push(ask(URI, 2, selection.clone(), json!(["refactor.extract"])));
    frames.push(ask(
        URI,
        3,
        json!({"start":{"line":0,"character":3},"end":{"line":0,"character":4}}),
        json!(["refactor.extract"]),
    ));
    frames.push(ask(
        URI,
        4,
        json!({"start":selection["end"],"end":selection["start"]}),
        json!(["refactor.extract"]),
    ));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":URI,"version":5},"contentChanges":[{"text":"# 😀\ndef f(x):\n    return x + 20\n"}]}}));
    frames.push(ask(URI, 5, selection.clone(), json!(["refactor.extract"])));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":URI}}}));
    frames.push(ask(URI, 6, selection.clone(), json!(["refactor.extract"])));
    frames.push(open(URI, &text, 1));
    frames.push(ask(URI, 7, selection.clone(), json!(["refactor.extract"])));
    finish(&mut frames);
    let got = exchange(frames);
    assert_edit(
        &text,
        &selection,
        result(&got, 2),
        4,
        "extracted_value = x + 2\n    return extracted_value",
    );
    assert_eq!(response(&got, 3)["error"]["code"], -32602);
    assert_eq!(response(&got, 4)["error"]["code"], -32602);
    for id in [5, 6] {
        assert_eq!(result(&got, id), &json!([]));
    }
    assert_edit(
        &text,
        &selection,
        result(&got, 7),
        1,
        "extracted_value = x + 2\n    return extracted_value",
    );
}
