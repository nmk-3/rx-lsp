//! Ordinary signature receiver presentation, public stdio only.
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

fn signature(uri: &str, lang: &str, marked: &str, offsets: bool) -> Value {
    let at = marked.find('§').unwrap();
    let text = marked.replace('§', "");
    let mut frames = init();
    frames[0]["params"]["capabilities"] = json!({"textDocument":{"signatureHelp":{"signatureInformation":{"parameterInformation":{"labelOffsetSupport":offsets}}}}});
    frames.push(open(uri, lang, &text));
    frames.push(ask(uri, 10, "signatureHelp", &position(&text, at)));
    finish(&mut frames);
    let replies = exchange(frames);
    result(&replies, 10).clone()
}

fn expect(uri: &str, lang: &str, src: &str, params: &[&str], active: usize) {
    let got = signature(uri, lang, src, false);
    let sig = &got["signatures"][0];
    let labels = sig["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(labels, params, "{src}: {got}");
    assert_eq!(got["activeParameter"], active, "{src}: {got}");
}

#[test]
fn explicit_js_ts_names_and_special_this_parameter() {
    expect(
        "file:///sample.ts",
        "typescript",
        "class C {set(self: string, value: number){}} const c=new C(); c.set(\"x\", §1);",
        &["self: string", "value: number"],
        1,
    );
    expect(
        "file:///sample.ts",
        "typescript",
        "class C {set(cls: string, value: number){}} const c=new C(); c.set(\"x\", §1);",
        &["cls: string", "value: number"],
        1,
    );
    expect(
        "file:///sample.js",
        "javascript",
        "class C {set(self, value){}} const c=new C(); c.set(\"x\", §1);",
        &["self", "value"],
        1,
    );
    expect(
        "file:///sample.ts",
        "typescript",
        "class C {set(this: C, value: number){}} const c=new C(); c.set(§1);",
        &["value: number"],
        0,
    );
    expect(
        "file:///sample.ts",
        "typescript",
        "function f(this: void, value: number){} f(§1);",
        &["value: number"],
        0,
    );
    expect(
        "file:///sample.js",
        "javascript",
        "function f(self, value){} f(\"x\", §1);",
        &["self", "value"],
        1,
    );
    expect(
        "file:///sample.js",
        "javascript",
        "function f(){} f(§);",
        &[],
        0,
    );
}

#[test]
fn rust_dot_receiver_and_explicit_associated_call() {
    let before = "struct A; impl A { fn f(&self, n: i32) {} } fn main(){let a=A;";
    expect(
        "file:///sample.rs",
        "rust",
        &format!("{before} a.f(§1);}}"),
        &["n: i32"],
        0,
    );
    expect(
        "file:///sample.rs",
        "rust",
        &format!("{before} A::f(&a, §1);}}"),
        &["&self", "n: i32"],
        1,
    );
    let typed = "struct A; impl A { fn f(self: &Self, n: i32) {} } fn main(){let a=A;";
    expect(
        "file:///sample.rs",
        "rust",
        &format!("{typed} a.f(§1);}}"),
        &["n: i32"],
        0,
    );
    expect(
        "file:///sample.rs",
        "rust",
        &format!("{typed} A::f(&a, §1);}}"),
        &["self: &Self", "n: i32"],
        1,
    );
}

#[test]
fn python_descriptor_and_actual_call_style() {
    const URI: &str = "file:///sample.py";
    for (src,params,active) in [
        ("class C:\n    @staticmethod\n    def f(self, amount):\n        pass\nC.f(\"x\", §1)",vec!["self","amount"],1),
        ("class C:\n    @staticmethod\n    def f(cls, amount):\n        pass\nc=C(); c.f(\"x\", §1)",vec!["cls","amount"],1),
        ("class C:\n    @classmethod\n    def f(cls, amount):\n        pass\nC.f(§1)",vec!["amount"],0),
        ("class C:\n    @classmethod\n    def f(klass, amount):\n        pass\nc=C(); c.f(§1)",vec!["amount"],0),
        ("class C:\n    def f(self, amount):\n        pass\nc=C(); c.f(§1)",vec!["amount"],0),
        ("class C:\n    def f(obj, amount):\n        pass\nc=C(); c.f(§1)",vec!["amount"],0),
        ("class C:\n    def f(self, amount):\n        pass\nC.f(C(), §1)",vec!["self","amount"],1),
        ("class C:\n    def f(self, amount):\n        pass\nC().f(§1)",vec!["amount"],0),
        ("class C:\n    def __init__(self, amount):\n        pass\nC(§1)",vec!["amount"],0),
        ("class C:\n    def f(self, amount):\n        pass\n    def g(self):\n        self.f(§1)",vec!["amount"],0),
        ("class C:\n    def f(self, amount):\n        pass\n    @classmethod\n    def g(klass):\n        klass.f(C(), §1)",vec!["self","amount"],1),
        // A decorator alias or a shadowed builtin is not proof of an
        // implicit binding. Keep the declaration's explicit list.
        ("from builtins import staticmethod as deco\nclass C:\n    @deco\n    def f(self, amount):\n        pass\nC.f(\"x\", §1)",vec!["self","amount"],1),
        ("def classmethod(f): return f\nclass C:\n    @classmethod\n    def f(cls, amount):\n        pass\nC.f(C(), §1)",vec!["cls","amount"],1),
    ] {
        expect(URI,"python",src,&params,active);
    }
}

#[test]
fn negotiated_parameter_labels_use_exact_utf16_ranges() {
    let marked = "function f(text = \"🌱\", value = 2) {}\nf(\"x\", §1);";
    let old = signature("file:///sample.js", "javascript", marked, false);
    let got = signature("file:///sample.js", "javascript", marked, true);
    assert_eq!(got["activeParameter"], 1);
    assert_eq!(old["signatures"][0]["label"], got["signatures"][0]["label"]);
    let label = got["signatures"][0]["label"]
        .as_str()
        .unwrap()
        .encode_utf16()
        .collect::<Vec<_>>();
    let expected = old["signatures"][0]["parameters"].as_array().unwrap();
    let params = got["signatures"][0]["parameters"].as_array().unwrap();
    assert_eq!(params.len(), 2);
    for (i, p) in params.iter().enumerate() {
        let [a, b] = p["label"].as_array().unwrap().as_slice() else {
            panic!("{p}")
        };
        let a = a.as_u64().unwrap() as usize;
        let b = b.as_u64().unwrap() as usize;
        assert_eq!(
            String::from_utf16(&label[a..b]).unwrap(),
            expected[i]["label"].as_str().unwrap()
        );
    }
}
