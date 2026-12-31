//! Web-value and observed-key completion regressions through the public stdio protocol.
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

fn probe(lang: &str, marked: &str, negotiated: bool) -> Value {
    let index = marked.find('§').unwrap();
    let src = marked.replacen('§', "", 1);
    let before = &marked[..index];
    let line = before.bytes().filter(|&c| c == b'\n').count();
    let col = before.rsplit('\n').next().unwrap().encode_utf16().count();
    let uri = "untitled:web-context";
    let mut messages = initialized();
    messages[0]["params"]["capabilities"] = json!({"textDocument":{"completion":{"completionItem":{"insertReplaceSupport":negotiated}}}});
    messages.push(open(uri, lang, &src));
    messages.push(
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/completion",
        "params":{"textDocument":{"uri":uri},"position":{"line":line,"character":col}}}),
    );
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    replies.into_iter().find(|r| r["id"] == 10).unwrap()["result"].clone()
}

fn labels(reply: &Value) -> Vec<&str> {
    reply
        .as_array()
        .or_else(|| reply["items"].as_array())
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect()
}

#[test]
fn css_value_catalog_matches_the_proven_property_only() {
    for (lang, marked, yes, no) in [
        ("css", ".x{display:gr§}", "grid", "green"),
        ("css", ".x{display:inl§}", "inline-grid", "inherit"),
        ("css", ".x{position:sti§}", "sticky", "static"),
        (
            "css",
            ".x{overflow-wrap:any§;}",
            "anywhere",
            "animation-delay",
        ),
        ("css", ".x{word-wrap:break§;}", "break-word", "break-all"),
        ("css", ".x{word-break:keep§;}", "keep-all", "break-word"),
        ("css", ".x{line-break:str§;}", "strict", "stretch"),
        ("css", ".x{hyphens:man§;}", "manual", "margin"),
        ("css", ".x{text-overflow:ell§;}", "ellipsis", "hidden"),
        (
            "css",
            ".x{text-align-last:jus§;}",
            "justify",
            "space-between",
        ),
        (
            "css",
            "@media screen{.x{overflow-wrap:any§}}",
            "anywhere",
            "animation-delay",
        ),
        (
            "html",
            "<style>.x{text-overflow:ell§}</style>",
            "ellipsis",
            "hidden",
        ),
        ("css", ".x{text-align:ce§}", "center", "color"),
        ("css", ".x{visibility: §}", "visible", "grid"),
        ("css", ".x{flex-direction:col§}", "column-reverse", "color"),
        ("css", ".x{color:red;display:fl§;}", "flow-root", "font"),
        ("css", ".x{width:var(--size);display:gr§}", "grid", "gap"),
        ("css", ".x{color:red} .y{display:gr§}", "grid", "gap"),
        ("css", ".x{DISPLAY:GR§}", "grid", "gap"),
        ("html", "<style>.x{display:gr§}</style>", "grid", "gap"),
        ("css", "@media screen{.x{display:gr§}}", "grid", "gap"),
        (
            "css",
            r#"@media screen{.x{background:url("http://example.test/a.png");display:gr§}}"#,
            "grid",
            "gap",
        ),
        (
            "css",
            "@media screen{.x{/* ordinary */ display:gr§}}",
            "grid",
            "gap",
        ),
        (
            "html",
            "<script>// note</script><style>@media screen{.x{display:gr§}}</style>",
            "grid",
            "gap",
        ),
        (
            "css",
            "@media only screen and (min-width:600px){.x{display:gr§}}",
            "grid",
            "gap",
        ),
        (
            "css",
            "@media (orientation:landscape){.x{position:sti§}}",
            "sticky",
            "static",
        ),
        (
            "css",
            "@supports (display:grid){.x{position:sti§}}",
            "sticky",
            "static",
        ),
        (
            "css",
            "@supports not (display:flex){.x{display:gr§}}",
            "grid",
            "gap",
        ),
        (
            "css",
            "@supports (display:grid) and (position:sticky){.x{visibility:hi§}}",
            "hidden",
            "grid",
        ),
        (
            "css",
            "@media screen{@supports (display:grid){.x{display:gr§}}}",
            "grid",
            "gap",
        ),
        (
            "css",
            "@media screen{.a{color:red}.b > .x{display:gr§}}",
            "grid",
            "gap",
        ),
        (
            "css",
            "@media screen{.x{width:var(--size);display:gr§}}",
            "grid",
            "gap",
        ),
        ("css", "@media screen{.x{display:gr§", "grid", "gap"),
        (
            "html",
            "<style>@media screen{.x{display:gr§}}</style>",
            "grid",
            "gap",
        ),
        (
            "css",
            ".x{margin-inline-st§:0}",
            "margin-inline-start",
            "grid",
        ),
    ] {
        let r = probe(lang, marked, false);
        let l = labels(&r);
        assert!(l.contains(&yes), "{marked}: {l:?}");
        assert!(!l.contains(&no), "{marked}: {l:?}");
        if !marked.contains("margin-inline-st") {
            let item = r["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["label"] == yes)
                .unwrap();
            assert_eq!(item["detail"], "CSS property value candidate");
            assert_eq!(item["kind"], 12);
        }
    }
    for marked in [
        ".x{display:'gr§'}",
        ".x{overflow-wrap:'any§'}",
        ".x{text-overflow:ell§ !important}",
        ".x{word-break:keep§ all}",
        ".x{.nested{hyphens:man§}}",
        ".x{display:var(--gr§)}",
        ".x{display: gr§ !important}",
        ".x{display: gr§ block}",
        ".x{display: /* gr§ */}",
        ".x{display:gr§id}",
        "@media screen{.x{display:gr§ block}}",
        "@media screen{.x{display:gr§id}}",
        "@media screen{.x{display:'gr§'}}",
        "@media screen{.x{.nested{display:gr§}}}",
        "@media screen{.x{--nested:{display:gr§}}}",
        "@media screen{.x{display:gr§{}}}",
        "@media screen{@unknown test{.x{display:gr§}}}",
        "@media screen{@keyframes spin{from{display:gr§}}}",
        "@media screen{@font-face{display:gr§}}",
        "@media screen{display:gr§}",
        "@media unknown-type{.x{display:gr§}}",
        "@supports selector(.x){.x{display:gr§}}",
        "@supports (display:var(--x)){.x{display:gr§}}",
        "@media screen and (min-width:600px) or (orientation:landscape){.x{display:gr§}}",
        "@media #{screen}{.x{display:gr§}}",
        "@media screen{.x{color:$color;display:gr§}}",
        "@media screen{.x{ // line comment\n display:gr§}}",
        "// SCSS note\n@media screen{.x{display:gr§}}",
        "$screen:screen;@media screen{.x{display:gr§}}",
        "@media screen{.x{color:'#{color}';display:gr§}}",
        "@media screen{.x:hover{display:gr§}}",
        "@media screen{.x[title]{display:gr§}}",
        "@layer components{.x{display:gr§}}",
        "@media screen{.x{display:gr§}} @mixin plain{}",
        "@media screen{*.x*{display:gr§}}",
        "@media screen{.x{color:var($color);display:gr§}}",
        "@media screen and (min-width:600px) and #{feature}{.x{display:gr§}}",
        "@medi\\61 screen{.x{display:gr§}}",
        ".x{--value:{display:gr§}}",
        ".x{.nested{display:gr§}}",
        ".x{display:gr§{}}",
    ] {
        assert!(labels(&probe("css", marked, false)).is_empty(), "{marked}");
    }
    // Outside a known declaration, existing CSS name completion may
    // continue, but no new property-specific enum candidate is presented.
    for marked in [
        "@supports (display:gr§){}",
        "display:gr§{}",
        "a:not(display:gr§){}",
        ".x{--display:gr§}",
        ".x{unknown:gr§}",
    ] {
        let r = probe("css", marked, false);
        if let Some(items) = r["items"].as_array() {
            assert!(
                items
                    .iter()
                    .all(|x| x["detail"] != "CSS property value candidate"),
                "{marked}"
            );
        }
    }
    for (marked, wanted) in [
        (":root{--main:red}.x{color:var(--m§)}", "--main"),
        (":root{--layout:block}.x{display:var(--lay§)}", "--layout"),
        (
            ":root{--layout:block}@media screen{.x{display:var(--lay§)}}",
            "--layout",
        ),
        ("@keyframes spin{}.x{animation-name:sp§}", "spin"),
    ] {
        let r = probe("css", marked, false);
        let item = r["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == wanted)
            .unwrap_or_else(|| panic!("{marked}: {r:?}"));
        assert_ne!(item["detail"], "CSS property value candidate");
    }
    let r = probe("css", "/*🌱*/ .x{display:gr§id}", true);
    let item = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "grid")
        .unwrap();
    let start = "/*🌱*/ .x{display:".encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+2}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+4}},
            "newText":"grid"
        })
    );
    let r = probe("css", "/*🌱*/ @media screen{.x{display:gr§id}}", true);
    let item = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "grid")
        .unwrap();
    let start = "/*🌱*/ @media screen{.x{display:".encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+2}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+4}},
            "newText":"grid"
        })
    );
}

