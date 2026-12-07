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
        "textDocument/didClose",
        json!({"textDocument": {"uri":main}})
    );
    assert_eq!(query!("completion", 3, 7), Value::Null);
    request!("shutdown", Value::Null);
    notify!("exit", Value::Null);
    assert!(child.wait().unwrap().success());
}
