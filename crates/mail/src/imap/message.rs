//! Opening one message, downloading it whole, setting whether it's been read, moving it to
//! another mailbox, and snoozing it and bringing it back. Moved into or out of Junk, it's marked
//! as spam or not, for the server's filter to learn from.
//!
//! Each call opens a connection of its own, so it never waits behind a watcher's IDLE.

use async_imap::types::NameAttribute;
use futures::TryStreamExt as _;
use mail_parser::MessageParser;
use postden_core::account::Server;
use postden_core::message::{Address, Body, Role, UNNAMED_ATTACHMENT};

use super::connection::{Session, connect};
use super::search::quote;
use super::watch::with_timeout;
use crate::{Credentials, Error, Result};

/// How long to wait for the server to answer a logout, before dropping the connection.
const LOGOUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Logs out of `session`, waiting [`LOGOUT_TIMEOUT`] at most: the work done is answered soon
/// after, as what's waiting on it (more changes to the same message) waits for that.
pub(super) async fn logout(mut session: Session) {
    let _ignored = tokio::time::timeout(LOGOUT_TIMEOUT, session.logout()).await;
}

/// What a move says about whether a message is spam.
///
/// The message is marked with it as it goes: the `$Junk` and `$NotJunk` keywords (RFC 5788) that
/// spam filters and other mail apps read. Servers that don't keep keywords are left to learn from
/// the move alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Junk,
    NotJunk,
}

impl Verdict {
    /// What moving a message from a mailbox with role `from` to one with role `to` says: into
    /// Junk, it's spam; out of it, it isn't, unless it's being deleted, which says nothing.
    #[must_use]
    pub const fn of_move(from: Role, to: Role) -> Option<Self> {
        match (from, to) {
            (Role::Junk, Role::Junk | Role::Trash) => None,
            (_, Role::Junk) => Some(Self::Junk),
            (Role::Junk, _) => Some(Self::NotJunk),
            _ => None,
        }
    }

    /// The keyword it adds, and the one it takes away.
    const fn keywords(self) -> (&'static str, &'static str) {
        match self {
            Self::Junk => ("$Junk", "$NotJunk"),
            Self::NotJunk => ("$NotJunk", "$Junk"),
        }
    }
}

/// Marks the messages `uids` (a UID set) of the selected mailbox with `verdict`. A server
/// refusing the keywords isn't an error: the move that follows still tells it.
async fn mark_verdict(session: &mut Session, uids: &str, verdict: Verdict) -> Result<()> {
    let (on, off) = verdict.keywords();
    for query in [
        format!("+FLAGS.SILENT ({on})"),
        format!("-FLAGS.SILENT ({off})"),
    ] {
        let stored = with_timeout(async {
            session
                .uid_store(uids, &query)
                .await?
                .try_for_each(|_fetch| async { Ok(()) })
                .await
        })
        .await;
        match stored {
            Ok(())
            | Err(Error::Imap(
                async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_),
            )) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Downloads message `uid` from `mailbox` and marks it read. Returns whether the server marked
/// it: a mailbox can let a message be read but not marked, as a shared one, and it still opens.
///
/// `uid_validity` is the mailbox's UIDVALIDITY when the message was listed; if the server's differs,
/// the UID may now name another message, so nothing is fetched.
///
/// # Errors
///
/// Returns an error when the connection fails, the mailbox changed, or the message is gone.
pub async fn open_message(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
) -> Result<(Body, bool)> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        select(&mut session, mailbox, uid_validity).await?;
        // PEEK, then an explicit STORE: a plain BODY[] marks the message read only on some servers.
        let body = parse_body(&fetch_raw(&mut session, uid).await?);
        match store_flag(&mut session, uid, "\\Seen", true).await {
            Ok(()) => Ok((body, true)),
            Err(Error::Imap(
                async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_),
            )) => Ok((body, false)),
            Err(e) => Err(e),
        }
    }
    .await;
    // The work is done or failed already; a failed goodbye doesn't change that.
    logout(session).await;
    result
}

