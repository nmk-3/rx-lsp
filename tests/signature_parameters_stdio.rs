//! Ordinary signature formal defaults and rest presentation, public stdio only.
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
fn formal_defaults_do_not_confuse_comparison_with_type_arguments() {
    for (uri, lang, src, params) in [
        ("file:///sample.py","python","def f(flag=1 < 2, limit=3): pass\nf(True, §4)",vec!["flag=1 < 2","limit=3"]),
        ("file:///sample.py","python","def f(flag: bool = 1 < 2, limit: int=3): pass\nf(True, §4)",vec!["flag: bool = 1 < 2","limit: int=3"]),
        ("file:///sample.py","python","def f(flag=1 > 2, later: dict[str,int]={}): pass\nf(False, §{})",vec!["flag=1 > 2","later: dict[str,int]={}"]),
        ("file:///sample.js","javascript","function f(flag = 1 < 2, limit = 3) {}\nf(true, §4)",vec!["flag = 1 < 2","limit = 3"]),
        ("file:///sample.ts","typescript","function f(flag: boolean=1 < 2, limit:number=3){}\nf(true, §4)",vec!["flag: boolean=1 < 2","limit:number=3"]),
        ("file:///sample.ts","typescript","function f(a: Map<string, Array<number>>, b: string){}\nf(new Map(), §\"x\")",vec!["a: Map<string, Array<number>>","b: string"]),
        ("file:///sample.ts","typescript","declare function factory<A, B>(): A; function f(a = factory<number,string>(), b=1){}\nf(1, §2)",vec!["a = factory<number,string>()","b=1"]),
        ("file:///sample.ts","typescript","function f(flag=2 > 1, items: Map<string,number> = new Map()){}\nf(true, §new Map())",vec!["flag=2 > 1","items: Map<string,number> = new Map()"]),
        ("file:///sample.rs","rust","fn f(a: Vec<Vec<i32>>, b: i32) {} fn main(){f(vec![], §1);}",vec!["a: Vec<Vec<i32>>","b: i32"]),
        ("file:///sample.js","javascript","function f(a,b){} function g(a,b){}\nf(g(1,2),§3)",vec!["a","b"]),
    ] { expect(uri,lang,src,&params,1); }
}

#[test]
fn only_exact_terminal_positional_rest_absorbs_additional_arguments() {
    for (uri, lang, src, params, active) in [
        (
            "file:///sample.js",
            "javascript",
            "function f(prefix,...args){}\nf(\"a\",1,2,§3)",
            vec!["prefix", "...args"],
            1,
        ),
        (
            "file:///sample.ts",
            "typescript",
            "function f(prefix: string,...args:number[]){}\nf(\"a\",1,2,§3)",
            vec!["prefix: string", "...args:number[]"],
            1,
        ),
        (
            "file:///sample.ts",
            "typescript",
            "class C {f(this:C,...args: number[]){}} const c=new C(); c.f(1,2,§3)",
            vec!["...args: number[]"],
            0,
        ),
        (
            "file:///sample.py",
            "python",
            "def f(prefix,*args): pass\nf(\"a\",1,2,§3)",
            vec!["prefix", "*args"],
            1,
        ),
        (
            "file:///sample.py",
            "python",
            "class C:\n    def f(self, *args: int): pass\nc=C(); c.f(1,2,§3)",
            vec!["*args: int"],
            0,
        ),
    ] {
        expect(uri, lang, src, &params, active);
    }

    for (uri, lang, src, params) in [
        (
            "file:///sample.js",
            "javascript",
            "function f(a,b){}\nf(1,2,§3)",
            vec!["a", "b"],
        ),
        (
            "file:///sample.py",
            "python",
            "def f(prefix,**kwargs): pass\nf(\"a\", one=1,two=2,§three=3)",
            vec!["prefix", "**kwargs"],
        ),
        (
            "file:///sample.py",
            "python",
            "def f(a,/, *args): pass\nf(1,2,3,§4)",
            vec!["a", "/", "*args"],
        ),
        (
            "file:///sample.py",
            "python",
            "def f(a,*args,b=3): pass\nf(1,2,3,§4)",
            vec!["a", "*args", "b=3"],
        ),
        (
            "file:///sample.py",
            "python",
            "def f(a,*,b=3): pass\nf(1,b=2,other=3,§more=4)",
            vec!["a", "*", "b=3"],
        ),
    ] {
        let got = signature(uri, lang, src, false);
        let actual = got["signatures"][0]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["label"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(actual, params, "{src}: {got}");
        assert!(got.get("activeParameter").is_none(), "{src}: {got}");
    }
    let kw = signature(
        "file:///sample.py",
        "python",
        "def f(prefix,**kwargs): pass\nf(\"a\", §1)",
        false,
    );
    assert!(kw.get("activeParameter").is_none(), "{kw}");
    expect(
        "file:///sample.js",
        "javascript",
        "function f(){} f(§);",
        &[],
        0,
    );
}

#[test]
fn rest_and_default_labels_still_round_trip_utf16() {
    let src = "function f(text = \"🌱\", ...args){}\nf(\"x\",1,2,§3)";
    let strings = signature("file:///sample.js", "javascript", src, false);
    let offsets = signature("file:///sample.js", "javascript", src, true);
    assert_eq!(strings["activeParameter"], 1);
    assert_eq!(offsets["activeParameter"], 1);
    let labels = strings["signatures"][0]["parameters"].as_array().unwrap();
    let label = offsets["signatures"][0]["label"]
        .as_str()
        .unwrap()
        .encode_utf16()
        .collect::<Vec<_>>();
    for (i, p) in offsets["signatures"][0]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let a = p["label"][0].as_u64().unwrap() as usize;
        let b = p["label"][1].as_u64().unwrap() as usize;
        assert_eq!(
            String::from_utf16(&label[a..b]).unwrap(),
            labels[i]["label"].as_str().unwrap()
        );
    }
}
