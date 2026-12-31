//! Ordinary Lua lexical visibility through the public LSP transport.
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

fn result(frames: &[Value], id: u32) -> &Value {
    &response(frames, id)["result"]
}

fn rename(uri: &str, id: u32, pos: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/rename","params":{"textDocument":{"uri":uri},"position":pos,"newName":"renamed"}})
}

const URI: &str = "file:///lua_local_visibility.lua";

fn location(src: &str, n: usize) -> Value {
    json!({"uri": URI, "range":{"start":position(src,n),"end":position(src,n+1)}})
}

fn references(id: u32, pos: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/references","params":{"textDocument":{"uri":URI},"position":pos,"context":{"includeDeclaration":true}}})
}

fn ranges(value: &Value) -> Vec<Value> {
    let mut v = value.as_array().unwrap().clone();
    v.sort_by_key(|l| {
        (
            l["range"]["start"]["line"].as_u64().unwrap(),
            l["range"]["start"]["character"].as_u64().unwrap(),
        )
    });
    v
}

fn expect_rename(frames: &[Value], id: u32, expected: &[Value]) {
    let reply = response(frames, id);
    // Exact local binding is ordinarily renameable, as in the existing
    // local-variable fixtures; do not turn refusal into a passing assertion.
    assert!(reply.get("error").is_none(), "{reply}");
    let changes = reply["result"]["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 1);
    let edits = changes[URI].as_array().unwrap();
    assert_eq!(edits.len(), expected.len());
    let found = edits
        .iter()
        .map(|e| {
            assert_eq!(e["newText"], "renamed");
            json!({"uri":URI,"range":e["range"]})
        })
        .collect::<Vec<_>>();
    assert_eq!(ranges(&json!(found)), ranges(&json!(expected)));
}

#[test]
fn nested_local_function_initializer_keeps_outer_reference_and_rename() {
    let src = "local f = function() return 1 end\ndo\n  local f = function() return f() end\n  print(f())\nend";
    let outer = src.find("f =").unwrap();
    let inner = src.rfind("f =").unwrap();
    let capture = src.find("return f()").unwrap() + "return ".len();
    let later = src.find("print(f())").unwrap() + "print(".len();
    let mut frames = init();
    frames.push(open(URI, "lua", src));
    for (id, point) in [(10, capture), (20, later)] {
        let p = position(src, point);
        frames.push(ask(URI, id, "definition", &p));
        frames.push(references(id + 1, &p));
        frames.push(rename(URI, id + 2, &p));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (id, declared, used) in [(10, outer, capture), (20, inner, later)] {
        let expected = [location(src, declared), location(src, used)];
        assert_eq!(result(&replies, id), &json!([expected[0]]));
        assert_eq!(ranges(result(&replies, id + 1)), ranges(&json!(expected)));
        expect_rename(&replies, id + 2, &expected);
    }
}

#[test]
fn lua_initializer_and_recursion_visibility_controls() {
    // Marked declaration and usage for ordinary scope distinctions.
    for marked in [
        "local ¤f=function() return 1 end; local f=function() return §f() end; return f()",
        "local f=function() return 1 end; local ¤f=function() return f() end; return §f()",
        "local function f() return 1 end; do local function ¤f() return §f() end end",
        "local ¤f; f=function() return §f end",
        "function ¤f() return 1 end; do local f=function() return §f() end end",
        "local f=1; do local ¤f=2; print(§f) end",
        "local ¤f=1; do local f=function() return §f end end",
        "local ¤f=1; do local g=function() return §f end end",
    ] {
        let declared = marked.find('¤').unwrap();
        let without_decl = marked.replace('¤', "");
        let used = without_decl.find('§').unwrap();
        let src = without_decl.replace('§', "");
        let mut frames = init();
        frames.push(open(URI, "lua", &src));
        frames.push(ask(URI, 10, "definition", &position(&src, used)));
        finish(&mut frames);
        let replies = exchange(frames);
        assert_eq!(
            result(&replies, 10),
            &json!([location(&src, declared)]),
            "{marked}"
        );
    }
}
