use std::{
    io::{BufReader, BufWriter},
    path::Path,
    process::{Command, Stdio},
};

use lsp_server::{Message, Notification, Request};
use serde_json::{Value, json};
use url::Url;

#[test]
fn zed_style_completion_session() {
    let scratch = std::env::temp_dir().join(format!("witchy-lsp-test-{}", std::process::id()));
    std::fs::create_dir(&scratch).unwrap();
    let result = std::panic::catch_unwind(|| session(&scratch));
    std::fs::remove_dir_all(scratch).unwrap();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

fn session(root: &Path) {
    let uri = |name| Url::from_file_path(root.join(name)).unwrap().to_string();
    let main = uri("main program.wy");
    let dependency = uri("helper.wy");
    std::fs::write(root.join("helper.wy"), "pub fn on_disk():\n    return\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_witchy-lsp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = BufWriter::new(child.stdin.take().unwrap());
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut next_id = 0;
    macro_rules! request {
        ($method:expr, $params:expr) => {{
            next_id += 1;
            let id = next_id.into();
            Message::from(Request::new(id, $method.into(), $params))
                .write(&mut input)
                .unwrap();
            let Some(Message::Response(response)) = Message::read(&mut output).unwrap() else {
                panic!("missing response to {}", $method);
            };
            assert!(response.error.is_none(), "{:?}", response.error);
            response.result.unwrap_or(Value::Null)
        }};
    }
    macro_rules! notify {
        ($method:expr, $params:expr) => {
            Message::from(Notification::new($method.into(), $params))
                .write(&mut input)
                .unwrap();
        };
    }
    macro_rules! query {
        ($method:expr, $line:expr, $col:expr) => {
            request!(
                concat!("textDocument/", $method),
                json!({"textDocument":{"uri":main},"position":{"line": $line,"character":$col}})
            )
        };
    }
    let initialized = request!(
        "initialize",
        json!({"workspaceFolders":[{"uri":Url::from_directory_path(root).unwrap().to_string()}]})
    );
    assert_eq!(initialized["capabilities"]["positionEncoding"], "utf-16");
    notify!("initialized", json!({}));
    notify!(
        "textDocument/didOpen",
        json!({"textDocument":{
            "uri": dependency, "languageId":"witchy", "version":1,
            "text":"pub fn public_helper() -> U64:\n    return 0\nfn private_helper():\n    return\n"
        }})
    );
    notify!(
        "textDocument/didOpen",
        json!({"textDocument":{
            "uri":main, "languageId":"witchy", "version":1,
            "text":concat!(
                "import vec\n",
                "import \"helper.wy\"\n",
                "fn main(values: &Vec<U64>):\n",
                "    let outer = 1\n",
                "    if true:\n",
                "        let inner = 2\n",
                "        in\n",
                "    values.le\n",
                "    helper.\n",
                "    let a = \"😀\"; ou\n",
                "    helper.public_helper()\n",
                "    // values.le\n",
                "    vec.Ve\n",
            )
        }})
    );
    let legend = &initialized["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"];
    macro_rules! highlights {
        () => {{
        let tokens = request!(
            "textDocument/semanticTokens/full",
            json!({"textDocument":{"uri":main}})
        );
            decode_highlights(legend, &tokens["data"])
        }};
    }
    let tokens = highlights!();
    for expected in [
        (0, 0, 6, "keyword"),
        (0, 7, 3, "namespace"),
        (2, 3, 4, "function"),
        (2, 17, 3, "type"),
        (3, 16, 1, "number"),
        (9, 12, 4, "string"),
        (10, 11, 13, "function"),
        (11, 4, 12, "comment"),
    ] {
        assert!(
            tokens.contains(&expected),
            "missing {expected:?} in {tokens:?}"
        );
    }
    let labels = |items: Value| -> Vec<String> {
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(labels(query!("completion", 6, 10)).contains(&"inner".to_string()));
    assert_eq!(labels(query!("completion", 7, 13)), ["len"]);
    assert_eq!(labels(query!("completion", 8, 11)), ["public_helper"]);
    let edit = query!("completion", 9, 20);
    assert_eq!(edit[0]["label"], "outer");
    assert_eq!(edit[0]["textEdit"]["range"]["start"]["character"], 18);
    assert_eq!(query!("definition", 10, 16)["uri"], dependency);
    assert!(
        query!("hover", 10, 16)["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("-> U64")
    );
    assert_eq!(labels(query!("completion", 11, 16)), Vec::<String>::new());
    assert!(labels(query!("completion", 12, 10)).contains(&"Vec".to_string()));

    notify!(
        "textDocument/didChange",
        json!({"textDocument":{"uri":main,"version":2},
            "contentChanges":[{"text":"fn main():\n    if true:\n        let inner = 0\n    inn\n"}]
        })
    );
    assert_eq!(labels(query!("completion", 3, 7)), Vec::<String>::new());
    notify!(
        "textDocument/didChange",
        json!({"textDocument":{"uri":main,"version":3},
            "contentChanges":[{"text":"// comment\r\nlet url = \"😀//\" // comment\r\nlet next = \"incomplete"}]
        })
    );
    let updated = highlights!();
    assert!(updated.contains(&(0, 0, 10, "comment")));
    assert!(updated.contains(&(1, 10, 6, "string")));
    assert!(updated.contains(&(1, 17, 10, "comment")));
    assert!(updated.contains(&(2, 11, 11, "string")));
    notify!(
        "textDocument/didClose",
        json!({"textDocument": {"uri":main}})
    );
    assert_eq!(query!("completion", 3, 7), Value::Null);
    request!("shutdown", Value::Null);
    notify!("exit", Value::Null);
    assert!(child.wait().unwrap().success());
}

fn decode_highlights<'a>(legend: &'a Value, data: &Value) -> Vec<(u64, u64, u64, &'a str)> {
    let (mut line, mut column) = (0, 0);
    data.as_array()
        .unwrap()
        .chunks_exact(5)
        .map(|entry| {
            let delta_line = entry[0].as_u64().unwrap();
            line += delta_line;
            if delta_line != 0 {
                column = 0;
            }
            column += entry[1].as_u64().unwrap();
            let length = entry[2].as_u64().unwrap();
            let kind = legend[entry[3].as_u64().unwrap() as usize]
                .as_str()
                .unwrap();
            (line, column, length, kind)
        })
        .collect()
}
