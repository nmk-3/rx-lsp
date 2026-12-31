//! Read-only exact structural generic return hints through the public LSP protocol.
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
    let before = &text[..at];
    json!({"line":before.matches('\n').count(),"character": before.rsplit('\n').next().unwrap().encode_utf16().count()})
}
fn range(uri: &str, id: u32, text: &str, a: usize, b: usize) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":position(text,a),"end":position(text,b)}}})
}
fn reply(frames: &[Value], id: u32) -> &Value {
    frames.iter().find(|m| m["id"] == id).unwrap()
}
fn types(reply: &Value) -> Vec<&Value> {
    reply["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == 1)
        .collect()
}

#[test]
fn exact_generic_result_slots_and_structures_show_informational_types() {
    let uri = "file:///generic-inlay.rs";
    let positives = [
        ("fn id<T>(a:T)->T{a} fn f(){let v=id(1u16);}", ": u16"),
        (
            "fn pair<T,U>(a:T,b:U)->(T,U){(a,b)} fn f(){let v=pair(1u16,true);}",
            ": (u16, bool)",
        ),
        (
            "fn swap<T,U>(a:T,b:U)->(U,T){(b,a)} fn f(){let v=swap(1u16,true);}",
            ": (bool, u16)",
        ),
        (
            "fn one<T>(a:T)->(T,){(a,)} fn f(){let v=one(1i64);}",
            ": (i64,)",
        ),
        (
            "fn array<T>(a:T,b:T)->[T;2]{[a,b]} fn f(){let v=array(1u8,2u8);}",
            ": [u8; 2]",
        ),
        (
            "fn duo<T>(a:T,b:T)->(T,T){(a,b)} fn f(){let v=duo(true,false);}",
            ": (bool, bool)",
        ),
        (
            "fn pair<T,U>(a:T,b:U)->(T,U){(a,b)} fn f(){let _='🌱';let v=pair('🌱',1f32);}",
            ": (char, f32)",
        ),
        (
            "fn first<T,U>(a:T,b:U)->T{a} fn f(){let mut v=first(1i128,false);}",
            ": i128",
        ),
        (
            "fn zero<T>(a:T)->[T;0]{let _=a;[]} fn f(){let v=zero(true);}",
            ": [bool; 0]",
        ),
        (
            "pub fn one<T,>(a:T,)->(T,){(a,)} fn f(){let v=one(1u64,);}",
            ": (u64,)",
        ),
        ("fn rearrange<T,U>(a:T,b:U,c:T)->(U,T,T){(b,a,c)} fn f(){let v=rearrange(1u16,false,2u16);}", ": (bool, u16, u16)"),
    ];
    let negatives = [
        "fn duo<T>(a:T,b:T)->(T,T){(a,b)} fn f(){let v=duo(1u8,2u16);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(1);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(256u8);}",
        "fn id<T:Copy>(a:T)->T{a} fn f(){let v=id(1u8);}",
        "fn id<T>(a:T)->T where T:Copy {a} fn f(){let v=id(1u8);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(id(1u8));}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id::<u8>(1);}",
        "fn id<T>(a:T)->T{a} fn f(){let id=|a:bool| a;let v=id(true);}",
        "type u16=bool; fn id<T>(a:T)->T{a} fn f(){let v=id(1u16);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(true) as u8;}",
        "fn id<T>(a:T)->T{a} fn f(){let v: u8=id(1u8);}",
        "fn first<T,U>(a:T,b:U)->T{a} fn f(){let v=first(1u8);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(&1u8);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(1u8+2u8);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(-1i8);}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(\"a\");}",
        "fn id<T>(a:T)->T{a} fn f(){let v=id(true)}",
        "use std::fmt; fn id<T>(a:T)->T{a} fn f(){let v=id(1u8);}",
        "fn id<T>(a:T)->T{a} mod m{fn f(){let v=id(1u8);}}",
    ];
    let mut frames = initialized();
    for (i, (text, _)) in positives.iter().enumerate() {
        let at = text.rfind("v=").unwrap() + 1;
        let id = 10 + i as u32 * 3;
        frames.push(open(uri, "rust", text));
        frames.push(range(uri, id, text, 0, text.len()));
        frames.push(range(uri, id + 1, text, at, at + 1));
        frames.push(range(uri, id + 2, text, 0, at));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    for (i, text) in negatives.iter().enumerate() {
        frames.push(open(uri, "rust", text));
        frames.push(range(uri, 100 + i as u32, text, 0, text.len()));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (text, label)) in positives.iter().enumerate() {
        let at = text.rfind("v=").unwrap() + 1;
        let id = 10 + i as u32 * 3;
        let h = types(reply(&replies, id));
        assert_eq!(h.len(), 1, "{text:?}: {h:?}");
        assert_eq!(
            *h[0],
            json!({"position":position(text,at),"label":label,"kind":1}),
            "{text:?}"
        );
        assert_eq!(types(reply(&replies, id + 1)), h);
        assert!(types(reply(&replies, id + 2)).is_empty());
    }
    for (i, text) in negatives.iter().enumerate() {
        assert!(
            types(reply(&replies, 100 + i as u32)).is_empty(),
            "{text:?}: {:?}",
            reply(&replies, 100 + i as u32)
        );
    }
}

#[test]
fn generic_result_hint_updates_exact_range_and_preserves_existing_cap() {
    let uri = "file:///generic-cap.rs";
    let good = "fn id<T>(a:T)->T{a} fn f(){let v=id(1u8);}";
    let unknown = "fn id<T>(a:T)->T{a} fn f(){let v=id(1);}";
    let cap = format!(
        "fn id<T>(a:T)->T{{a}} fn f(){{let v=id(1u8);{}}}",
        (0..128)
            .map(|i| format!("let n{i}=true;"))
            .collect::<String>()
    );
    let mut frames = initialized();
    frames.push(open(uri, "rust", good));
    frames.push(range(uri, 10, good, 0, good.len()));
    frames.push(replace(uri, 2, unknown));
    frames.push(range(uri, 11, unknown, 0, unknown.len()));
    frames.push(replace(uri, 3, good));
    frames.push(range(uri, 12, good, 0, good.len()));
    frames.push(replace(uri, 4, &cap));
    frames.push(range(uri, 13, &cap, 0, cap.len()));
    let at = cap.find("v=").unwrap() + 1;
    frames.push(range(uri, 14, &cap, at, at + 1));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    assert_eq!(types(reply(&replies, 10))[0]["label"], ": u8");
    assert!(types(reply(&replies, 11)).is_empty());
    assert_eq!(types(reply(&replies, 12)), types(reply(&replies, 10)));
    let full = types(reply(&replies, 13));
    assert_eq!(full.len(), 128);
    assert!(full.iter().all(|h| h["label"] == ": bool"), "{full:?}");
    let narrow = types(reply(&replies, 14));
    assert_eq!(narrow.len(), 1);
    assert_eq!(
        *narrow[0],
        json!({"position":position(&cap,at),"label":": u8","kind":1})
    );
}