#[test]
fn json_observed_keys_are_only_from_the_immediate_array_sibling() {
    for (marked, expected) in [
        (r#"[{"name":"A","port":1},{"na§":0}]"#, vec!["name"]),
        (
            r#"{"users":[{"name":"A","port":1},{"§":0,"port":2}]}"#,
            vec!["name"],
        ),
        (
            r#"[{"nested":{"inner":1},"outer":true},{"§":null}]"#,
            vec!["nested", "outer"],
        ),
        (r#"{"users":[{"name":"A"},{"po":2},{"§":0}]}"#, vec!["po"]),
        (r#"[{"名字":1},{"名§":2}]"#, vec!["名字"]),
    ] {
        let r = probe("json", marked, false);
        let mut actual = labels(&r);
        actual.sort_unstable();
        let mut expected = expected;
        expected.sort_unstable();
        assert_eq!(actual, expected, "{marked}");
        for item in r["items"].as_array().unwrap() {
            assert_eq!(
                item["detail"],
                "Observed in preceding array object; not a schema"
            );
            assert_eq!(item["kind"], 10);
        }
    }
    for marked in [
        r#"[{"port":1},{"port":2,"po§":0}]"#,
        r#"[{"name":"A"}, {}, {"na§":0}]"#,
        r#"[{"name":"A"}, 0, {"na§":0}]"#,
        r#"{"a":{"name":"A"},"b":{"na§":0}}"#,
        r#"[{"name":"A"}, {"obj":{"na§":0}}]"#,
        r#"[{"na\u006de":1},{"na§":0}]"#,
        r#"[{"name":1,"name":2},{"na§":0}]"#,
        r#"[{"name":1},{"n":2,"n":3,"na§":0}]"#,
        r#"[{'name':'A'}, {"na§":0}]"#,
        r#"[{"name":1}, /* comment */ {"na§":0}]"#,
        r#"[{"name":1}, {"na§"}]"#,
        r#"[{"name":1}, {"n":"na§"}]"#,
        r#"[{"name":1}, {"na§me":0}]"#,
        r#"[{"name":1}, {"n\u0061§":0}]"#,
    ] {
        assert!(labels(&probe("json", marked, false)).is_empty(), "{marked}");
    }
    let marked = r#"{"🌱":[{"name":1},{"na§me":0}]}"#;
    let r = probe("json", marked, true);
    let item = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "name")
        .unwrap();
    let start = r#"{"🌱":[{"name":1},{""#.encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+2}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+4}},
            "newText":"name"
        })
    );
}
