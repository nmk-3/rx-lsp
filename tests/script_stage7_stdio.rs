//! Script-language direct call diagnostics and variable completion over stdio.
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
    let uri = "file:///stage7-bash.sh";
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
fn python_direct_assignment_and_return_diagnostics_clear_on_edit() {
    for (bad, good, line, prefix) in [
        (
            "def f(a,b):\n    pass\nresult=f([1])\n",
            "def f(a,b):\n    pass\nresult=f([1],2)\n",
            2,
            "result=",
        ),
        (
            "def f(a,b):\n    pass\nresult=((f([1])))\n",
            "def f(a,b):\n    pass\nresult=((f([1],2)))\n",
            2,
            "result=((",
        ),
        (
            "def outer():\n    def f(a,b):\n        pass\n    return (f(1))\n",
            "def outer():\n    def f(a,b):\n        pass\n    return (f(1,2))\n",
            3,
            "    return (",
        ),
        (
            "def outer():\n    def f(a,b):\n        pass\n    return f(1)\n",
            "def outer():\n    def f(a,b):\n        pass\n    return f(1,2)\n",
            3,
            "    return ",
        ),
    ] {
        let uri = "file:///stage7-python.py";
        let mut frames = initialized();
        frames.push(open(uri, "python", bad));
        frames.push(
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":good}]
            }}),
        );
        finish(&mut frames);
        let replies = exchange(&["--stdio"], frames);
        let diagnostics = replies
            .iter()
            .filter(|r| {
                r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri
            })
            .map(|r| r["params"]["diagnostics"].as_array().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(diagnostics.len(), 2, "{bad}: {replies:?}");
        assert_eq!(diagnostics[0].len(), 1, "{bad}: {diagnostics:?}");
        let item = &diagnostics[0][0];
        assert!(item["message"].as_str().unwrap().contains("received 1"));
        let col = prefix.encode_utf16().count();
        assert_eq!(
            item["range"],
            json!({"start":{"line":line,"character":col},"end":{"line":line,"character":col+1}})
        );
        assert!(diagnostics[1].is_empty(), "{good}: {diagnostics:?}");
    }
}

#[test]
fn python_atomic_set_call_binding_is_reported_and_cleared() {
    for (bad, good, message, col) in [
        (
            "def f(a):\n    pass\nf({1,-2,'s',True,None},2)\n",
            "def f(a):\n    pass\nf({1,-2,'s',True,None})\n",
            "received 2",
            0,
        ),
        (
            "def f(a,b={1,2}):\n    pass\nf()\n",
            "def f(a,b={1,2}):\n    pass\nf(1)\n",
            "missing required argument",
            0,
        ),
        (
            "def f(a):\n    pass\nf(other={1,2})\n",
            "def f(a):\n    pass\nf(a={1,2})\n",
            "no parameter named",
            2,
        ),
    ] {
        let uri = "file:///stage10-python-set.py";
        let mut frames = initialized();
        frames.push(open(uri, "python", bad));
        frames.push(
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":good}]
            }}),
        );
        finish(&mut frames);
        let replies = exchange(&["--stdio"], frames);
        let diagnostics = replies
            .iter()
            .filter(|r| {
                r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri
            })
            .map(|r| r["params"]["diagnostics"].as_array().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(diagnostics.len(), 2, "{replies:?}");
        assert_eq!(diagnostics[0].len(), 1, "{bad}: {diagnostics:?}");
        assert!(diagnostics[0][0]["message"]
            .as_str()
            .unwrap()
            .contains(message));
        assert_eq!(
            diagnostics[0][0]["range"]["start"],
            json!({"line":2,"character":col})
        );
        assert!(diagnostics[1].is_empty(), "{good}: {diagnostics:?}");
    }
}