/// Downloads message `uid` from `mailbox` as the server holds it, every header and part, as
/// RFC 5322 bytes: what an `.eml` file holds. It's left read or unread, as it was. See
/// [`open_message`] for `uid_validity`.
///
/// # Errors
///
/// Returns an error when the connection fails, the mailbox changed, or the message is gone.
pub async fn download_message(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
) -> Result<Vec<u8>> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        select(&mut session, mailbox, uid_validity).await?;
        fetch_raw(&mut session, uid).await
    }
    .await;
    logout(session).await;
    result
}

/// What [`prefetch_messages`] downloaded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Prefetched {
    /// The messages downloaded, by UID.
    pub bodies: Vec<(u32, Body)>,
    /// The messages left out for being larger than asked, which only opening them downloads.
    pub too_big: Vec<u32>,
}

/// Downloads messages `uids` from `mailbox` without marking them read, ahead of their opening.
///
/// Those larger than `max_size` bytes, such as ones carrying big attachments, are left out, as
/// are those no longer on the server. See [`open_message`] for `uid_validity`.
///
/// # Errors
///
/// Returns an error when the connection fails or the mailbox changed.
pub async fn prefetch_messages(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uids: &[u32],
    max_size: u32,
) -> Result<Prefetched> {
    if uids.is_empty() {
        return Ok(Prefetched::default());
    }
    let mut session = connect(server, credentials).await?;
    let result = async {
        select(&mut session, mailbox, uid_validity).await?;
        let set = uid_set(uids);
        let sizes: Vec<_> = with_timeout(async {
            session
                .uid_fetch(&set, "(UID RFC822.SIZE)")
                .await?
                .try_collect()
                .await
        })
        .await?;
        let mut small = Vec::new();
        let mut too_big = Vec::new();
        for fetch in &sizes {
            match (fetch.uid, fetch.size) {
                (Some(uid), Some(size)) if size > max_size => too_big.push(uid),
                (Some(uid), _) if uids.contains(&uid) => small.push(uid),
                _ => {}
            }
        }
        if small.is_empty() {
            return Ok(Prefetched {
                bodies: Vec::new(),
                too_big,
            });
        }
        let fetches: Vec<_> = with_timeout(async {
            session
                .uid_fetch(uid_set(&small), "(UID BODY.PEEK[])")
                .await?
                .try_collect()
                .await
        })
        .await?;
        let bodies = fetches
            .iter()
            .filter_map(|f| Some((f.uid?, parse_body(f.body()?))))
            .filter(|(uid, _)| small.contains(uid))
            .collect();
        Ok(Prefetched { bodies, too_big })
    }
    .await;
    logout(session).await;
    result
}

/// Where a message sits in its thread: its UID, the `Message-ID` it replies to and its
/// `References`, oldest first.
pub type Threading = (u32, Option<String>, Vec<String>);

/// Reads where messages `uids` of `mailbox` sit in their threads.
///
/// Only their `In-Reply-To` and `References` headers are read, and they stay unread. Those no
/// longer on the server are left out. See [`open_message`] for `uid_validity`.
///
/// # Errors
///
/// Returns an error when the connection fails or the mailbox changed.
pub async fn fetch_threading(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uids: &[u32],
) -> Result<Vec<Threading>> {
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    let mut session = connect(server, credentials).await?;
    let result = async {
        select(&mut session, mailbox, uid_validity).await?;
        let fetches: Vec<_> = with_timeout(async {
            session
                .uid_fetch(uid_set(uids), super::envelope::THREADING_QUERY)
                .await?
                .try_collect()
                .await
        })
        .await?;
        Ok(fetches
            .iter()
            .filter_map(|f| {
                let uid = f.uid.filter(|uid| uids.contains(uid))?;
                let (in_reply_to, references) =
                    super::envelope::threading(f.header().unwrap_or_default());
                Some((uid, in_reply_to, references))
            })
            .collect())
    }
    .await;
    logout(session).await;
    result
}

