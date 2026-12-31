//! Go standard catalogue coverage through the real public stdio entry.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn exchange(messages: Vec<Value>) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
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
    let mut replies = vec![];
    while !bytes.is_empty() {
        let mut length = None;
        loop {
            let mut line = String::new();
            assert_ne!(bytes.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        replies.push(v);
    }
    replies
}
fn uri(file: &str) -> String {
    let root = if cfg!(windows) {
        "file:///C:/rx-go-catalog"
    } else {
        "file:///rx-go-catalog"
    };
    format!("{root}/{file}.go")
}
fn open(uri: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":"go","version":1,"text":text}}})
}
fn request(id: usize, method: &str, uri: &str, line: usize, column: usize) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":{
        "textDocument":{"uri":uri},"position":{"line":line,"character":column}}})
}
fn close(uri: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}})
}
#[test]
fn standard_packages_require_exact_import_binding() {
    let cases = [
        ("direct", "package p\nimport \"strings\"\nfunc f(){ _=strings.ToUp }", "ToUpper", true),
        ("alias", "package p\nimport str \"strings\"\nfunc f(){ _=str.ToUp }", "ToUpper", true),
        ("group", "package p\nimport (\n st \"strings\"\n \"fmt\"\n)\nfunc f(){ _=st.ToUp }", "ToUpper", true),
        ("raw", "package p\nimport \u{60}strings\u{60}\nfunc f(){ _=strings.ToUp }", "ToUpper", true),
        ("json", "package p\nimport j \"encoding/json\"\nfunc f(){ _=j.Mar }", "Marshal", true),
        ("fmt", "package p\nimport \"fmt\"\nfunc f(){ _=fmt.Pr }", "Println", true),
        ("unbound", "package p\nfunc f(){ _=strings.ToUp }", "ToUpper", false),
        ("shadow", "package p\nimport \"strings\"\nfunc f(){ strings:=1; _=strings.ToUp }", "ToUpper", false),
        ("parameter", "package p\nimport \"strings\"\nfunc f(strings int){ _=strings.ToUp }", "ToUpper", false),
        ("custom", "package p\nimport \"example.com/strings\"\nfunc f(){ _=strings.ToUp }", "ToUpper", false),
        ("duplicate", "package p\nimport \"strings\"\nimport strings \"example.com/strings\"\nfunc f(){ _=strings.ToUp }", "ToUpper", false),
        ("dot", "package p\nimport . \"strings\"\nfunc f(){ _=strings.ToUp }", "ToUpper", false),
        ("chain", "package p\nimport \"strings\"\nfunc f(){ _=x.strings.ToUp }", "ToUpper", false),
        ("blank", "package p\nimport _ \"strings\"\nfunc f(){ _=strings.ToUp }", "ToUpper", false),
    ];
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ];
    for (n, (file, text, _, _)) in cases.iter().enumerate() {
        let uri = uri(file);
        let line = text.lines().count() - 1;
        let col = text.lines().last().unwrap().rfind(" }").unwrap();
        frames.extend([
            open(&uri, text),
            request(n + 10, "textDocument/completion", &uri, line, col),
            close(&uri),
        ]);
    }
    let h = uri("hover");
    let text = "package p\nimport \"strings\"\nfunc f(){ _=strings.ToUpper(\"x\") }";
    frames.extend([
        open(&h, text),
        request(50, "textDocument/hover", &h, 2, 22),
        request(51, "textDocument/definition", &h, 2, 22),
        close(&h),
        request(52, "textDocument/hover", &h, 2, 22),
    ]);
    let u = uri("unicode");
    let unicode = r#"package p
