//! Read-only same-document JSON Schema definition witness, public stdio.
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
const URI: &str = "file:///C:/rx-lsp-schema-fixture.json";
#[cfg(not(windows))]
const URI: &str = "file:///rx-lsp-schema-fixture.json";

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

fn init() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}
fn marked(s: &str) -> (String, Value) {
    let lo = s.find('§').unwrap();
    let s = s.replace('§', "");
    let p = position(&s, lo);
    (s, p)
}
fn open(uri: &str, text: &str, version: i64) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"json","version":version,"text":text}}})
}
fn ask(uri: &str, id: u32, method: &str, pos: Value) -> Value {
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
fn target(uri: &str, text: &str, key: &str) -> Value {
    let start = text.find(&format!("\"{key}\"")).unwrap() + 1;
    json!([{"uri":uri,"range":range(text,start,start+key.len())}])
}
fn absent(got: &Value) -> bool {
    got.is_null() || got.as_array().is_some_and(Vec::is_empty)
}

#[test]
fn exact_schema_literal_pointer_only_navigates_known_schema_locations() {
    for src in [
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"type":"string"}},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":"#/$defs/La§bel","$defs":{"Label":true}}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":false,"Name":{"$ref":"#/$defs/La§bel"}}}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"type":"string"}},"properties":{"name":{"$ref":"#/$defs/La§bel"}}}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"type":"string"}},"patternProperties":{"^name":{"$ref":"#/$defs/La§bel"}}}"##,
        "{
  \"description\": \"🌱 日本語\",
  \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",
  \"$defs\": {\"Label\": {\"type\":\"string\"}},
  \"$ref\": \"#/$defs/La§bel\"
}",
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","description":"😀","$defs":{"Label":{"type":"string"}},"$ref":"#/$defs/La§bel"}"##,
    ] {
        let (text, pos) = marked(src);
        let mut frames = init();
        frames.push(open(URI, &text, 1));
        frames.push(ask(URI, 2, "definition", pos.clone()));
        let mut refs = ask(URI, 3, "references", pos.clone());
        refs["params"]["context"] = json!({"includeDeclaration":true});
        frames.push(refs);
        let mut rename = ask(URI, 4, "rename", pos);
        rename["params"]["newName"] = json!("Renamed");
        frames.push(rename);
        finish(&mut frames);
        let got = exchange(frames);
        assert_eq!(result(&got, 2), &target(URI, &text, "Label"), "{text}");
        assert!(absent(result(&got, 3)), "{text}");
        assert_eq!(response(&got, 4)["error"]["code"], -32803, "{text}");
    }
}

#[test]
fn unknown_dialect_data_nonlocal_and_ambiguous_pointer_decline() {
    for src in [
        r##"{"$defs":{"Label":{"type":"string"}},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://example.org/schema","$defs":{"Label":{"type":"string"}},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"http://json-schema.org/draft-07/schema#","$defs":{"Label":true},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"default":{"$ref":"#/$defs/La§bel"}}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"examples":[{"$ref":"#/$defs/La§bel"}]}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"default":{"$ref":"#/$defs/La§bel"}}}}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"unknown":{"$ref":"#/$defs/La§bel"}}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"other.json#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"https://example.org/x#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"#/$defs/%4ca§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"a/b":true},"$ref":"#/$defs/a~1§b"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"properties":{"x":true}}},"$ref":"#/$defs/Label/properties/§x"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"#La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"#/$defs/Mis§sing"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":123},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true,"Label":false},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true,"L\u0061bel":false},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$defs":{"Label":false},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"#/$defs/La§bel","$ref":"#/$defs/Other"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$id":"https://example.org/schema","$defs":{"Label":true},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"$id":"other.json"}},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"$anchor":"label"}},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":{"$schema":"https://example.org/meta"}},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$dynamicRef":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"Label":true},"$ref":"#/$defs/La§bel",}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{/* comment */"Label":true},"$ref":"#/$defs/La§bel"}"##,
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{Label:true},"$ref":"#/$defs/La§bel"}"##,
    ] {
        let (text, pos) = marked(src);
        let mut frames = init();
        frames.push(open(URI, &text, 1));
        frames.push(ask(URI, 2, "definition", pos));
        finish(&mut frames);
        let got = exchange(frames);
        assert!(absent(result(&got, 2)), "{text}: {got:?}");
    }
}

#[test]
fn exact_live_buffer_version_utf16_and_uri_gates() {
    let (text, pos) = marked(
        r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","description":"😀","$defs":{"Label":true},"$ref":"#/$defs/La§bel"}"##,
    );
    let mut frames = init();
    frames.push(open(URI, &text, 8));
    frames.push(ask(URI, 2, "definition", pos.clone()));
    let invalid = text.find('😀').unwrap();
    let mut bad = position(&text, invalid);
    bad["character"] = json!(bad["character"].as_u64().unwrap() + 1);
    frames.push(ask(URI, 3, "definition", bad));
    let changed = text.replace("\"Label\"", "\"Other\"");
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":URI,"version":9},"contentChanges":[{"text":changed}]}}));
    frames.push(ask(URI, 4, "definition", pos.clone()));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":URI,"version":10},"contentChanges":[{"range":{"start":{"line":999,"character":0},"end":{"line":999,"character":1}},"text":"x"}]}}));
    frames.push(ask(URI, 5, "definition", pos.clone()));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":URI,"version":11},"contentChanges":[{"text":text}]}}));
    frames.push(ask(URI, 6, "definition", pos.clone()));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":URI}}}));
    frames.push(ask(URI, 7, "definition", pos.clone()));
    frames.push(open(URI, &text, 1));
    frames.push(ask(URI, 8, "definition", pos.clone()));
    let wrong = "untitled:json-schema";
    frames.push(open(wrong, &text, 1));
    frames.push(ask(wrong, 9, "definition", pos.clone()));
    let wrong_ext = "file:///rx-lsp-schema-fixture.json5";
    frames.push(open(wrong_ext, &text, 1));
    frames.push(ask(wrong_ext, 10, "definition", pos));
    finish(&mut frames);
    let got = exchange(frames);
    for id in [2, 6, 8] {
        assert_eq!(result(&got, id), &target(URI, &text, "Label"));
    }
    for id in [3, 4, 5, 7, 9, 10] {
        assert!(absent(result(&got, id)), "id{id}: {got:?}");
    }
}