/// UIDs as an IMAP sequence set, such as `3,7,12`.
fn uid_set(uids: &[u32]) -> String {
    uids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Fetches message `uid` of the selected mailbox whole, without marking it read.
async fn fetch_raw(session: &mut Session, uid: u32) -> Result<Vec<u8>> {
    let fetches: Vec<_> = with_timeout(async {
        session
            .uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")
            .await?
            .try_collect()
            .await
    })
    .await?;
    fetches
        .iter()
        .find(|f| f.uid == Some(uid))
        .and_then(|f| f.body())
        .map(<[u8]>::to_vec)
        .ok_or(Error::MessageGone)
}

/// Marks message `uid` in `mailbox` read or unread. See [`open_message`] for `uid_validity`.
///
/// # Errors
///
/// Returns an error when the connection fails or the mailbox changed.
pub async fn set_seen(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
    seen: bool,
) -> Result<()> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        select(&mut session, mailbox, uid_validity).await?;
        store_flag(&mut session, uid, "\\Seen", seen).await
    }
    .await;
    logout(session).await;
    result
}

/// Stars message `uid` in `mailbox`, flagging it `\Flagged`, or takes its star away. See
/// [`open_message`] for `uid_validity`.
///
/// # Errors
///
/// As [`set_seen`].
pub async fn set_flagged(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
    flagged: bool,
) -> Result<()> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        select(&mut session, mailbox, uid_validity).await?;
        store_flag(&mut session, uid, "\\Flagged", flagged).await
    }
    .await;
    logout(session).await;
    result
}

/// Marks every message in `mailbox` read. See [`open_message`] for `uid_validity`.
///
/// Returns the mailbox's UIDNEXT when it was selected: what was marked is every message with a
/// UID below it, so mail arriving meanwhile stays unread.
///
/// # Errors
///
/// Returns an error when the connection fails or the mailbox changed.
pub async fn mark_all_seen(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
) -> Result<u32> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        let selected = with_timeout(session.select(mailbox)).await?;
        if selected.uid_validity != Some(uid_validity) {
            return Err(Error::UidValidityChanged(mailbox.to_owned()));
        }
        // Without UIDNEXT, which every IMAP4rev1 server sends, mark everything there is.
        let up_to = selected.uid_next.unwrap_or(u32::MAX);
        if selected.exists == 0 || up_to <= 1 {
            return Ok(up_to);
        }
        let range = if up_to == u32::MAX {
            "1:*".to_owned()
        } else {
            format!("1:{}", up_to - 1)
        };
        // Checked: the crate's own STORE drops a refusal, as if it were done.
        with_timeout(
            session.run_command_and_check_ok(format!("UID STORE {range} +FLAGS.SILENT (\\Seen)")),
        )
        .await?;
        Ok(up_to)
    }
    .await;
    logout(session).await;
    result
}

/// Moves message `uid` from `mailbox` to the account's mailbox `to`, marked with `verdict` if
/// any. See [`open_message`] for `uid_validity`. A message no longer in `mailbox` is left alone,
/// and that isn't an error.
///
/// Uses MOVE (RFC 6851), or else COPY, flags the original `\Deleted` and expunges just it
/// (UIDPLUS, RFC 4315). A server with neither is refused: a plain EXPUNGE would also remove
/// every other message flagged `\Deleted` in the mailbox.
///
/// # Errors
///
/// Returns an error when the connection fails, the mailbox changed, the server can't move
/// messages, or it refused to.
pub async fn move_message(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
    to: &str,
    verdict: Option<Verdict>,
) -> Result<()> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        let capabilities = with_timeout(session.capabilities()).await?;
        select(&mut session, mailbox, uid_validity).await?;
        move_selected(&mut session, &capabilities, &uid.to_string(), to, verdict).await
    }
    .await;
    logout(session).await;
    result
}

