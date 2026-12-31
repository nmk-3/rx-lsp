//! Ordinary standard-library literal hints through the public LSP transport.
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
fn literal_hints_are_available_without_new_definition_or_rename() {
    let samples = [
        ("rust", "fn f() -> usize { \"🦀abc\".len() }", "len"),
        (
            "javascript",
            "const out = '🦀abc'.toUpperCase();",
            "toUpperCase",
        ),
        (
            "typescript",
            "const out: string = '🦀abc'.toUpperCase();",
            "toUpperCase",
        ),
        ("python", "out = '🦀abc'.upper()", "upper"),
        (
            "java",
            "class C { int f() { return \"abc\".length(); } }",
            "length",
        ),
        (
            "csharp",
            "class C { int F() { return \"abc\".Length; } }",
            "Length",
        ),
        (
            "kotlin",
            "fun f(): String = \"abc\".uppercase()",
            "uppercase",
        ),
        ("swift", "let count = \"abc\".count", "count"),
        ("ruby", "out = 'abc'.upcase", "upcase"),
        ("lua", "local out = ('abc'):upper()", "upper"),
        ("python", "'first'\n'second'.upper()", "upper"),
        (
            "javascript",
            "const obj = {value:'abc'.toUpperCase()};",
            "toUpperCase",
        ),
        ("rust", "fn f() -> usize { (\"abc\").len() }", "len"),
    ];
    let uri = "file:///literal";
    let mut frames = init();
    for (i, (lang, text, name)) in samples.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let prefix = position(text, at + 2);
        let start = position(text, at);
        frames.push(open(uri, lang, text));
        let id = 10 + i as u32 * 10;
        frames.push(ask(uri, id, "completion", &prefix));
        frames.push(ask(uri, id + 1, "hover", &prefix));
        frames.push(ask(uri, id + 2, "definition", &prefix));
        frames.push(ask(uri, id + 3, "prepareRename", &prefix));
        frames.push(ask(uri, id + 4, "completion", &start));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (lang, text, name)) in samples.iter().enumerate() {
        let at = text.rfind(name).unwrap();
        let id = 10 + i as u32 * 10;
        let result = &response(&replies, id)["result"];
        let item = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["label"] == *name)
            .unwrap_or_else(|| panic!("{lang}: {result}"));
        assert!(item_has_catalog(item), "{lang}: {item}");
        assert_eq!(
            item["textEdit"]["range"],
            json!({"start":position(text,at),"end":position(text,at+2)}),
            "{lang}"
        );
        let hover = &response(&replies, id + 1)["result"];
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .contains("standard library candidate"),
            "{lang}: {hover}"
        );
        assert_eq!(
            hover["range"],
            json!({"start":position(text,at),"end":position(text,at+name.len())}),
            "{lang}"
        );
        let defs = &response(&replies, id + 2)["result"];
        assert!(defs.as_array().is_some_and(Vec::is_empty), "{lang}: {defs}");
        let prep = response(&replies, id + 3);
        assert!(prep["result"].is_null(), "{lang}: {prep}");
        assert!(has_catalog(&response(&replies, id + 4)["result"]), "{lang}");
    }
}

