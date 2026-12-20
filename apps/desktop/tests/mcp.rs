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

    fn shared_inbox() -> (tempfile::TempDir, Store, mcp::Mailbox) {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::open(&postden_app::database_path(temp.path())).unwrap();
        seed(&mut store, "personal");
        store
            .save_messages("personal", "Inbox", Role::Inbox, 1, &[])
            .unwrap();
        let inbox = mcp::settings(&store)
            .unwrap()
            .1
            .into_iter()
            .find(|b| b.name == "Inbox")
            .unwrap();
        mcp::set_mailbox(&store, &inbox, true).unwrap();
        for p in [P::Enabled, P::Subject, P::List] {
            mcp::set_permission(&store, p, true).unwrap();
        }
        (temp, store, inbox)
    }

    struct Client {
        child: std::process::Child,
        frames: std::sync::mpsc::Receiver<String>,
    }

    impl Client {
        fn open(path: &std::path::Path) -> Self {
            let mut child = server(path);
            let output = BufReader::new(child.stdout.take().unwrap());
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in output.lines() {
                    if tx.send(line.unwrap()).is_err() {
                        break;
                    }
                }
            });
            Self { child, frames: rx }
        }

        fn cancel(&mut self, id: u32) {
            writeln!(self.child.stdin.as_mut().unwrap(),"{}",json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})).unwrap();
        }

        fn read(&self) -> Value {
            let line = self
                .frames
                .recv_timeout(std::time::Duration::from_secs(8))
                .unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn send(&mut self, id: u32, method: &str, mut params: Value) {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"},
                "io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.modelcontextprotocol/events":{}}}
            });
            writeln!(
                self.child.stdin.as_mut().unwrap(),
                "{}",
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            )
            .unwrap();
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            drop(self.child.stdin.take());
            self.child.wait().unwrap();
        }
    }

    #[test]
    fn inbox_events_follow_sync_and_live_permissions() {
        let (temp, mut store, inbox) = shared_inbox();
        let mut client = Client::open(temp.path());
        client.send(1, "server/discover", json!({}));
        assert_eq!(
            client.read()["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/events"],
            json!({})
        );
        client.send(2, "events/list", json!({}));
        let listed = client.read();
        let names = listed["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["message.received", "message.flagged", "message.moved"]
        );
        let subscribe = json!({"name":"message.received","arguments":{"mailbox":"Inbox"}});
        client.send(3, "events/stream", subscribe.clone());
        assert_eq!(client.read()["error"]["code"], -32024);
        mcp::set_permission(&store, P::Receive, true).unwrap();
        client.send(
            4,
            "events/stream",
            json!({"name":"message.received","arguments":{"mailbox":"Private"}}),
        );
        assert_eq!(client.read()["error"]["code"], -32024);
        client.send(5, "events/stream", subscribe.clone());
        let active = client.read();
        assert_eq!(active["method"], "notifications/events/active");
        assert_eq!(
            active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
            5
        );
        let mut mail = store
            .message("personal", "Inbox", 1)
            .unwrap()
            .unwrap()
            .envelope;
        mail.uid = 3;
        mail.subject = Some("Fresh".into());
        for _ in 0..2 {
            store
                .save_messages(
                    "personal",
                    "Inbox",
                    Role::Inbox,
                    1,
                    std::slice::from_ref(&mail),
                )
                .unwrap();
        }
        mail.uid = 2;
        store
            .save_older_messages("personal", "Inbox", 1, &[mail])
            .unwrap();
        let event = client.read();
        assert_eq!(event["method"], "notifications/events/event");
        assert_eq!(event["params"]["data"], json!({"subject":"Fresh"}));
        assert_ne!(event["params"]["cursor"], active["params"]["cursor"]);
        mcp::set_permission(&store, P::Get, true).unwrap();
        let mut replay = subscribe;
        replay["cursor"] = active["params"]["cursor"].clone();
        let mut resumed = Client::open(temp.path());
        resumed.send(1, "server/discover", json!({}));
        assert!(resumed.read()["result"].is_object());
        resumed.send(6, "events/stream", replay);
        assert_eq!(resumed.read()["params"]["truncated"], false);
        let replayed = resumed.read();
        assert_eq!(replayed["params"]["eventId"], event["params"]["eventId"]);
        let id = &replayed["params"]["data"]["id"];
        assert!(id.is_string());
        resumed.send(
            7,
            "tools/call",
            json!({"name":"get_message","arguments":{"id":id}}),
        );
        let tool_result = resumed.read();
        let data: Value = serde_json::from_str(
            tool_result["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(data, replayed["params"]["data"]);
        mcp::set_mailbox(&store, &inbox, false).unwrap();
        for (stream, id) in [(&client, 5), (&resumed, 6)] {
            let frame = stream.read();
            assert_eq!(frame["method"], "notifications/events/terminated");
            assert_eq!(frame["params"]["error"]["code"], -32024);
            assert_eq!(
                frame["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
                id
            );
        }
    }

    #[test]
    fn stale_cursor_resets_and_cancellation_stops_only_its_stream() {
        let (temp, store, _) = shared_inbox();
        mcp::set_permission(&store, P::Receive, true).unwrap();
        let mut client = Client::open(temp.path());
        client.send(1, "server/discover", json!({}));
        assert!(client.read()["result"].is_object());
        client.send(
            2,
            "events/stream",
            json!({"name":"message.received","cursor":"expired","heartbeatMs":1000}),
        );
        let active = client.read();
        assert_eq!(active["params"]["truncated"], true);
        let heartbeat = client.read();
        assert_eq!(heartbeat["method"], "notifications/events/heartbeat");
        assert_eq!(heartbeat["params"]["cursor"], active["params"]["cursor"]);
        client.cancel(2);
        client.send(
            3,
            "events/stream",
            json!({"name":"message.received","heartbeatMs":1500}),
        );
        loop {
            let frame = client.read();
            if frame["id"] == 2 {
                continue;
            }
            assert_eq!(
                frame["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
                3
            );
            if frame["method"] == "notifications/events/heartbeat" {
                break;
            }
        }
        client.cancel(3);
    }

    #[test]
    fn flag_events_track_new_stars_from_local_actions_and_sync() {
        let (temp, mut store, _) = shared_inbox();
        let mut client = Client::open(temp.path());
        client.send(1, "server/discover", json!({}));
        assert!(client.read()["result"].is_object());
        let params = json!({"name":"message.flagged"});
        client.send(2, "events/stream", params.clone());
        assert_eq!(client.read()["error"]["code"], -32024);
        mcp::set_permission(&store, P::Flagged, true).unwrap();
        client.send(3, "events/stream", params);
        assert_eq!(client.read()["method"], "notifications/events/active");

        let mut initial = store
            .message("personal", "Inbox", 1)
            .unwrap()
            .unwrap()
            .envelope;
        initial.uid = 2;
        initial.flagged = true;
        initial.subject = Some("Already starred".into());
        store
            .save_messages("personal", "Inbox", Role::Inbox, 1, &[initial])
            .unwrap();
        store.set_flagged("personal", "Private", 1, true).unwrap();
        store.set_flagged("personal", "Inbox", 1, true).unwrap();
        let first = client.read();
        assert_eq!(first["params"]["name"], "message.flagged");
        assert_eq!(first["params"]["data"], json!({"subject":"Invoice"}));
        store.set_flagged("personal", "Inbox", 1, true).unwrap();
        store.set_flagged("personal", "Inbox", 1, false).unwrap();
        store
            .set_flags("personal", "Inbox", 1, 0, &[(1, true, true)])
            .unwrap();
        let second = client.read();
        assert_eq!(second["params"]["data"], first["params"]["data"]);
        assert_ne!(second["params"]["eventId"], first["params"]["eventId"]);
        mcp::set_permission(&store, P::Flagged, false).unwrap();
        assert_eq!(client.read()["method"], "notifications/events/terminated");
    }

    #[test]
    fn moves_require_both_grants_and_replay_only_shared_headers() {
        let (temp, mut store, _) = shared_inbox();
        let mut client = Client::open(temp.path());
        client.send(1, "server/discover", json!({}));
        assert!(client.read()["result"].is_object());
        for p in [P::Moved, P::Get, P::Body, P::Date] {
            mcp::set_permission(&store, p, true).unwrap();
        }
        let mut params = json!({"name":"message.moved","arguments":{"mailbox":"Inbox"}});
        client.send(2, "events/stream", params.clone());
        assert_eq!(client.read()["error"]["code"], -32024);
        let destination = mcp::settings(&store)
            .unwrap()
            .1
            .into_iter()
            .find(|b| b.name == "Private")
            .unwrap();
        mcp::set_mailbox(&store, &destination, true).unwrap();
        client.send(3, "events/stream", params.clone());
        let active = client.read();
        assert_eq!(active["method"], "notifications/events/active");
        store
            .remove_moved_message("personal", "Inbox", 1, "Private")
            .unwrap();
        assert!(store.message("personal", "Inbox", 1).unwrap().is_none());
        let event = client.read();
        assert_eq!(event["params"]["name"], "message.moved");
        assert_eq!(
            event["params"]["data"],
            json!({"fromMailbox":"Inbox","toMailbox":"Private","subject":"Invoice","date":1234})
        );
        mcp::set_permission(&store, P::Subject, false).unwrap();
        params["cursor"] = active["params"]["cursor"].clone();
        client.send(4, "events/stream", params.clone());
        assert_eq!(client.read()["params"]["truncated"], false);
        let replay = client.read();
        assert_eq!(replay["params"]["eventId"], event["params"]["eventId"]);
        assert_eq!(
            replay["params"]["data"],
            json!({"fromMailbox":"Inbox","toMailbox":"Private","date":1234})
        );
        // Re-enabling a field cannot restore a discarded copy of a removed message.
        mcp::set_permission(&store, P::Subject, true).unwrap();
        client.send(5, "events/stream", params);
        assert_eq!(client.read()["params"]["truncated"], false);
        let redacted = client.read();
        assert_eq!(redacted["params"]["eventId"], event["params"]["eventId"]);
        assert!(redacted["params"]["data"]["subject"].is_null());
        mcp::set_mailbox(&store, &destination, false).unwrap();
        assert_eq!(client.read()["method"], "notifications/events/terminated");
        client.cancel(3);
        client.cancel(4);
        client.cancel(5);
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
