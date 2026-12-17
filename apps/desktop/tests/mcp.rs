//! Exercise the real executable with anonymous pipes and a disposable cache.

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    use postden_core::account::{Account, Auth, Security, Server};
    use postden_core::message::{Address, Body, Envelope, Role};
    use postden_store::{
        Store,
        mcp::{self, Permission as P},
    };
    use serde_json::{Value, json};

    fn seed(store: &mut Store, id: &str) {
        let server = Server {
            host: "localhost".into(),
            port: 993,
            security: Security::Tls,
            username: id.into(),
        };
        store
            .save_account(&Account {
                id: id.into(),
                display_name: None,
                label: None,
                imap: server.clone(),
                smtp: server,
                auth: Auth::Password,
            })
            .unwrap();
        for name in ["Inbox", "Private"] {
            let subject = if id == "personal" && name == "Inbox" {
                "Invoice"
            } else {
                "Forbidden"
            };
            let mail = Envelope {
                uid: 1,
                message_id: Some("private-id".into()),
                from: Address {
                    name: None,
                    email: Some("sender@example.com".into()),
                },
                to: vec![Address {
                    name: None,
                    email: Some("to@example.com".into()),
                }],
                subject: Some(subject.into()),
                date: Some(1234),
                seen: false,
                flagged: false,
                in_reply_to: None,
                references: vec![],
            };
            store
                .save_messages(id, name, Role::Other, 1, &[mail])
                .unwrap();
            let body = Body {
                text: "confidential".into(),
                attachments: vec!["secret.pdf".into()],
                ..Body::default()
            };
            assert!(store.save_body(id, name, 1, &body, true).unwrap());
        }
    }

    #[test]
    fn permissions_apply_to_live_stdio_queries() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(&postden_app::database_path(temp.path())).unwrap();
        seed(&mut store, "personal");
        seed(&mut store, "work");
        let mut child = server(temp.path());
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut request = |method: &str, params: Value| {
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
            )
            .unwrap();
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["id"], 1);
            if method == "initialize" {
                writeln!(
                    input,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                )
                .unwrap();
            }
            reply["result"].clone()
        };
        assert_eq!(
            request(
                "initialize",
                json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}})
            )["protocolVersion"],
            "2025-06-18"
        );
        assert_eq!(
            request("tools/list", json!({}))["tools"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let mut call = |tool: P, args: Value| {
            let result = request("tools/call", json!({"name":tool.key(),"arguments":args}));
            if result["isError"] == true {
                return Value::Null;
            }
            serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        exercise_permissions(&mut store, &mut call);
        drop(input);
        assert!(child.wait().unwrap().success());
    }

    fn exercise_permissions(store: &mut Store, call: &mut impl FnMut(P, Value) -> Value) {
        assert!(call(P::List, json!({})).is_null());
        let mailbox = mcp::settings(store)
            .unwrap()
            .1
            .into_iter()
            .find(|b| b.account == "personal" && b.name == "Inbox")
            .unwrap();
        for p in [P::Enabled, P::List, P::Search, P::Subject] {
            mcp::set_permission(store, p, true).unwrap();
        }
        assert_eq!(call(P::List, json!({})), json!({"messages":[]}));
        mcp::set_mailbox(store, &mailbox, true).unwrap();
        let visible = json!({"messages":[{"subject":"Invoice"}]});
        assert_eq!(call(P::List, json!({})), visible);
        assert_eq!(call(P::Search, json!({"query":"invoice"})), visible);
        for term in [
            "Forbidden",
            "confidential",
            "secret.pdf",
            "sender",
            "to@example.com",
            "1234",
            "%",
            "' OR 1=1",
        ] {
            assert_eq!(
                call(P::Search, json!({"query":term})),
                json!({"messages":[]})
            );
        }
        assert!(call(P::List, json!({"limit":51})).is_null());
        assert!(call(P::List, json!({"account":"work"})).is_null());
        assert_eq!(call(P::List, json!({"offset":1})), json!({"messages":[]}));
        mcp::set_permission(store, P::Subject, false).unwrap();
        assert!(call(P::List, json!({})).is_null());
        for (field, expected) in [
            (P::Date, json!(1234)),
            (P::Sender, json!([{"name":"","email":"sender@example.com"}])),
            (P::Recipients, json!([{"name":"","email":"to@example.com"}])),
            (P::Attachments, json!(["secret.pdf"])),
        ] {
            mcp::set_permission(store, field, true).unwrap();
            assert_eq!(
                call(P::List, json!({})),
                json!({"messages":[{(field.key()): expected}]})
            );
            mcp::set_permission(store, field, false).unwrap();
        }
        mcp::set_permission(store, P::Subject, true).unwrap();
        mcp::set_permission(store, P::Get, true).unwrap();
        let id = call(P::List, json!({}))["messages"][0]["id"].clone();
        assert!(id.is_string());
        let get = json!({"id":id});
        assert_eq!(
            call(P::Get, get.clone()),
            json!({"id":id,"subject":"Invoice"})
        );
        mcp::set_permission(store, P::Body, true).unwrap();
        assert_eq!(
            call(P::Search, json!({"query":"confidential"}))["messages"][0]["body"],
            "confidential"
        );
        mcp::set_permission(store, P::Body, false).unwrap();
        assert_eq!(
            call(P::Get, get.clone()),
            json!({"id":id,"subject":"Invoice"})
        );
        mcp::set_mailbox(store, &mailbox, false).unwrap();
        assert!(call(P::Get, get.clone()).is_null());
        mcp::set_mailbox(store, &mailbox, true).unwrap();
        assert!(call(P::Get, get).is_null());
        mcp::set_permission(store, P::Enabled, false).unwrap();
        assert!(call(P::List, json!({})).is_null());
        store
            .save_messages("personal", "Inbox", Role::Other, 2, &[])
            .unwrap();
        assert!(mcp::settings(store).unwrap().1.iter().all(|b| !b.allowed));
    }

    fn server(dir: &std::path::Path) -> std::process::Child {
        Command::new(env!("CARGO_BIN_EXE_postden"))
            .arg("mcp")
            .env("POSTDEN_DATA_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    fn bad_requests_do_not_break_the_stream_or_echo_client_data() {
        let input = br#"broken
{"jsonrpc":"2.0","method":"tools/list","id":1}
{"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}},"id":2}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"private"},"id":3}
{"jsonrpc":"2.0","method":"ping","id":"still here"}
"#;
        let temp = tempfile::tempdir().unwrap();
        let mut child = server(temp.path());
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("private"));
        let replies: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        // rmcp drops malformed JSON without replying and may dispatch tools concurrently.
        assert_eq!(replies.len(), 4, "{text}");
        let reply = |id: Value| replies.iter().find(|r| r["id"] == id).unwrap();

        assert_eq!(reply(json!(1))["error"]["code"], -32602);
        assert_eq!(reply(json!(2))["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(reply(json!(3))["error"]["code"], -32602);
        assert_eq!(reply(json!("still here"))["result"], json!({}));
    }
}