#[test]
fn no_guess_from_names_calls_other_literals_or_closed_uris() {
    let samples = [
        ("python", "out = unknown.upper()", "upper"),
        ("python", "out = factory('abc').upper()", "upper"),
        ("python", "out = b'abc'.upper()", "upper"),
        (
            "javascript",
            "const out = /abc/.toUpperCase();",
            "toUpperCase",
        ),
        (
            "javascript",
            "const out = factory('abc').toUpperCase();",
            "toUpperCase",
        ),
        (
            "javascript",
            "const out = `abc`.toUpperCase();",
            "toUpperCase",
        ),
        ("rust", "fn f() -> usize { b\"abc\".len() }", "len"),
        (
            "java",
            "class C { int f() { return 'a'.length(); } }",
            "length",
        ),
        ("cpp", "int f(){ return \"abc\".size(); }", "size"),
        ("ruby", "out = :\"abc\".upcase", "upcase"),
        (
            "kotlin",
            "fun f(s: String) = \"$s\".uppercase()",
            "uppercase",
        ),
        (
            "swift",
            "func f(_ n: Int) -> String { return \"a\\(n)\".uppercased() }",
            "uppercased",
        ),
        ("lua", "local out = factory('abc'):upper()", "upper"),
        ("python", "out = 'abc'\n# upper", "upper"),
        (
            "javascript",
            "class String { onlyLocal() {} }\nconst s = new String(); s.onlyLocal();",
            "onlyLocal",
        ),
    ];
    let uri = "file:///literal-neg";
    let mut frames = init();
    for (i, (lang, text, name)) in samples.iter().enumerate() {
        frames.push(open(uri, lang, text));
        let p = position(text, text.rfind(name).unwrap() + 2);
        let id = 10 + i as u32 * 10;
        frames.push(ask(uri, id, "completion", &p));
        frames.push(ask(uri, id + 1, "hover", &p));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
        frames.push(ask(uri, id + 2, "completion", &p));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        let id = 10 + i as u32 * 10;
        for n in [id, id + 2] {
            assert!(
                !has_catalog(&response(&replies, n)["result"]),
                "{lang}: {text}: {}",
                response(&replies, n)
            );
        }
        let hover = &response(&replies, id + 1)["result"];
        assert!(
            !hover["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .contains("standard library candidate"),
            "{lang}: {text}"
        );
        if text.contains("onlyLocal") {
            let item = response(&replies, id)["result"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["label"] == "onlyLocal")
                .unwrap();
            assert!(!item_has_catalog(item));
        }
    }
}

#[test]
fn literal_hint_follows_document_edits_without_stale_catalog() {
    let uri = "file:///changing.py";
    let literal = "'abc'.upper()";
    let unknown = "value.upper()";
    let mut frames = init();
    frames.push(open(uri, "python", literal));
    let first = position(literal, literal.find("upper").unwrap() + 2);
    let second = position(unknown, unknown.find("upper").unwrap() + 2);
    frames.push(ask(uri, 10, "completion", &first));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":unknown}]}}));
    frames.push(ask(uri, 11, "completion", &second));
    frames.push(ask(uri, 12, "hover", &second));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":3},"contentChanges":[{"text":literal}]}}));
    frames.push(ask(uri, 13, "completion", &first));
    finish(&mut frames);
    let replies = exchange(frames);
    assert!(has_catalog(&response(&replies, 10)["result"]));
    assert!(!has_catalog(&response(&replies, 11)["result"]));
    assert!(response(&replies, 12)["result"].is_null());
    assert!(has_catalog(&response(&replies, 13)["result"]));
}

#[test]
fn exact_literal_hint_outranks_unrelated_member_but_preserves_known_project_receiver() {
    let uri = "file:///literal-priority.rs";
    let text = "struct Item;\nimpl Item { fn len(&self) -> usize { 2 } fn local_only(&self) {} }\nfn f(i: Item) -> usize { let _n = i.len(); \"abc\".len() }\n";
    let known = text.find("i.len").unwrap() + 2;
    let literal = text.rfind("len").unwrap();
    let mut frames = init();
    frames.push(open(uri, "rust", text));
    frames.push(ask(uri, 10, "completion", &position(text, known + 2)));
    frames.push(ask(uri, 11, "hover", &position(text, known + 2)));
    frames.push(ask(uri, 12, "completion", &position(text, literal + 2)));
    frames.push(ask(uri, 13, "hover", &position(text, literal + 2)));
    frames.push(ask(uri, 14, "completion", &position(text, literal)));
    finish(&mut frames);
    let replies = exchange(frames);
    let member = |id| {
        response(&replies, id)["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == "len")
            .unwrap()
    };
    assert!(!item_has_catalog(member(10)));
    assert!(!response(&replies, 11)["result"]["contents"]["value"]
        .as_str()
        .unwrap()
        .contains("standard library candidate"));
    assert!(item_has_catalog(member(12)));
    assert!(response(&replies, 13)["result"]["contents"]["value"]
        .as_str()
        .unwrap()
        .starts_with("**str.len**"));
    assert!(response(&replies, 14)["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["label"] == "local_only"));
}

#[test]
fn exact_local_string_hints_are_conservative() {
    let cases = [
        (
            "javascript",
            "js",
            "function f() { const s = 'abc'; with ({s:42}) s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let s = \"abc\"; println!(\"hello\"); s.len() }",
            "len",
            false,
        ),
        (
            "javascript",
            "js",
            "function f(s: string) { return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "typescript",
            "ts",
            "function f(s: string) { return s.toUpperCase(); }",
            "toUpperCase",
            true,
        ),
        (
            "typescript",
            "ts",
            "function f() { let s: string = 'abc'; return s.toUpperCase(); }",
            "toUpperCase",
            true,
        ),
        (
            "typescript",
            "tsx",
            "function f() { const s: string = 'abc'; return s.toUpperCase(); }",
            "toUpperCase",
            true,
        ),
        (
            "javascript",
            "js",
            "function f() { const s = '🦀abc'; return s.toUpperCase(); }",
            "toUpperCase",
            true,
        ),
        (
            "typescript",
            "ts",
            "function f() { const s = 'abc'; return s.toUpperCase(); }",
            "toUpperCase",
            true,
        ),
        (
            "csharp",
            "cs",
            "class C { string F(string s) { return s.ToUpper(); } }",
            "ToUpper",
            true,
        ),
        (
            "csharp",
            "cs",
            "class C { string F() { string s = \"abc\"; return s.ToUpper(); } }",
            "ToUpper",
            true,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let s = \"abc\"; s.len() }",
            "len",
            true,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let s = 1; let s = \"abc\"; s.len() }",
            "len",
            true,
        ),
        (
            "java",
            "java",
            "class C { int f() { var s = \"abc\"; return s.length(); } }",
            "length",
            true,
        ),
        (
            "typescript",
            "ts",
            "function f(s?: string) { return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "typescript",
            "ts",
            "function f(s: string | number) { return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "typescript",
            "ts",
            "function f(s: string[]) { return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "typescript",
            "ts",
            "type Alias = string; function f(s: Alias) { return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "typescript",
            "ts",
            "function f(s: String) { return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "javascript",
            "js",
            "function f() { let s = 'abc'; s = 1; return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "javascript",
            "js",
            "function f() { const s = 'abc'.length; return s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "javascript",
            "js",
            "function f() { const s = 'abc'; { const s = {}; return s.toUpperCase(); } }",
            "toUpperCase",
            false,
        ),
        (
            "javascript",
            "js",
            "function f() { const s = 'abc'; return obj.s.toUpperCase(); }",
            "toUpperCase",
            false,
        ),
        (
            "csharp",
            "cs",
            "class C { int F(string[] s) { return s.Length; } }",
            "Length",
            false,
        ),
        (
            "csharp",
            "cs",
            "class String {} class C { string F(String s) { return s.ToUpper(); } }",
            "ToUpper",
            false,
        ),
        (
            "csharp",
            "cs",
            "class C { string F() { object s = \"abc\"; return s.ToUpper(); } }",
            "ToUpper",
            false,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let mut s = \"abc\"; s.len() }",
            "len",
            false,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let s = b\"abc\"; s.len() }",
            "len",
            false,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let s = \"abc\".len(); s.len() }",
            "len",
            false,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let s = \"abc\"; let s = 1; s.len() }",
            "len",
            false,
        ),
        (
            "rust",
            "rs",
            "fn f() -> usize { let (s,) = (\"abc\",); s.len() }",
            "len",
            false,
        ),
        (
            "java",
            "java",
            "class String {} class C { int f(String s) { return s.length(); } }",
            "length",
            false,
        ),
        (
            "java",
            "java",
            "class C { int f() { var s = \"abc\".length(); return s.length(); } }",
            "length",
            false,
        ),
    ];
    let mut frames = init();
    for (i, (lang, ext, text, name, _)) in cases.iter().enumerate() {
        let uri = format!("file:///local{i}.{ext}");
        let at = text.rfind(name).unwrap();
        let pos = position(text, at + 2);
        let id = 10 + i as u32 * 4;
        frames.push(open(&uri, lang, text));
        frames.push(ask(&uri, id, "completion", &pos));
        frames.push(ask(&uri, id + 1, "hover", &pos));
        frames.push(ask(&uri, id + 2, "definition", &pos));
        frames.push(ask(&uri, id + 3, "prepareRename", &pos));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (lang, _, text, name, expected)) in cases.iter().enumerate() {
        let id = 10 + i as u32 * 4;
        let result = &response(&replies, id)["result"];
        let hover = &response(&replies, id + 1)["result"];
        let completion = has_catalog(result);
        let standard_hover = hover["contents"]["value"]
            .as_str()
            .unwrap_or("")
            .contains("standard library candidate");
        assert_eq!(completion, *expected, "{i} {lang} {text}: {result}");
        assert_eq!(standard_hover, *expected, "{i} {lang} {text}: {hover}");
        if *expected {
            let item = result["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|it| it["label"] == *name)
                .unwrap();
            assert!(item_has_catalog(item));
            let at = text.rfind(name).unwrap();
            assert_eq!(
                hover["range"],
                json!({"start":position(text,at),"end":position(text,at+name.len())})
            );
            assert_eq!(
                item["textEdit"]["range"],
                json!({"start":position(text,at),"end":position(text,at+2)})
            );
            assert!(response(&replies, id + 2)["result"]
                .as_array()
                .is_none_or(|a| a.is_empty()));
            assert!(response(&replies, id + 3)["result"].is_null());
        }
    }
}

#[test]
fn simple_arrays_and_kotlin_val_hints_are_proven() {
    let cases = [
        ("javascript", "js", "const r = obj.return[1].map(n => n);", "map", false),
        ("javascript", "js", "const r = obj.return([1]).map(n => n);", "map", false),
        ("javascript", "js", "const r = obj?.return([1]).map(n => n);", "map", false),
        ("javascript", "js", "[].map(x => x)", "map", true),
        ("javascript", "js", "const r = [1,2].map(n => n*2);", "map", true),
        ("typescript", "ts", "const r = ([1,'a',true,false,null]).join(',');", "join", true),
        ("typescript", "tsx", "function f(){ return [1,].filter(n => n > 0); }", "filter", true),
        ("javascript", "js", "const r = [0,2.5,false].some(Boolean);", "some", true),
        ("javascript", "js", "const n = [1, /* comment */ 2].length;", "length", true),
        ("javascript", "js", "const r = [\"🦀abc\"].map(s => s);", "map", true),
        ("javascript", "js", "const r = ([]).concat([]);", "concat", true),
        ("typescript", "ts", "const r = (() => [1,2].reduce((a,b) => a+b,0))();", "reduce", true),
        ("javascript", "js", "const r = obj[0].map(n => n);", "map", false),
        ("javascript", "js", "const r = obj[1,2].map(n => n);", "map", false),
        ("javascript", "js", "const r = obj?.[1].map(n => n);", "map", false),
        ("javascript", "js", "const r = factory([1]).map(n => n);", "map", false),
        ("javascript", "js", "const r = ([1][0]).map(n => n);", "map", false),
        ("javascript", "js", "const r = [...xs].map(n => n);", "map", false),
        ("javascript", "js", "const r = [1,,2].map(n => n);", "map", false),
        ("javascript", "js", "const r = [,].map(n => n);", "map", false),
        ("javascript", "js", "const r = [x].map(n => n);", "map", false),
        ("javascript", "js", "const r = [[1]].map(n => n);", "map", false),
        ("javascript", "js", "const r = [{a:1}].map(n => n);", "map", false),
        ("javascript", "js", "const r = [`hello`].map(n => n);", "map", false),
        ("javascript", "js", "const r = [f()].map(n => n);", "map", false),
        ("javascript", "js", "const r = [/abc/].map(n => n);", "map", false),
        ("javascript", "js", "const r = [1e2].map(n => n);", "map", false),
        ("javascript", "js", "const r = obj\n[1].map(n => n);", "map", false),
        ("typescript", "ts", "const r = ([1] as const).map(n => n);", "map", false),
        ("typescript", "ts", "const r = ([1], [2]).map(n => n);", "map", false),
        ("javascript", "js", "function f(){const xs=[1,2]; return xs.map(x => x); }", "map", false),
        ("javascript", "js", "class Array { map(){} } const own=new Array(); own.map();", "map", false),
        ("javascript", "js", "const r = [1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1].map(n => n);", "map", false),
        ("kotlin", "kt", "fun f(): String { val s=\"abc\"; return s.uppercase() }", "uppercase", true),
        ("kotlin", "kt", "fun f(): String {\n val s=\"abc\"\n return s.uppercase()\n}", "uppercase", true),
        ("kotlin", "kt", "fun f(): Int { val s=\"🦀abc\"; return s.length }", "length", true),
        ("kotlin", "kt", "fun f(): String { var s=\"abc\"; return s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "fun f(): String { val s: String=\"abc\"; return s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "class String; fun f() { val s=\"abc\"; s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "import kotlin.collections.*\nfun f() { val s=\"abc\"; s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "fun f(x: String) { val s=\"$x\"; s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "fun f() { val s=\"a\\n\"; s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "fun f() { val s=\"a\" + \"b\"; s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "fun f() { val s by lazy { \"abc\" }; s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "fun f(s: String) { s.uppercase() }", "uppercase", false),
        ("kotlin", "kt", "class C { val s=\"abc\"; fun f() { s.uppercase() } }", "uppercase", false),
        ("kotlin", "kt", "fun f() { val s=\"abc\"; run { val s=1; s.uppercase() } }", "uppercase", false),
        ("kotlin", "kt", "fun f() { val s=\"abc\"\n s.uppercase() }", "uppercase", false),

    ];
    let mut frames = init();
    for (i, (lang, ext, text, name, _)) in cases.iter().enumerate() {
        let uri = format!("file:///stage6case{i}.{ext}");
        let at = text.rfind(name).unwrap();
        let pos = position(text, at + 2);
        let id = 10 + i as u32 * 5;
        frames.push(open(&uri, lang, text));
        frames.push(ask(&uri, id, "completion", &pos));
        frames.push(ask(&uri, id + 1, "hover", &pos));
        frames.push(ask(&uri, id + 2, "definition", &pos));
        frames.push(ask(&uri, id + 3, "prepareRename", &pos));
        frames.push(ask(&uri, id + 4, "completion", &position(text, at)));
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (i, (lang, _, text, name, expected)) in cases.iter().enumerate() {
        let id = 10 + i as u32 * 5;
        let result = &response(&replies, id)["result"];
        let hover = &response(&replies, id + 1)["result"];
        let owner = if *lang == "kotlin" { "String" } else { "Array" };
        let detail = format!("{owner} · standard library candidate");
        let candidate = |v: &Value| {
            v["items"]
                .as_array()
                .is_some_and(|items| items.iter().any(|it| it["detail"] == detail))
        };
        let completion = candidate(result);
        let standard_hover = hover["contents"]["value"]
            .as_str()
            .unwrap_or("")
            .contains(&format!("**{owner}.{name}** (standard library candidate)"));
        assert_eq!(completion, *expected, "{i} {lang} {text}: {result}");
        assert_eq!(standard_hover, *expected, "{i} {lang} {text}: {hover}");
        assert_eq!(
            candidate(&response(&replies, id + 4)["result"]),
            *expected,
            "empty query {i} {text}"
        );
        if *expected {
            let item = result["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|it| it["label"] == *name)
                .unwrap();
            assert_eq!(item["detail"], detail);
            let at = text.rfind(name).unwrap();
            assert_eq!(
                hover["range"],
                json!({"start":position(text,at),"end":position(text,at+name.len())})
            );
            assert_eq!(
                item["textEdit"]["range"],
                json!({"start":position(text,at),"end":position(text,at+2)})
            );
            assert!(response(&replies, id + 2)["result"]
                .as_array()
                .is_none_or(|a| a.is_empty()));
            assert!(response(&replies, id + 3)["result"].is_null());
        }
    }
}

#[test]
fn array_catalog_byte_cap_and_document_changes() {
    let uri = "file:///array-update.js";
    let initial = "const r = [1,2].map(n => n);";
    let indexed = "const r = obj[1].map(n => n);";
    let too_long = format!("const r = ['{}'].map(n => n);", "a".repeat(4100));
    let mut frames = init();
    frames.push(open(uri, "javascript", initial));
    for (id, code) in [(10, initial), (20, indexed), (30, too_long.as_str())] {
        if id != 10 {
            frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":id},"contentChanges":[{"text":code}]}}));
        }
        let at = code.rfind("map").unwrap() + 2;
        frames.push(ask(uri, id, "completion", &position(code, at)));
        frames.push(ask(uri, id + 1, "hover", &position(code, at)));
    }
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(ask(
        uri,
        40,
        "completion",
        &position(too_long.as_str(), too_long.rfind("map").unwrap() + 2),
    ));
    finish(&mut frames);
    let replies = exchange(frames);
    assert!(has_catalog(&response(&replies, 10)["result"]));
    assert!(response(&replies, 11)["result"]["contents"]["value"]
        .as_str()
        .unwrap_or("")
        .contains("Array.map"));
    for id in [20, 30, 40] {
        assert!(!has_catalog(&response(&replies, id)["result"]));
    }
    for id in [21, 31] {
        assert!(!response(&replies, id)["result"]["contents"]["value"]
            .as_str()
            .unwrap_or("")
            .contains("Array.map"));
    }
}
