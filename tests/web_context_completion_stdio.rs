//! Web-language maturity regressions through the public stdio protocol.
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
fn html_context_separates_tags_attributes_and_text() {
    for (marked, yes, no) in [
        ("<inp§>", "input", "inert"),
        ("<input auto§>", "autocomplete", "audio"),
        ("<area al§>", "alt", "article"),
        ("<video post§>", "poster", "popover"),
        ("<th sco§>", "scope", "script"),
        ("<button commandf§>", "commandfor", "content"),
        ("<img sr§>", "srcset", "script"),
        ("<div aria-describ§>", "aria-describedby", "src"),
        ("<DIV CLA§>", "class", "col"),
        ("<input §>", "type", "article"),
        ("<input § type=text>", "autocomplete", "type"),
        ("<§", "input", "class"),
        ("<p>🌱</p><input auto§>", "autofocus", "audio"),
    ] {
        let r = probe("html", marked, false);
        let l = labels(&r);
        assert!(l.contains(&yes), "{marked}: {l:?}");
        assert!(!l.contains(&no), "{marked}: {l:?}");
    }
    for marked in [
        "<div sr§>",
        "<a al§>",
        "<audio post§>",
        "<td sco§>",
        "<div formact§>",
        "<input type='auto§'>",
        "<input type=auto§>",
        "<input type = §>",
        "<p>autof§</p>",
        "<!-- <input auto§> -->",
        "<textarea><input auto§></textarea>",
        "<custom-thing argu§>",
        "<input type=text type§>",
        "<input type§ type=text>",
        "<input {{auto§}}>",
        "</inp§>",
        "<input cla§ss>",
    ] {
        assert!(labels(&probe("html", marked, false)).is_empty(), "{marked}");
    }
    // Nonclassic script data must not produce HTML attribute candidates.
    let r = probe(
        "html",
        "<script type='application/json'>\"<input auto§>\"</script>",
        false,
    );
    assert!(!labels(&r).contains(&"autofocus"));
    let r = probe("html", "<p>🌱</p><input clas§s>", true);
    let item = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "class")
        .unwrap();
    let start = "<p>🌱</p><input ".encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+4}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+5}},
            "newText":"class"
        })
    );
    let r = probe("html", "<script>const value=1; val§</script>", false);
    assert!(labels(&r).contains(&"value"));
}

#[test]
fn json_context_completes_common_literals_in_value_slots_only() {
    for (lang, marked, expected) in [
        ("json", "{\"on\":tr§}", vec!["true"]),
        ("json", "[fa§]", vec!["false"]),
        ("json", "{\"on\": § }", vec!["true", "false", "null"]),
        ("json", "{\"done\": true, \"next\": nu§}", vec!["null"]),
        ("json", "§", vec!["true", "false", "null"]),
        (
            "json",
            "{\"a\":[1,2],\"b\": { \"enabled\":fa§ }}",
            vec!["false"],
        ),
        ("jsonc", "{/* ordinary */ \"on\":tr§,}", vec!["true"]),
        ("json5", "{a: -.5, b:nu§}", vec!["null"]),
        ("json", "{\"🌱\":fa§}", vec!["false"]),
    ] {
        let r = probe(lang, marked, false);
        let mut actual = labels(&r);
        actual.sort_unstable();
        let mut expected = expected;
        expected.sort_unstable();
        assert_eq!(actual, expected, "{marked}");
    }
    for marked in [
        "{\"tr§\":1}",
        "{\"s\":\"tr§\"}",
        "// tr§",
        "{/* tr§ */ \"x\":0}",
        "[1 tr§]",
        "{\"x\":1, tr§}",
        "{\"x\":tr§ue}",
        "{a: undefined, b:tr§}",
        "{a: 01, b:tr§}",
        "[true§ false]",
        "{a:, b:tr§}",
        "{a: unknown§}",
    ] {
        assert!(labels(&probe("json", marked, false)).is_empty(), "{marked}");
    }
    let r = probe("json", "{\"🌱\":tr§ue}", true);
    let item = &r["items"][0];
    assert_eq!(item["label"], "true");
    let start = "{\"🌱\":".encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+2}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+4}},
            "newText":"true"
        })
    );
}