/// Moves message `uid` from `mailbox` to the account's Snoozed mailbox `to`, as [`move_message`].
///
/// `to` is created first when `create` is set. A server saying it exists already isn't an error:
/// the move tells whether it's there.
///
/// # Errors
///
/// As [`move_message`].
pub async fn snooze_message(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    uid_validity: u32,
    uid: u32,
    to: &str,
    create: bool,
) -> Result<()> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        if create {
            match with_timeout(session.create(to)).await {
                Err(Error::Imap(async_imap::error::Error::No(_))) | Ok(()) => {}
                Err(e) => return Err(e),
            }
        }
        let capabilities = with_timeout(session.capabilities()).await?;
        select(&mut session, mailbox, uid_validity).await?;
        move_selected(&mut session, &capabilities, &uid.to_string(), to, None).await
    }
    .await;
    logout(session).await;
    result
}

/// Brings a snoozed message back: finds it in `mailbox` by `message_id`, marks it unread and
/// moves it to `to`. As [`restore_message`] otherwise.
///
/// # Errors
///
/// As [`restore_message`].
pub async fn wake_message(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    message_id: &str,
    to: &str,
) -> Result<Option<(u32, Vec<u32>)>> {
    bring_back(server, credentials, mailbox, message_id, to, true, None).await
}

/// Moves a message back where it was, as when a move is undone: finds it in `mailbox` by
/// `message_id`, as its UID there isn't known, and moves it to `to`, read or unread as it is,
/// marked with `verdict` if any.
///
/// With several copies there, only the one moved there last, with the highest UID, goes back.
///
/// Returns the mailbox's UIDVALIDITY and the UIDs it had there, none if it was no longer there,
/// as when moved elsewhere by hand; or `None` when the server has no `mailbox` that can hold
/// mail, as when it was never created or was deleted, so the message can't be there.
///
/// # Errors
///
/// Returns an error when the connection fails, the server can't move messages, or it refused to.
pub async fn restore_message(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    message_id: &str,
    to: &str,
    verdict: Option<Verdict>,
) -> Result<Option<(u32, Vec<u32>)>> {
    bring_back(server, credentials, mailbox, message_id, to, false, verdict).await
}

/// Finds a message in `mailbox` by `message_id` and moves it to `to`, unread with `unread` set:
/// see [`restore_message`].
async fn bring_back(
    server: &Server,
    credentials: &Credentials,
    mailbox: &str,
    message_id: &str,
    to: &str,
    unread: bool,
    verdict: Option<Verdict>,
) -> Result<Option<(u32, Vec<u32>)>> {
    let mut session = connect(server, credentials).await?;
    let result = async {
        let capabilities = with_timeout(session.capabilities()).await?;
        let selected = match with_timeout(session.select(mailbox)).await {
            // A NO may be passing, as `[UNAVAILABLE]`: only a mailbox the server doesn't list as
            // one that can hold mail is gone, and the snooze tried again otherwise. async-imap
            // sends the pattern as is, so it's quoted, and matched exactly, as it may hold
            // wildcards.
            Err(refused @ Error::Imap(async_imap::error::Error::No(_))) => {
                let listed: Vec<_> = with_timeout(async {
                    session
                        .list(Some(""), Some(&quote(mailbox)))
                        .await?
                        .try_collect()
                        .await
                })
                .await?;
                let holds_mail = |attribute: &NameAttribute<'_>| match attribute {
                    NameAttribute::NoSelect => false,
                    NameAttribute::Extension(a) => !a.eq_ignore_ascii_case("\\NonExistent"),
                    _ => true,
                };
                let there = listed
                    .iter()
                    .any(|n| n.name() == mailbox && n.attributes().iter().all(holds_mail));
                return if there { Err(refused) } else { Ok(None) };
            }
            selected => selected?,
        };
        let uid_validity = selected
            .uid_validity
            .ok_or_else(|| Error::NoUidValidity(mailbox.to_owned()))?;
        let query = format!("HEADER Message-ID {}", quote(&format!("<{message_id}>")));
        let mut uids: Vec<u32> = with_timeout(session.uid_search(query))
            .await?
            .into_iter()
            .collect();
        if uids.is_empty() {
            return Ok(Some((uid_validity, uids)));
        }
        uids.sort_unstable();
        // Moved back, it's the copy moved there last, which has the highest UID: another copy
        // there before stays.
        if !unread {
            uids.drain(..uids.len() - 1);
        }
        let set = uid_set(&uids);
        if unread {
            with_timeout(async {
                session
                    .uid_store(&set, "-FLAGS.SILENT (\\Seen)")
                    .await?
                    .try_for_each(|_fetch| async { Ok(()) })
                    .await
            })
            .await?;
        }
        move_selected(&mut session, &capabilities, &set, to, verdict).await?;
        Ok(Some((uid_validity, uids)))
    }
    .await;
    // Bounded, as the next wake waits for this one: a server gone quiet mustn't hold it up.
    if result.is_ok() {
        let _ignored = tokio::time::timeout(LOGOUT_TIMEOUT, session.logout()).await;
    }
    result
}

