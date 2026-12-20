//! Resolve one occurrence per snapshot so a replay cannot retain stale grants.
use super::{Connection, OpenFlags, P, Path, Session, Value, columns, json, params, permissions};
use rusqlite::OptionalExtension;

pub(crate) enum Step {
    Active { cursor: String, truncated: bool },
    Event { cursor: String, event: Value },
    Idle(String),
    Forbidden,
}

pub(crate) fn read(
    session: &mut Session,
    path: &Path,
    kind: P,
    mailbox: Option<&str>,
    cursor: Option<&str>,
    starting: bool,
    max_age: Option<i64>,
) -> Option<Step> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let tx = db.transaction().ok()?;
    let allowed = permissions(&tx).ok()?;
    let mut fields = columns(&allowed);
    if !allowed.contains(&P::Enabled)
        || !allowed.contains(&kind)
        || fields.is_empty()
        || !has_mailboxes(&tx, kind, mailbox)?
    {
        return Some(Step::Forbidden);
    }
    let latest: String = tx
        .query_row(
            "SELECT token FROM mcp_events ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok()?;
    let position: Option<i64> = tx
        .query_row("SELECT seq FROM mcp_events WHERE token=?1", [cursor], |r| {
            r.get(0)
        })
        .optional()
        .ok()?;
    let Some(seq) = position else {
        return Some(Step::Active {
            cursor: latest,
            truncated: cursor.is_some(),
        });
    };
    if starting {
        let skipped: Option<String> = tx.query_row(
            "SELECT token FROM mcp_events WHERE seq>?1 AND received < round(unixepoch('subsec')*1000)-?2 ORDER BY seq DESC LIMIT 1",
            params![seq,max_age], |r| r.get(0)).optional().ok()?;
        return Some(Step::Active {
            truncated: skipped.is_some(),
            cursor: skipped.unwrap_or_else(|| cursor.unwrap_or_default().into()),
        });
    }
    if cursor == Some(&latest) {
        return Some(Step::Idle(latest));
    }
    let joins = if kind == P::Moved {
        fields.retain(|(field, _)| !matches!(field, P::Body | P::Attachments));
        "JOIN mcp_events m ON m.seq=a.seq
         JOIN mcp_mailboxes d ON d.account=a.account AND d.mailbox=a.destination"
    } else {
        "LEFT JOIN messages m USING(account,mailbox,uid)
         LEFT JOIN bodies b ON b.account=m.account AND b.mailbox=m.mailbox AND b.uid=m.uid"
    };
    let mut projection = String::new();
    for (_, expr) in &fields {
        projection.push_str(", ");
        projection.push_str(expr);
    }
    let sql = format!(
        "SELECT g.grant_id, m.uid, hex(randomblob(16)){projection},
        a.token, strftime('%Y-%m-%dT%H:%M:%fZ', a.received/1000.0, 'unixepoch') AS occurred,
        a.mailbox, a.destination
        FROM mcp_events a JOIN mcp_mailboxes g USING(account,mailbox)
        JOIN mailboxes box ON box.account=g.account AND box.name=g.mailbox
        {joins}
        WHERE a.seq>?1 AND (?2 IS NULL OR a.mailbox=?2) AND a.kind=?3
          AND (?3!='message.received' OR box.role='inbox')
        ORDER BY a.seq LIMIT 1"
    );
    let mut stmt = tx.prepare(&sql).ok()?;
    let mut rows = stmt.query(params![seq, mailbox, kind.key()]).ok()?;
    let Some(row) = rows.next().ok()? else {
        return Some(Step::Idle(latest));
    };
    let token: String = row.get("token").ok()?;
    // Mail removed from the cache can't be reconstructed safely.
    if row.get::<_, Option<u32>>(1).ok()?.is_none() {
        return Some(Step::Active {
            cursor: token,
            truncated: true,
        });
    }
    let timestamp: String = row.get("occurred").ok()?;
    let mut data = session.message(
        row,
        &fields,
        kind != P::Moved && allowed.contains(&P::Get),
        None,
    )?;
    if kind == P::Moved {
        let object = data.as_object_mut()?;
        for (key, column) in [("fromMailbox", "mailbox"), ("toMailbox", "destination")] {
            object.insert(key.into(), Value::String(row.get(column).ok()?));
        }
    }
    Some(Step::Event {
        event: json!({"eventId":token,"cursor":token,"timestamp":timestamp,"name":kind.key(),"data":data}),
        cursor: token,
    })
}

fn has_mailboxes(tx: &Connection, kind: P, mailbox: Option<&str>) -> Option<bool> {
    tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM mcp_mailboxes g JOIN mailboxes b
                ON b.account=g.account AND b.name=g.mailbox
            WHERE (?1 IS NULL OR g.mailbox=?1)
              AND (?2!='message.received' OR b.role='inbox')
              AND (?2!='message.moved' OR EXISTS (
                  SELECT 1 FROM mcp_mailboxes d WHERE d.account=g.account AND d.mailbox!=g.mailbox
              ))
        )",
        params![mailbox, kind.key()],
        |row| row.get(0),
    )
    .ok()
}
