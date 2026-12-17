//! Device-local permissions shared by Settings and the read-only MCP process.

use rusqlite::{Connection, params};
use std::collections::HashSet;

use crate::{Result, Store};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Permission {
    Enabled,
    List,
    Search,
    Get,
    Subject,
    Date,
    Sender,
    Recipients,
    Body,
    Attachments,
}

impl Permission {
    pub const ACTIONS: [Self; 3] = [Self::List, Self::Search, Self::Get];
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
