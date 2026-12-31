//! Named argument signature presentation only, public stdio.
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
fn exact_python_named_slots_with_defaults_and_receivers() {
    const URI: &str = "file:///sample.py";
    for (src, params, active) in [
        (
            "def f(a,b,c=3): pass\nf(b=§2,a=1)",
            vec!["a", "b", "c=3"],
            1,
        ),
        (
            "def f(a,b,c=3): pass\nf(b=2,a=§1)",
            vec!["a", "b", "c=3"],
            0,
        ),
        (
            "def f(a,b,c=3): pass\nf(1,c=§3,b=2)",
            vec!["a", "b", "c=3"],
            2,
        ),
        (
            "def g(x,y): return x+y\ndef f(a,b,c=3): pass\nf(b=g(1,2)§,a=1)",
            vec!["a", "b", "c=3"],
            1,
        ),
        (
            "def f(a,*,b=2,c=3): pass\nf(1,c=§4)",
            vec!["a", "*", "b=2", "c=3"],
            3,
        ),
        (
            "def f(a,b,/,c=3): pass\nf(1,2,c=§4)",
            vec!["a", "b", "/", "c=3"],
            3,
        ),
        (
            "class C:\n    def f(self,a,b): pass\nc=C(); c.f(b=§2,a=1)",
            vec!["a", "b"],
            1,
        ),
        (
            "class C:\n    @classmethod\n    def f(cls,a,b): pass\nC.f(b=§2,a=1)",
            vec!["a", "b"],
            1,
        ),
        (
            "class C:\n    @staticmethod\n    def f(self,a,b): pass\nC.f(b=§2,self=1,a=3)",
            vec!["self", "a", "b"],
            2,
        ),
        (
            "class C:\n    def f(self,a,b): pass\nC.f(b=§2,self=C(),a=1)",
            vec!["self", "a", "b"],
            2,
        ),
        (
            "def f(a,*args,b=2): pass\nf(1,2,3,b=§4)",
            vec!["a", "*args", "b=2"],
            2,
        ),
        ("def f(a,b): pass\nf(a=1,b=§2)", vec!["a", "b"], 1),
        (
            "def f(prefix,*args): pass\nf(1,2,3,§4)",
            vec!["prefix", "*args"],
            1,
        ),
        (
            "def f(flag=1<2,limit=3): pass\nf(True,§4)",
            vec!["flag=1<2", "limit=3"],
            1,
        ),
    ] {
        expect(URI, "python", src, &params, active);
    }
}

#[test]
fn missing_named_parameter_omits_active_without_inventing_keyword_rest() {
    const URI: &str = "file:///sample.py";
    for (src, params) in [
        (
            "def f(a,b,**kw): pass\nf(a=1,unknown=§2,b=3)",
            vec!["a", "b", "**kw"],
        ),
        ("def f(a,/,**kw): pass\nf(1,a=§2)", vec!["a", "/", "**kw"]),
        ("def f(*args,**kw): pass\nf(args=§2)", vec!["*args", "**kw"]),
    ] {
        let got = signature(URI, "python", src, false);
        let actual = got["signatures"][0]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["label"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(actual, params, "{src}: {got}");
        assert!(got.get("activeParameter").is_none(), "{src}: {got}");
    }
    let got = signature(
        "file:///sample.kt",
        "kotlin",
        "fun f(a:Int,b:Int){}\nfun g(){f(unknown=§2,a=1)}",
        false,
    );
    assert_eq!(got["signatures"][0]["label"], "f(a:Int, b:Int)");
    assert!(got.get("activeParameter").is_none(), "{got}");
}

#[test]
fn exact_kotlin_free_named_arguments_and_conservative_controls() {
    const URI: &str = "file:///sample.kt";
    for (src, params, active) in [
        (
            "fun f(a:Int,b:Int,c:Int=3){}\nfun g(){f(b=§2,a=1)}",
            vec!["a:Int", "b:Int", "c:Int=3"],
            1,
        ),
        (
            "fun f(a:Int,b:Int,c:Int=3){}\nfun g(){f(b=2,a=§1)}",
            vec!["a:Int", "b:Int", "c:Int=3"],
            0,
        ),
        (
            "fun f(a:Int,b:Int,c:Int=3){}\nfun g(){f(1,c=§3,b=2)}",
            vec!["a:Int", "b:Int", "c:Int=3"],
            2,
        ),
        (
            "fun g(x:Int,y:Int):Int{return x+y}\nfun f(a:Int,b:Int){}\nfun h(){f(b=g(1,2)§,a=1)}",
            vec!["a:Int", "b:Int"],
            1,
        ),
        (
            "fun f(a:Boolean,b:Int){}\nfun g(){f(1==1,b=§2)}",
            vec!["a:Boolean", "b:Int"],
            1,
        ),
        (
            "fun f(vararg values:Int, tail:Int=0){}\nfun g(){f(tail=§1)}",
            vec!["vararg values:Int", "tail:Int=0"],
            0,
        ),
        (
            "inline fun f(a:Int,b:Int){}\nfun g(){f(b=§2,a=1)}",
            vec!["a:Int", "b:Int"],
            0,
        ),
    ] {
        expect(URI, "kotlin", src, &params, active);
    }
    let overload = signature(
        URI,
        "kotlin",
        "fun f(a:Int,b:Int){}\nfun f(a:String,b:String){}\nfun g(){f(b=§2,a=1)}",
        false,
    );
    assert_eq!(overload["signatures"].as_array().unwrap().len(), 2);
    assert_eq!(overload["activeParameter"], 0);
}

#[test]
fn unknown_decorators_alias_unpacking_and_lambda_retain_previous_presentation() {
    const URI: &str = "file:///sample.py";
    for (src, params, active) in [
        (
            "def deco(f): return f\n@deco\ndef f(a,b): pass\nf(b=§2,a=1)",
            vec!["a", "b"],
            0,
        ),
        (
            "class C:\n    def f(self,a,b): pass\nAlias=C; Alias.f(b=§2,self=C(),a=1)",
            vec!["self", "a", "b"],
            0,
        ),
        (
            "def f(a,b,c=3): pass\nf(**{\"a\":1},c=§3,b=2)",
            vec!["a", "b", "c=3"],
            1,
        ),
        (
            "def f(a,b): pass\nf(lambda x,y=§2:x+y,3)",
            vec!["a", "b"],
            1,
        ),
    ] {
        expect(URI, "python", src, &params, active);
    }
}

#[test]
fn named_argument_negotiated_utf16_preserves_exact_display_labels() {
    let src = "def f(a=\"🌱\",b=2): pass\nf(b=§3)";
    let plain = signature("file:///sample.py", "python", src, false);
    let offsets = signature("file:///sample.py", "python", src, true);
    assert_eq!(plain["activeParameter"], 1);
    assert_eq!(offsets["activeParameter"], 1);
    let labels = plain["signatures"][0]["parameters"].as_array().unwrap();
    let label = offsets["signatures"][0]["label"]
        .as_str()
        .unwrap()
        .encode_utf16()
        .collect::<Vec<_>>();
    assert_eq!(
        plain["signatures"][0]["label"],
        offsets["signatures"][0]["label"]
    );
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
