//! Device-local permissions shared by Settings and the read-only MCP process.

use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;

use crate::{Result, Store};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Permission {
    Enabled,
    List,
    Search,
    Get,
    Receive,
    Flagged,
    Moved,
    Subject,
    Date,
    Sender,
    Recipients,
    Body,
    Attachments,
}

impl Permission {
    pub const ACTIONS: [Self; 6] = [
        Self::List,
        Self::Search,
        Self::Get,
        Self::Receive,
        Self::Flagged,
        Self::Moved,
    ];
    pub const FIELDS: [Self; 6] = [
        Self::Subject,
        Self::Date,
        Self::Sender,
        Self::Recipients,
        Self::Body,
        Self::Attachments,
    ];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::List => "list_messages",
            Self::Search => "search_messages",
            Self::Get => "get_message",
            Self::Receive => "message.received",
            Self::Flagged => "message.flagged",
            Self::Moved => "message.moved",
            Self::Subject => "subject",
            Self::Date => "date",
            Self::Sender => "sender",
            Self::Recipients => "to",
            Self::Body => "body",
            Self::Attachments => "attachment_names",
        }
    }
}

/// Read on the same connection and in the same snapshot as the mail query.
///
/// # Errors
/// Returns an error if the permissions cannot be read.
pub fn permissions(conn: &Connection) -> Result<HashSet<Permission>> {
    let mut stmt = conn.prepare("SELECT name FROM mcp_permissions")?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(Permission::ACTIONS
        .into_iter()
        .chain(Permission::FIELDS)
        .chain([Permission::Enabled])
        .filter(|p| names.contains(p.key()))
        .collect())
}

/// Only cached mailboxes have a known UID namespace.
#[derive(Debug, Clone)]
pub struct Mailbox {
    pub account: String,
    pub name: String,
    pub validity: u32,
    pub allowed: bool,
}

/// # Errors
/// Returns an error if the local grants cannot be read.
pub fn settings(store: &Store) -> Result<(HashSet<Permission>, Vec<Mailbox>)> {
    let mut stmt = store.conn.prepare(
        "SELECT b.account, b.name, b.uid_validity, g.grant_id IS NOT NULL
        FROM mailboxes b LEFT JOIN mcp_mailboxes g ON g.account=b.account AND g.mailbox=b.name
        ORDER BY b.account, b.name COLLATE NOCASE",
    )?;
    let boxes = stmt
        .query_map([], |row| {
            Ok(Mailbox {
                account: row.get(0)?,
                name: row.get(1)?,
                validity: row.get(2)?,
                allowed: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((permissions(&store.conn)?, boxes))
}

/// # Errors
/// Returns an error if the change cannot be saved.
pub fn set_permission(store: &Store, permission: Permission, allow: bool) -> Result<()> {
    let sql = if allow {
        "INSERT OR IGNORE INTO mcp_permissions VALUES (?1)"
    } else {
        "DELETE FROM mcp_permissions WHERE name=?1"
    };
    store.conn.execute(sql, [permission.key()])?;
    Ok(())
}

/// # Errors
/// Returns an error if the change cannot be saved.
pub fn set_mailbox(store: &Store, mailbox: &Mailbox, allow: bool) -> Result<()> {
    if allow {
        store.conn.execute(
            "INSERT OR IGNORE INTO mcp_mailboxes(account,mailbox)
            SELECT account,name FROM mailboxes WHERE account=?1 AND name=?2 AND uid_validity=?3",
            params![mailbox.account, mailbox.name, mailbox.validity],
        )?;
    } else {
        store.conn.execute(
            "DELETE FROM mcp_mailboxes WHERE account=?1 AND mailbox=?2",
            params![mailbox.account, mailbox.name],
        )?;
    }
    Ok(())
}

// Only forward inbox sync calls this, before upserting the batch. Keep opaque
// positions, never copies of mail. The reader projects fields under live grants.
pub(super) fn record_arrivals(
    tx: &Connection,
    account: &str,
    mailbox: &str,
    messages: &[postden_core::message::Envelope],
) -> Result<()> {
    let high: Option<u32> = tx
        .query_row(
            "SELECT coalesce((SELECT max(uid) FROM messages WHERE account=?1 AND mailbox=?2),0)
             FROM mcp_mailboxes WHERE account=?1 AND mailbox=?2
             AND EXISTS (SELECT 1 FROM mcp_permissions WHERE name=?3)
             AND EXISTS (SELECT 1 FROM mcp_permissions WHERE name=?4)",
            params![
                account,
                mailbox,
                Permission::Enabled.key(),
                Permission::Receive.key()
            ],
            |row| row.get(0),
        )
        .optional()?;
    let Some(high) = high else { return Ok(()) };
    let mut uids: Vec<_> = messages
        .iter()
        .map(|m| m.uid)
        .filter(|uid| *uid > high)
        .collect();
    uids.sort_unstable();
    let mut insert =
        tx.prepare("INSERT OR IGNORE INTO mcp_events(kind,account,mailbox,uid) VALUES ('message.received',?1,?2,?3)")?;
    for uid in uids {
        insert.execute(params![account, mailbox, uid])?;
    }
    Ok(())
}

// The source row disappears in this transaction. Retain only shared envelope
// fields for moves, never a body, attachment, Message-ID or stale tool handle.
pub(super) fn record_move(
    tx: &Connection,
    account: &str,
    mailbox: &str,
    uid: u32,
    destination: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO mcp_events(kind,account,mailbox,uid,destination,subject,date,from_name,from_email,to_list)
         SELECT 'message.moved', account, mailbox, uid, ?4,
            CASE WHEN 'subject' IN mcp_permissions THEN substr(subject,1,4096) END,
            CASE WHEN 'date' IN mcp_permissions THEN date END,
            CASE WHEN 'sender' IN mcp_permissions THEN substr(from_name,1,4096) END,
            CASE WHEN 'sender' IN mcp_permissions THEN substr(from_email,1,4096) END,
            CASE WHEN 'to' IN mcp_permissions THEN substr(to_list,1,8192) END
         FROM messages WHERE account=?1 AND mailbox=?2 AND uid=?3 AND ?2!=?4
            AND 'enabled' IN mcp_permissions AND 'message.moved' IN mcp_permissions
            AND EXISTS (SELECT 1 FROM mcp_mailboxes WHERE account=?1 AND mailbox=?2)
            AND EXISTS (SELECT 1 FROM mcp_mailboxes WHERE account=?1 AND mailbox=?4)",
        params![account,mailbox,uid,destination],
    )?;
    Ok(())
}