/// Moves the messages `uids` (a UID set) of the selected mailbox to `to`: with MOVE (RFC 6851),
/// or else COPY, flagging them `\Deleted` and expunging just them (UIDPLUS, RFC 4315). A server
/// with neither is refused: a plain EXPUNGE would also remove every other message flagged
/// `\Deleted` in the mailbox. Movable, they're marked with `verdict` first, if any.
async fn move_selected(
    session: &mut Session,
    capabilities: &async_imap::types::Capabilities,
    uids: &str,
    to: &str,
    verdict: Option<Verdict>,
) -> Result<()> {
    // Marked only once the move can be done, so a server that can't never learns a verdict.
    if let Some(verdict) = verdict
        && (capabilities.has_str("MOVE") || capabilities.has_str("UIDPLUS"))
    {
        mark_verdict(session, uids, verdict).await?;
    }
    if capabilities.has_str("MOVE") {
        with_timeout(session.uid_mv(uids, to)).await
    } else if capabilities.has_str("UIDPLUS") {
        with_timeout(session.uid_copy(uids, to)).await?;
        // Checked: the crate's own STORE and EXPUNGE drop a refusal, as if the original were
        // gone.
        with_timeout(
            session.run_command_and_check_ok(format!("UID STORE {uids} +FLAGS.SILENT (\\Deleted)")),
        )
        .await?;
        with_timeout(session.run_command_and_check_ok(format!("UID EXPUNGE {uids}"))).await
    } else {
        Err(Error::CantMove)
    }
}

async fn select(session: &mut Session, mailbox: &str, uid_validity: u32) -> Result<()> {
    let selected = with_timeout(session.select(mailbox)).await?;
    if selected.uid_validity == Some(uid_validity) {
        Ok(())
    } else {
        Err(Error::UidValidityChanged(mailbox.to_owned()))
    }
}

/// Adds `flag` to message `uid` of the selected mailbox, or with `on` unset, takes it away.
/// Checked: the crate's own STORE drops a refusal, as if it were done.
async fn store_flag(session: &mut Session, uid: u32, flag: &str, on: bool) -> Result<()> {
    let change = if on { '+' } else { '-' };
    with_timeout(
        session.run_command_and_check_ok(format!("UID STORE {uid} {change}FLAGS.SILENT ({flag})")),
    )
    .await
}

