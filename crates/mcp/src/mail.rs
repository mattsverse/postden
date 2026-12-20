//! Every request opens a fresh read-only snapshot, including the grants.
//! Only fixed column expressions enter the SQL. Client input is always bound.
use std::collections::{HashSet, VecDeque};
use std::path::Path;

use postden_store::mcp::{Permission as P, permissions};
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Arguments {
    pub query: Option<String>,
    pub id: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

struct Handle {
    id: String,
    grant: String,
    uid: u32,
}

#[derive(Default)]
pub(super) struct Session(VecDeque<Handle>);

impl Session {
    pub(super) fn call(&mut self, path: &Path, action: P, args: &Arguments) -> Option<Value> {
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let tx = db.transaction().ok()?;
        let allowed = permissions(&tx).ok()?;
        if !allowed.contains(&P::Enabled) || !allowed.contains(&action) {
            return None;
        }
        let fields = columns(&allowed);
        if fields.is_empty() {
            return None;
        }
        let limit = args.limit.unwrap_or(20);
        let offset = args.offset.unwrap_or_default();
        let mut grant = None;
        let mut uid = None;
        match action {
            P::Get if args.query.is_none() && args.limit.is_none() && args.offset.is_none() => {
                let id = args.id.as_ref()?;
                let handle = self.0.iter().find(|h| &h.id == id)?;
                grant = Some(handle.grant.clone());
                uid = Some(handle.uid);
            }
            P::List if args.id.is_none() && args.query.is_none() => {}
            P::Search
                if args.id.is_none()
                    && args
                        .query
                        .as_ref()
                        .is_some_and(|q| !q.trim().is_empty() && q.len() <= 512) => {}
            _ => return None,
        }
        if !(1..=50).contains(&limit) {
            return None;
        }
        let join = if allowed.contains(&P::Body) || allowed.contains(&P::Attachments) {
            "LEFT JOIN bodies b USING (account,mailbox,uid)"
        } else {
            ""
        };
        let mut conditions = Vec::new();
        if action == P::Search {
            let matches = fields
                .iter()
                .map(|(_, expr)| format!("instr(lower({expr}),lower(?1)) > 0"))
                .collect::<Vec<_>>()
                .join(" OR ");
            conditions.push(format!("({matches})"));
        }
        if action == P::Get {
            conditions.push("g.grant_id=?2 AND m.uid=?3".into());
        }
        let filter = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let projection = fields
            .iter()
            .map(|(_, expr)| *expr)
            .collect::<Vec<_>>()
            .join(",");
        let order = if allowed.contains(&P::Date) {
            "m.date DESC, m.rowid DESC"
        } else {
            "m.rowid DESC"
        };
        // CROSS JOIN fixes the join order in SQLite. Start from granted mailboxes
        // so search never needs to scan the text of unrelated accounts.
        let sql = format!(
            "SELECT g.grant_id, m.uid, hex(randomblob(16)), {projection}
            FROM mcp_mailboxes g CROSS JOIN messages m USING (account,mailbox)
            {join} {filter} ORDER BY {order} LIMIT ?4 OFFSET ?5"
        );
        let mut stmt = tx.prepare(&sql).ok()?;
        let mut rows = stmt
            .query(params![args.query, grant, uid, limit, offset])
            .ok()?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next().ok()? {
            let item = self.message(row, &fields, allowed.contains(&P::Get), args.id.as_deref())?;
            if action == P::Get {
                return Some(item);
            }
            messages.push(item);
        }
        (action != P::Get).then(|| json!({"messages": messages}))
    }

    fn message(
        &mut self,
        row: &rusqlite::Row<'_>,
        fields: &[(P, &str)],
        can_get: bool,
        id: Option<&str>,
    ) -> Option<Value> {
        let mut item = serde_json::Map::new();
        for (i, (field, _)) in fields.iter().enumerate() {
            let value = row.get::<_, Option<String>>(i + 3).ok()?;
            item.insert(field.key().into(), format_field(*field, value.as_deref()));
        }
        if let Some(id) = id {
            item.insert("id".into(), json!(id));
            return Some(Value::Object(item));
        }
        if can_get {
            let handle = Handle {
                grant: row.get(0).ok()?,
                uid: row.get(1).ok()?,
                id: row.get(2).ok()?,
            };
            item.insert("id".into(), json!(handle.id));
            if self.0.len() >= 2048 {
                self.0.pop_front();
            }
            self.0.push_back(handle);
        }
        Some(Value::Object(item))
    }
}

pub(super) mod history;

fn columns(allowed: &HashSet<P>) -> Vec<(P, &'static str)> {
    // Limit large text before it crosses the SQLite boundary. The same expressions
    // are searched so that hidden text cannot be probed via matches.
    [
        (P::Subject, "substr(m.subject,1,4096)"),
        (P::Date, "CAST(m.date AS TEXT)"),
        (
            P::Sender,
            "substr(coalesce(m.from_name,'') || char(31) || coalesce(m.from_email,''),1,4096)",
        ),
        (P::Recipients, "substr(m.to_list,1,8192)"),
        (P::Body, "substr(b.text,1,32768)"),
        (P::Attachments, "substr(b.attachments,1,8192)"),
    ]
    .into_iter()
    .filter(|(p, _)| allowed.contains(p))
    .collect()
}

fn format_field(field: P, value: Option<&str>) -> Value {
    let Some(value) = value else {
        return Value::Null;
    };
    match field {
        P::Sender | P::Recipients => {
            let addresses = value
                .split('\u{1e}')
                .filter(|v| !v.is_empty())
                .map(|a| {
                    let (name, email) = a.split_once('\u{1f}').unwrap_or(("", a));
                    json!({"name":name,"email":email})
                })
                .collect::<Vec<_>>();
            json!(addresses)
        }
        P::Attachments => json!(
            value
                .split('\u{1e}')
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
        ),
        P::Date => json!(value.parse::<i64>().ok()),
        _ => json!(value),
    }
}