#[test]
fn python_closed_literal_unpacking_reports_exact_binding_and_clears_on_edit() {
    for (bad, good, message, col) in [
        (
            "def f(a,b):\n    pass\nf(*[1])\n",
            "def f(a,b):\n    pass\nf(*[1,2])\n",
            "received 1",
            0,
        ),
        (
            "def f(a):\n    pass\nf(a=2,*(1,))\n",
            "def f(a):\n    pass\nf(a=2,*())\n",
            "multiple values",
            2,
        ),
        (
            "def f(a,*rest,b):\n    pass\nf(*[1,2])\n",
            "def f(a,*rest,b):\n    pass\nf(*[1,2],b=3)\n",
            "missing required argument",
            0,
        ),
    ] {
        let uri = "file:///stage11-python-spread.py";
        let mut frames = initialized();
        frames.push(open(uri, "python", bad));
        frames.push(
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":good}]
            }}),
        );
        finish(&mut frames);
        let replies = exchange(&["--stdio"], frames);
        let diagnostics = replies
            .iter()
            .filter(|r| {
                r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri
            })
            .map(|r| r["params"]["diagnostics"].as_array().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(diagnostics.len(), 2, "{replies:?}");
        assert_eq!(diagnostics[0].len(), 1, "{bad}: {diagnostics:?}");
        assert!(diagnostics[0][0]["message"]
            .as_str()
            .unwrap()
            .contains(message));
        assert_eq!(
            diagnostics[0][0]["range"]["start"],
            json!({"line":2,"character":col})
        );
        assert!(diagnostics[1].is_empty(), "{good}: {diagnostics:?}");
    }
}

#[test]
fn bash_explicit_expansions_limit_completion_to_visible_variables() {
    let fixture = "prefix=ok\npreflight() { :; }\n";
    for expression in [
        "printf '%s' \"$pre§\"\n",
        "printf '%s' \"${pre§}\"\n",
        "echo ${pre§",
        "echo ${§}\n",
    ] {
        let marked = format!("{fixture}{expression}");
        let result = probe("bash", &marked, false);
        let l = labels(&result);
        assert!(l.contains(&"prefix"), "{marked}: {l:?}");
        assert!(!l.contains(&"preflight"), "{marked}: {l:?}");
    }
    let command = format!("{fixture}pre§\n");
    assert!(labels(&probe("bash", &command, false)).contains(&"preflight"));
    for expression in ["echo '${pre§}'\n", "# $pre§ comment\n"] {
        let marked = format!("{fixture}{expression}");
        assert!(
            labels(&probe("bash", &marked, false)).is_empty(),
            "{marked}"
        );
    }
    let marked = format!("{fixture}echo \"🌱 ${{pre§fix}}\"\n");
    let result = probe("bash", &marked, true);
    let item = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "prefix")
        .unwrap();
    let col = "echo \"🌱 ${".encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":2,"character":col},"end":{"line":2,"character":col+3}},
            "replace":{"start":{"line":2,"character":col},"end":{"line":2,"character":col+6}},
            "newText":"prefix"
        })
    );
}

#[test]
fn bash_readonly_constants_are_visible_in_explicit_expansions() {
    let fixture = "readonly prefix=ready\npreflight() { :; }\n";
    for expression in [
        "printf '%s' \"$pre§\"\n",
        "printf '%s' \"${pre§}\"\n",
        "echo ${pre§",
    ] {
        let marked = format!("{fixture}{expression}");
        let result = probe("bash", &marked, false);
        let l = labels(&result);
        assert!(l.contains(&"prefix"), "{marked}: {l:?}");
        assert!(!l.contains(&"preflight"), "{marked}: {l:?}");
    }
    let marked = format!("{fixture}echo \"🌱 ${{pre§fix}}\"\n");
    let result = probe("bash", &marked, true);
    let item = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "prefix")
        .unwrap();
    let col = "echo \"🌱 ${".encode_utf16().count();
    assert_eq!(
        item["textEdit"],
        json!({
            "insert":{"start":{"line":2,"character":col},"end":{"line":2,"character":col+3}},
            "replace":{"start":{"line":2,"character":col},"end":{"line":2,"character":col+6}},
            "newText":"prefix"
        })
    );
    for expression in ["echo '${pre§}'\n", "# $pre§ comment\n"] {
        let marked = format!("{fixture}{expression}");
        assert!(
            labels(&probe("bash", &marked, false)).is_empty(),
            "{marked}"
        );
    }
}