/// Reads a whole RFC 5322 message. What can't be parsed is left empty.
fn parse_body(raw: &[u8]) -> Body {
    let Some(message) = MessageParser::default().parse(raw) else {
        return Body::default();
    };
    let addresses = |list: Option<mail_parser::AddressList<'_>>| -> Vec<Address> {
        list.map(|l| {
            l.mailboxes()
                .map(|m| Address {
                    name: m.name().map(str::to_owned),
                    email: m.address().map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default()
    };
    Body {
        to: addresses(message.to()),
        cc: addresses(message.cc()),
        reply_to: addresses(message.reply_to()),
        references: message
            .references()
            .map(|ids| ids.iter().map(str::to_owned).collect())
            .unwrap_or_default(),
        html: html_body(&message),
        text: message
            .text_bodies()
            .collect::<Vec<_>>()
            .join("\n\n")
            .trim_end()
            .to_owned(),
        attachments: message
            .attachments()
            .map(|a| {
                // Without control characters, such as the separator the store keeps the list
                // with, which would split one name into several.
                a.attachment_name().map_or_else(
                    || UNNAMED_ATTACHMENT.to_owned(),
                    |name| name.replace(char::is_control, " "),
                )
            })
            .collect(),
    }
}

/// One of a message's attachments, as it is once decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// The file name the sender gave it, if any.
    pub name: Option<String>,
    /// Its MIME type, such as `application/pdf`, lowercase, if it says.
    pub mime_type: Option<String>,
    /// Its content, transfer encoding undone.
    pub data: Vec<u8>,
}

/// Attachment `index` of a whole RFC 5322 message, counted as [`Body::attachments`] lists them;
/// `None` when it has no such attachment or can't be parsed.
#[must_use]
pub fn attachment(raw: &[u8], index: usize) -> Option<Attachment> {
    let message = MessageParser::default().parse(raw)?;
    let part = message.attachments().nth(index)?;
    Some(Attachment {
        name: part.attachment_name().map(str::to_owned),
        mime_type: part.content_type().map(|t| {
            t.subtype()
                .map_or_else(
                    || t.ctype().to_owned(),
                    |sub| format!("{}/{sub}", t.ctype()),
                )
                .to_ascii_lowercase()
        }),
        data: part.decoded().into_owned(),
    })
}

/// The HTML parts of the body, joined, if any are HTML: a message with only text has none, as
/// converting its text to HTML adds nothing.
fn html_body(message: &mail_parser::Message<'_>) -> Option<String> {
    let has_html = message
        .html_body()
        .any(|part| matches!(part.kind(), mail_parser::PartKind::Html));
    has_html.then(|| message.html_bodies().collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn moves_into_junk_are_spam_and_out_of_it_are_not() {
        use super::Verdict;
        use postden_core::message::Role;
        assert_eq!(
            Verdict::of_move(Role::Inbox, Role::Junk),
            Some(Verdict::Junk)
        );
        assert_eq!(
            Verdict::of_move(Role::Other, Role::Junk),
            Some(Verdict::Junk)
        );
        assert_eq!(
            Verdict::of_move(Role::Junk, Role::Inbox),
            Some(Verdict::NotJunk)
        );
        assert_eq!(
            Verdict::of_move(Role::Junk, Role::Archive),
            Some(Verdict::NotJunk)
        );
        assert_eq!(
            Verdict::of_move(Role::Junk, Role::Trash),
            None,
            "deleted spam"
        );
        assert_eq!(Verdict::of_move(Role::Inbox, Role::Archive), None);
        assert_eq!(Verdict::of_move(Role::Inbox, Role::Trash), None);
    }

    use super::*;

    #[test]
    fn plain_text_and_recipients_are_read() {
        let raw = b"From: Ada <ada@example.com>\r\n\
            To: Me <me@example.com>, bob@example.com\r\n\
            Cc: =?UTF-8?Q?Ren=C3=A9?= <rene@example.com>\r\n\
            Subject: hi\r\n\r\n\
            Hello there.\r\n";
        let body = parse_body(raw);
        assert_eq!(
            body.to,
            vec![
                Address {
                    name: Some("Me".into()),
                    email: Some("me@example.com".into())
                },
                Address {
                    name: None,
                    email: Some("bob@example.com".into())
                },
            ]
        );
        assert_eq!(body.cc[0].name.as_deref(), Some("René"));
        assert_eq!(body.text, "Hello there.");
        assert_eq!(body.html, None, "plain text has no HTML");
        assert_eq!(body.attachments, Vec::<String>::new());
        assert_eq!(body.reply_to, Vec::<Address>::new());
        assert_eq!(body.references, Vec::<String>::new());
    }

    #[test]
    fn reply_to_and_references_are_read() {
        let raw = b"From: ada@example.com\r\n\
            Reply-To: List <list@example.com>\r\n\
            References: <a@example.com> <b@example.com>\r\n\r\n\
            Hi\r\n";
        let body = parse_body(raw);
        assert_eq!(body.reply_to[0].email.as_deref(), Some("list@example.com"));
        assert_eq!(body.references, vec!["a@example.com", "b@example.com"]);
    }

    #[test]
    fn html_only_mail_is_shown_as_text_and_attachments_are_listed() {
        let raw = b"From: ada@example.com\r\n\
            Content-Type: multipart/mixed; boundary=b\r\n\r\n\
            --b\r\n\
            Content-Type: text/html\r\n\r\n\
            <p>Hello <b>there</b></p>\r\n\
            --b\r\n\
            Content-Type: application/pdf\r\n\
            Content-Disposition: attachment; filename=report.pdf\r\n\r\n\
            %PDF\r\n\
            --b--\r\n";
        let body = parse_body(raw);
        assert!(body.text.contains("Hello there"), "got {:?}", body.text);
        assert!(!body.text.contains('<'), "got {:?}", body.text);
        assert_eq!(
            body.html.as_deref().map(str::trim),
            Some("<p>Hello <b>there</b></p>")
        );
        assert_eq!(body.attachments, vec!["report.pdf".to_owned()]);
    }

    #[test]
    fn attachments_are_decoded_in_the_order_listed() {
        let raw = b"From: ada@example.com\r\n\
            Content-Type: multipart/mixed; boundary=b\r\n\r\n\
            --b\r\n\
            Content-Type: text/plain\r\n\r\n\
            Hi\r\n\
            --b\r\n\
            Content-Type: text/plain; name=notes.txt\r\n\
            Content-Disposition: attachment\r\n\r\n\
            first\r\n\
            --b\r\n\
            Content-Type: Image/PNG\r\n\
            Content-Disposition: attachment\r\n\
            Content-Transfer-Encoding: base64\r\n\r\n\
            iVBORw==\r\n\
            --b--\r\n";
        assert_eq!(
            parse_body(raw).attachments,
            vec!["notes.txt".to_owned(), UNNAMED_ATTACHMENT.to_owned()]
        );
        let notes = attachment(raw, 0).expect("the first");
        assert_eq!(notes.name.as_deref(), Some("notes.txt"));
        assert_eq!(notes.mime_type.as_deref(), Some("text/plain"));
        assert_eq!(notes.data, b"first");
        let image = attachment(raw, 1).expect("the second");
        assert_eq!(image.name, None);
        assert_eq!(image.mime_type.as_deref(), Some("image/png"));
        assert_eq!(image.data, b"\x89PNG");
        assert_eq!(attachment(raw, 2), None);
    }

    #[test]
    fn control_characters_in_attachment_names_are_spaces() {
        let raw = b"From: ada@example.com\r\n\
            Content-Type: multipart/mixed; boundary=b\r\n\r\n\
            --b\r\n\
            Content-Type: text/plain\r\n\
            Content-Disposition: attachment; filename*=utf-8''a%1Eb%0A.txt\r\n\r\n\
            x\r\n\
            --b--\r\n";
        assert_eq!(parse_body(raw).attachments, vec!["a b .txt".to_owned()]);
    }
}
