//! Static HTML IDREF completion regressions through the public stdio protocol.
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
fn exact_quoted_idref_completion_only_uses_unique_static_document_ids() {
    for (marked, expected) in [
        ("<div id='panel'></div><button aria-controls='pan§'>", vec!["panel"]),
        ("<div id='panel'></div><a href='#pan§'>", vec!["panel"]),
        ("<a href='#hea§'>Jump</a><h2 id='heading'>H</h2>", vec!["heading"]),
        ("<map name='m'><area href='#pan§' alt='Panel'></map><div id='panel'></div>", vec!["panel"]),
        ("<p id='項目'></p><a href='#項§'>", vec!["項目"]),
        ("<a href='#pan§'><div id='panel'></div><div id='pan%20el'></div>", vec!["panel"]),
        ("<style>#panel{}</style><script>const panel=1;</script><input aria-controls='pan§'><div id='panel'>", vec!["panel"]),
        ("<button aria-controls='pan§'></button><div id='panel'></div>", vec!["panel"]),
        ("<h2 id='heading'></h2><p id='header'></p><input aria-labelledby='heading he§'>", vec!["header"]),
        ("<h2 id='heading'></h2><p id='header'></p><input aria-describedby='he§  heading'>", vec!["header"]),
        ("<input aria-activedescendant='項§'><div id='項目'></div>", vec!["項目"]),
        ("<p id='error-text'></p><input aria-errormessage='err§'>", vec!["error-text"]),
        ("<p id='details-panel'></p><input aria-details='det§'>", vec!["details-panel"]),
        ("<div id='child-panel'></div><input aria-owns='chil§'>", vec!["child-panel"]),
        ("<div id='next-panel'></div><input aria-flowto='next§'>", vec!["next-panel"]),
        ("<button commandfor='con§' command='show-modal'>Open</button><dialog id='confirm'></dialog>", vec!["confirm"]),
        ("<div id='panel'></div><button ARIA-CONTROLS=\"pan§\">", vec!["panel"]),
        ("<div id='Panel'></div><div id='panel'></div><input aria-controls='pan§'>", vec!["panel"]),
        ("<div id='panel'></div><div id='panel'></div><div id='panorama'></div><input aria-controls='pan§'>", vec!["panorama"]),
    ] {
        let reply=probe("html",marked,false);
        let mut actual=labels(&reply);
        actual.sort_unstable();
        let mut expected=expected;
        expected.sort_unstable();
        assert_eq!(actual,expected,"{marked}");
        for item in reply["items"].as_array().unwrap() {
            assert_eq!(item["kind"],18);
            assert_eq!(item["detail"],"Static HTML ID in this document");
        }
    }
    for marked in [
        "<div id='panel'></div><div id='panel'></div><input aria-controls='pan§'>",
        "<style>#panel{}</style><script>const panel=1;</script><input aria-controls='pan§'>",
        "<div id='Panel'></div><input aria-controls='pan§'>",
        "<div id='&#x70;anel'></div><div id='panel'></div><input aria-controls='pan§'>",
        "<template><div id='panel'></div></template><input aria-controls='pan§'>",
        "<div id='panel'></div><template><input aria-controls='pan§'></template>",
        "<div id='pan{{name}}'></div><input aria-controls='pan§'>",
        "<div id='panel'></div><input aria-controls='pa{{name}}§'>",
        "<div id='panel'></div><input aria-controls='pa&amp;§'>",
        "<div id=\"pa'nel\"></div><input aria-controls='pa§'>",
        "<div id='pa nel'></div><input aria-controls='pa§'>",
        "<div id='panel'></div><input data-target='pan§'>",
        "<div id='panel'></div><div commandfor='pan§'></div>",
        "<div id='panel'></div><label for='pan§'>",
        "<div id='panel'></div><input list='pan§'>",
        "<div id='panel'></div><button form='pan§'>",
        "<div id='panel'></div><button popovertarget='pan§'>",
        "<div id='panel'></div><a href='other.html#pan§'>",
        "<div id='panel'></div><a href='?mode=1#pan§'>",
        "<div id='panel'></div><a href='#%70an§'>",
        "<div id='panel'></div><a href='#pan§:~:text=hello'>",
        "<div id='panel'></div><div href='#pan§'>",
        "<template><div id='panel'></div></template><a href='#pan§'>",
        "<div id='panel'></div><template><a href='#pan§'></a></template>",
        "<base href='other.html'><div id='panel'></div><a href='#pan§'>",
        "<div id='panel'></div><div id='panel'></div><a href='#pan§'>",
        "<div id='pan%20el'></div><a href='#pan§'>",
        "<div id='panel'></div><a href='#§'>",
        "<div id='panel'></div><a href='#pan§' href='#other'>",
        "<div id='panel'></div><a href=#pan§>",
        "<div id='panel'></div><a href='#pa§nel'>",
        "<base href='https://example.com/'><div id='panel'></div><input aria-controls='pan§'>",
        "<div id='panel'></div><input aria-controls=pan§>",
        "<div id='panel'></div><input aria-controls='pan§",
        "<div id='panel'></div><input aria-controls='pan§'",
        "<div id='panel'></div><input aria-controls='§'>",
        "<div id='panel'></div><input aria-activedescendant='other pan§'>",
        "<div id='panel'></div><input aria-controls='pan§ panel'>",
        "<div id='panel'></div><input aria-controls='panel pan§'>",
        "<div id='panel'></div><input aria-controls='other' aria-controls='pan§'>",
        "<!-- <div id='panel'></div> --><input aria-controls='pan§'>",
        "<textarea><div id='panel'></div></textarea><input aria-controls='pan§'>",
        "<div id='panel'></div><p>aria-controls='pan§'</p>",
        "<div id='panel'></div><input aria-controls='pa§nel'>",
    ] {
        let r = probe("html", marked, false);
        assert!(labels(&r).is_empty(), "{marked}: {r:?}");
    }
    let too_many_words = format!(
        "<div id='panel'></div><input aria-controls='pan§ {}'>",
        (0..128)
            .map(|i| format!("other{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    assert!(labels(&probe("html", &too_many_words, false)).is_empty());
    let oversized = format!(
        "{}<div id='panel'></div><input aria-controls='pan§'>",
        " ".repeat(256 * 1024)
    );
    assert!(labels(&probe("html", &oversized, false)).is_empty());
}

#[test]
fn exact_idref_edit_preserves_quotes_other_words_and_utf16_suffix_negotiation() {
    let marked = "<p>🌱</p><div id='panel'></div><input aria-controls='other pa§nel next'>";
    let r = probe("html", marked, true);
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    let start = "<p>🌱</p><div id='panel'></div><input aria-controls='other "
        .encode_utf16()
        .count();
    assert_eq!(item["label"], "panel");
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+2}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+5}},
            "newText":"panel"
        })
    );
    let r = probe(
        "html",
        "<p>🌱</p><div id='panel'></div><a href='#pa§nel'>",
        true,
    );
    let start = "<p>🌱</p><div id='panel'></div><a href='#"
        .encode_utf16()
        .count();
    assert_eq!(r["items"][0]["label"], "panel");
    assert_eq!(
        r["items"][0]["textEdit"],
        json!({
            "insert":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+2}},
            "replace":{"start":{"line":0,"character":start},"end":{"line":0,"character":start+5}},
            "newText":"panel"
        })
    );
    let r = probe(
        "html",
        "<div id='panel'></div>\n<input aria-controls='pa§'>",
        false,
    );
    let start = "<input aria-controls='".len();
    assert_eq!(
        r["items"][0]["textEdit"],
        json!({
            "range":{"start":{"line":1,"character":start},"end":{"line":1,"character":start+2}},
            "newText":"panel"
        })
    );
}