#[test]
fn bash_heredoc_prose_diagnostics_revalidate_on_incremental_delimiter_edit() {
    let uri = "file:///stage9-bash-heredoc.sh";
    let text = format!(
        "cat <<-'EOF'\n{}\tEOF\n[[ x =~ [actual ]]\n",
        "\t[[ x =~ [prose ]]\n".repeat(70)
    );
    let mut frames = initialized();
    frames.push(open(uri, "bash", &text));
    for (version, end, replacement) in [(2, 4, "other"), (3, 6, "EOF")] {
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":version},"contentChanges":[{
                "range":{"start":{"line":71,"character":1},"end":{"line":71,"character":end}},"text":replacement
            }]
        }}));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let diagnostics = replies
        .iter()
        .filter(|r| r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri)
        .map(|r| r["params"]["diagnostics"].as_array().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(diagnostics.len(), 3, "{replies:?}");
    for d in [diagnostics[0], diagnostics[2]] {
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0]["range"]["start"]["line"], 72);
    }
    assert!(diagnostics[1].len() > 1);
}

#[test]
fn bash_plain_arguments_do_not_hide_a_following_regex_condition() {
    let uri = "file:///stage12-bash-argument.sh";
    let text = "name=ok\necho [[ x =~ [prose ]] ; [[ x =~ [actual ]]\n";
    let mut frames = initialized();
    frames.push(open(uri, "bash", text));
    for (version, end, replacement) in [(2, 7, "$value"), (3, 11, "ok")] {
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":version},"contentChanges":[{
                "range":{"start":{"line":0,"character":5},"end":{"line":0,"character":end}},"text":replacement
            }]
        }}));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let diagnostics = replies
        .iter()
        .filter(|r| r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri)
        .map(|r| r["params"]["diagnostics"].as_array().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(diagnostics.len(), 3, "{replies:?}");
    assert_eq!(diagnostics[0].len(), 1);
    assert_eq!(diagnostics[2], diagnostics[0]);
    assert_eq!(diagnostics[1].len(), 2);
    let expected = "echo [[ x =~ [prose ]] ; [[ x =~ ".encode_utf16().count();
    assert_eq!(
        diagnostics[0][0]["range"]["start"],
        json!({"line":1,"character":expected})
    );
    assert_eq!(diagnostics[1][1], diagnostics[0][0]);
}

#[test]
fn bash_multiline_quote_suppresses_prose_and_resumes_exact_utf16_condition() {
    let uri = "file:///stage14-bash-quote.sh";
    let text = format!(
        "printf '%s' 'example\n{}🌱終わり' && [[ x =~ [actual ]]\n",
        "[[ x =~ [prose ]]\n".repeat(70)
    );
    let closer = "🌱終わり".encode_utf16().count();
    let col = "🌱終わり' && [[ x =~ ".encode_utf16().count();
    let mut frames = initialized();
    frames.push(open(uri, "bash", &text));
    for (version, end, replacement) in [(2, closer + 1, ""), (3, closer, "'")] {
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":version},"contentChanges":[{
                "range":{"start":{"line":71,"character":closer},"end":{"line":71,"character":end}},"text":replacement
            }]
        }}));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let diagnostics = replies
        .iter()
        .filter(|r| r["method"] == "textDocument/publishDiagnostics" && r["params"]["uri"] == uri)
        .map(|r| r["params"]["diagnostics"].as_array().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(diagnostics.len(), 3, "{replies:?}");
    for d in [diagnostics[0], diagnostics[2]] {
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0]["range"]["start"], json!({"line":71,"character":col}));
    }
    assert!(diagnostics[1].len() > 1);
}