import "strings"
func f(){ _="🌱日本"; _=strings.ToUpper("x") }"#;
    let prefix = unicode
        .lines()
        .last()
        .unwrap()
        .split_once("ToUpper")
        .unwrap()
        .0;
    let start = prefix.encode_utf16().count();
    frames.extend([
        open(&u, unicode),
        request(53, "textDocument/completion", &u, 2, start + 4),
        request(54, "textDocument/hover", &u, 2, start + 2),
        close(&u),
    ]);
    let local = uri("strings/member");
    let using = uri("use-local");
    frames.extend([
        open(
            &local,
            "package strings\nfunc ToUpper(x string) string {return x}",
        ),
        open(&using, text),
        request(55, "textDocument/hover", &using, 2, 22),
        close(&using),
        close(&local),
    ]);
    frames.extend([
        json!({"jsonrpc":"2.0","id":99,"method":"shutdown","params":null}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let replies = exchange(frames);
    let result = |id: usize| &replies.iter().find(|m| m["id"] == id).expect("reply")["result"];
    for (n, (file, _, want, ok)) in cases.iter().enumerate() {
        let response = result(n + 10);
        let items = response["items"]
            .as_array()
            .or_else(|| response.as_array())
            .expect("completion items");
        let candidate = items.iter().find(|v| {
            v["label"] == *want
                && v["labelDetails"]["description"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("Go standard:"))
        });
        assert_eq!(candidate.is_some(), *ok, "{file}: {response}");
        if let Some(v) = candidate {
            assert_eq!(v["textEdit"]["newText"], *want);
            assert_eq!(v["kind"], 3);
        }
    }
    assert!(result(50)["contents"]["value"]
        .as_str()
        .unwrap()
        .contains("func ToUpper"));
    assert!(result(51).is_null() || result(51).as_array().is_some_and(Vec::is_empty));
    assert!(result(52).is_null());
    let candidate = result(53)["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["label"] == "ToUpper")
        .unwrap();
    assert_eq!(
        candidate["textEdit"]["range"],
        json!({"start":{"line":2,"character":start},"end":{"line":2,"character":start+4}})
    );
    assert_eq!(
        result(54)["range"],
        json!({"start":{"line":2,"character":start},"end":{"line":2,"character":start+7}})
    );
    assert!(
        !result(55)["contents"]["value"]
            .as_str()
            .unwrap_or("")
            .contains("curated API"),
        "{}",
        result(55)
    );
    assert!(
        result(55)["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("func ToUpper")),
        "{}",
        result(55)
    );
    assert!(result(99).is_null());
}

#[test]
fn standard_signature_help_uses_exact_argument_and_client_label_form() {
    let tests = [
        ("contains-first", "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(|) }", Some(("Contains",0))),
        ("contains-second", "package p\nimport st \"strings\"\nfunc f(){ _=st.Contains(\"a\", |) }", Some(("Contains",1))),
        ("not-variadic", "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(\"a\", \"b\", |) }", None),
        ("printf-many", "package p\nimport \"fmt\"\nfunc f(){ fmt.Printf(\"%d\", 1, 2, |) }", Some(("Printf",1))),
        ("println-first", "package p\nimport \"fmt\"\nfunc f(){ fmt.Println(|) }", Some(("Println",0))),
        ("println-many", "package p\nimport \"fmt\"\nfunc f(){ fmt.Println(1,2,3,|) }", Some(("Println",0))),
        ("inner", "package p\nimport \"fmt\"\nimport \"strings\"\nfunc f(){ fmt.Printf(\"%d\", strings.Index(\"a\", |)) }", Some(("Index",1))),
        ("outer", "package p\nimport \"fmt\"\nimport \"strings\"\nfunc f(){ fmt.Printf(\"%d\", strings.Index(\"a\",\"b\"), |) }", Some(("Printf",1))),
        ("slice", "package p\nimport \"sort\"\nfunc f(){ sort.Slice([]int{1,2}, |) }", Some(("Slice",1))),
        ("incomplete", "package p\nimport \"fmt\"\nfunc f(){ fmt.Printf(\"%d\", |", Some(("Printf",1))),
        ("unknown-inner", "package p\nimport \"fmt\"\nfunc f(){ fmt.Printf(\"x\", unknown(|)) }", None),
        ("nested-bracket", "package p\nimport \"fmt\"\nfunc f(){ fmt.Printf(\"x\", []int{1, |}) }", None),
        ("closed", "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(\"a\",\"b\")| }", None),
        ("shadow", "package p\nimport \"strings\"\nfunc f(){ strings:=1; _=strings.Contains(|) }", None),
        ("custom", "package p\nimport \"example.com/strings\"\nfunc f(){ _=strings.Contains(|) }", None),
        ("unbound", "package p\nfunc f(){ _=strings.Contains(|) }", None),
        ("emoji", "package p\nimport \"strings\"\nfunc f(){ _=\"🌱日本\"; _=strings.Contains(\"x\", |) }", Some(("Contains",1))),
    ];
    for offsets in [false, true] {
        let mut frames = vec![
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{
                "textDocument":{"signatureHelp":{"signatureInformation":{"parameterInformation":{"labelOffsetSupport":offsets}}}}}}}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        ];
        for (n, (name, text, _)) in tests.iter().enumerate() {
            let uri = uri(name);
            let (prefix, suffix) = text.split_once('|').unwrap();
            let source = format!("{prefix}{suffix}");
            let line = prefix.lines().count() - 1;
            let col = prefix.lines().last().unwrap().encode_utf16().count();
            frames.extend([
                open(&uri, &source),
                request(n + 10, "textDocument/signatureHelp", &uri, line, col),
                close(&uri),
            ]);
        }
        let local = uri("strings/own");
        let use_local = uri("using");
        let source = "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(1, ) }";
        frames.extend([
            open(
                &local,
                "package strings\nfunc Contains(a int, own bool) bool { return own }",
            ),
            open(&use_local, source),
            request(
                60,
                "textDocument/signatureHelp",
                &use_local,
                2,
                source.lines().last().unwrap().find(", )").unwrap() + 2,
            ),
            close(&use_local),
            close(&local),
        ]);
        let invalid = uri("invalid");
        let source = "package p\nimport \"strings\"\nfunc f(){ _=\"🌱\"; _=strings.Contains( ) }";
        let split = source
            .lines()
            .last()
            .unwrap()
            .split_once('🌱')
            .unwrap()
            .0
            .encode_utf16()
            .count()
            + 1;
        frames.extend([
            open(&invalid, source),
            request(61, "textDocument/signatureHelp", &invalid, 2, split),
            close(&invalid),
        ]);
        frames.extend([
            json!({"jsonrpc":"2.0","id":99,"method":"shutdown","params":null}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ]);
        let replies = exchange(frames);
        let result = |id: usize| &replies.iter().find(|m| m["id"] == id).expect("reply")["result"];
        for (n, (name, _, want)) in tests.iter().enumerate() {
            let value = result(n + 10);
            if let Some((function, active)) = want {
                let sig = &value["signatures"][0];
                assert!(
                    sig["label"]
                        .as_str()
                        .unwrap_or("")
                        .starts_with(&format!("func {function}(")),
                    "{name}: {value}"
                );
                assert_eq!(value["activeSignature"], 0, "{name}: {value}");
                assert_eq!(value["activeParameter"], *active, "{name}: {value}");
                let param = &sig["parameters"][*active]["label"];
                let label = sig["label"].as_str().unwrap();
                if offsets {
                    let bounds = param.as_array().expect("offset supported");
                    let start = bounds[0].as_u64().unwrap() as usize;
                    let end = bounds[1].as_u64().unwrap() as usize;
                    let text = &label[start..end];
                    assert!(!text.is_empty());
                    if *function == "Contains" && *active == 1 {
                        assert_eq!(text, "substr string");
                    }
                    if *function == "Slice" && *active == 1 {
                        assert_eq!(text, "less func(i, j int) bool");
                    }
                } else {
                    let label_part = param.as_str().expect("legacy label");
                    assert!(label.contains(label_part));
                    if *function == "Contains" && *active == 0 {
                        assert_eq!(label_part, "s");
                    }
                    if *function == "Slice" && *active == 1 {
                        assert_eq!(label_part, "less func(i, j int) bool");
                    }
                }
            } else {
                assert!(value.is_null(), "{name}: {value}");
            }
        }
        let local_signature = &result(60)["signatures"][0]["label"];
        assert!(
            local_signature.as_str().unwrap_or("").contains("own bool"),
            "{}",
            result(60)
        );
        assert_eq!(
            replies.iter().find(|m| m["id"] == 61).unwrap()["error"]["code"],
            -32602
        );
        assert!(result(99).is_null());
    }
}

#[test]
fn complex_short_binding_shadows_standard_package_at_each_entry_point() {
    let range = "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(\"a\",\"b\"); for _, strings := range []struct{Contains func(int) bool}{{Contains: func(n int)bool{return n>0}}} { _=strings.Contains(1) }; _=strings.Contains(\"a\",\"b\") }";
    let conditional = "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(\"a\",\"b\"); if strings := struct{Contains func(int)bool}{Contains: func(n int)bool{return n>0}}; strings.Contains(1) { _=strings.Contains(1) }; _=strings.Contains(\"a\",\"b\") }";
    let plain = "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(\"a\",\"b\"); {strings:=1; _=strings.Contains(1)}; _=strings.Contains(\"a\",\"b\") }";
    // A control header not independently verified must still decline when
    // parser scopes have recovered to a file-level import.
    let uncertain = "package p\nimport \"strings\"\nfunc f(){ _=strings.Contains(\"a\",\"b\"); if strings:=1; strings>0 { _=strings.Contains(1) }; _=strings.Contains(\"a\",\"b\") }";
    let cases = [
        ("range-shadow", range, vec![true, false, true]),
        ("if-shadow", conditional, vec![true, false, false, true]),
        ("plain-shadow", plain, vec![true, false, true]),
        ("uncertain-shadow", uncertain, vec![true, false, false]),
    ];
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ];
    let mut expect = vec![];
    let mut id = 10;
    for (name, source, wants) in cases {
        let uri = uri(name);
        frames.push(open(&uri, source));
        let line = source.lines().last().unwrap();
        let occurrences: Vec<_> = line
            .match_indices("strings.Contains(")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(occurrences.len(), wants.len());
        for (i, want) in occurrences.into_iter().zip(wants) {
            let member = i + "strings.".len();
            frames.extend([
                request(id, "textDocument/completion", &uri, 2, member + 4),
                request(id + 1, "textDocument/hover", &uri, 2, member + 3),
                request(
                    id + 2,
                    "textDocument/signatureHelp",
                    &uri,
                    2,
                    member + "Contains(".len(),
                ),
            ]);
            expect.push((name, id, want));
            id += 3;
        }
        frames.push(close(&uri));
    }
    frames.extend([
        json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let replies = exchange(frames);
    let result = |id: usize| &replies.iter().find(|m| m["id"] == id).expect("reply")["result"];
    for (name, id, want) in expect {
        let completion = result(id);
        let items = completion["items"]
            .as_array()
            .or_else(|| completion.as_array())
            .expect("items");
        let standard_completion = items.iter().any(|v| {
            v["label"] == "Contains"
                && v["labelDetails"]["description"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("Go standard:"))
        });
        let hover = result(id + 1);
        let standard_hover = hover["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("curated API"));
        let signature = result(id + 2);
        let standard_signature =
            signature["signatures"][0]["label"] == "func Contains(s, substr string) bool";
        assert_eq!(
            (standard_completion, standard_hover, standard_signature),
            (want, want, want),
            "{name} at id {id}: {completion} {hover} {signature}"
        );
    }
}
