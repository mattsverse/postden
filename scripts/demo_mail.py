# /// script
# requires-python = ">=3.12,<3.14"
# dependencies = ["pymap==0.36.7", "aiosmtpd==1.4.6"]
# ///
"""Run with uv run scripts/demo_mail.py. Quit Postden to discard the sandbox."""

import imaplib
import os
from contextlib import ExitStack, closing
from datetime import datetime, timedelta, timezone
from email.message import EmailMessage
from email.utils import format_datetime
from pathlib import Path
import sys
import socket
import sqlite3
import subprocess
import tempfile
import time
import uuid

from aiosmtpd.controller import Controller

ROOT = Path(__file__).resolve().parents[1]
HOST = "127.0.0.1"
ACCOUNT = "alex@sandbox.test"
PASSWORD = "demo-only"
RECEIPT = ("Northstar Supply", "orders@northstar.test", "Your order receipt",
           "Thanks for shopping with us. Your order is confirmed and ships tomorrow.")
NOTES = [
    ("Mira Chen", "mira@studio.test", "Review the new sketches?",
     "I have two directions for the cover. Can we take a look together this afternoon?"),
    ("Leon Park", "leon@friends.test", "Saturday on the coast",
     "The forecast looks great. Should we take the early train and meet at the pier?"),
    ("Indigo Books", "events@indigo.test", "A reading in the courtyard",
     "Join us on Thursday for a conversation with this month’s visiting author."),
    ("Nora Patel", "nora@team.test", "Notes from the design review",
     "We agreed to keep the smaller header. I’ll share the revised draft tomorrow."),
]


def free_port():
    with socket.socket() as sock:
        sock.bind((HOST, 0))
        return sock.getsockname()[1]


def connect(server, port):
    for _ in range(100):
        if server.poll() is not None:
            raise RuntimeError("Sandbox IMAP server exited")
        try:
            client = imaplib.IMAP4(HOST, port, timeout=10)
        except ConnectionRefusedError:
            time.sleep(0.05)
            continue
        client.login(ACCOUNT, PASSWORD)
        return client
    raise TimeoutError("Sandbox IMAP server did not start")


def deliver(client, template, number, folder="INBOX", days=0):
    name, address, subject, body = template
    date = datetime.now(timezone.utc) - timedelta(days=days)
    message = EmailMessage()
    message["From"] = f"{name} <{address}>"
    message["To"] = ACCOUNT
    message["Date"] = format_datetime(date)
    message["Message-ID"] = f"<{uuid.uuid4()}@sandbox.test>"
    message["Subject"] = f"{subject} #{number}" if template == RECEIPT else subject
    message.set_content(f"Hi Alex,\n\n{body}\n\n{name}\n\nSandbox message {number}")
    flags = r"(\Seen)" if days else None
    status, data = client.append(folder, flags, date.timestamp(), message.as_bytes())
    if status != "OK":
        raise RuntimeError(data)


class Discard:
    async def handle_DATA(self, server, session, envelope):
        return "250 Discarded by Postden sandbox"


def prepare(app, profile, env, imap, smtp):
    # Let the app create its current schema before adding the one synthetic account.
    subprocess.run([app, "--tree", profile / "empty.json"], env=env, check=True,
                   stderr=subprocess.DEVNULL, timeout=30)
    with closing(sqlite3.connect(profile / "postden.db")) as db, db:
        db.execute("""INSERT INTO accounts
            (id, label, imap_host, imap_port, imap_security, imap_username,
             smtp_host, smtp_port, smtp_security, smtp_username)
            VALUES (?, 'Sandbox', ?, ?, 'none', ?, ?, ?, 'none', ?)""",
                   (ACCOUNT, HOST, imap, ACCOUNT, HOST, smtp, ACCOUNT))
        db.executemany("INSERT OR REPLACE INTO settings VALUES (?, 'false')",
                       [(k,) for k in ("notify_new_mail", "check_updates", "keep_running")])
        db.execute("INSERT INTO autosort_mailboxes VALUES (?, 'Receipts')", (ACCOUNT,))


def main():
    subprocess.run(["cargo", "build", "-p", "postden", "--features", "rune/devtools"], cwd=ROOT, check=True)
    app = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "debug/postden"
    with ExitStack() as stack:
        profile = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="postden-demo-")))
        env = dict(os.environ, POSTDEN_DEMO="1", POSTDEN_DATA_DIR=str(profile),
                   POSTDEN_PASSWORD_COMMAND="echo demo-only")
        port = free_port()
        server = stack.enter_context(subprocess.Popen([
            sys.executable, __file__, "--imap", "--host", HOST, "--port", str(port), "--no-tls",
            "dict", "--demo-user", ACCOUNT, "--demo-password", PASSWORD,
        ]))
        stack.callback(server.terminate)
        client = stack.enter_context(connect(server, port))
        sink = Controller(Discard(), hostname=HOST, port=free_port())
        sink.start()
        stack.callback(sink.stop)
        for folder in ("Receipts", "Archive", "Trash", "Sent", "Junk"):
            client.create(folder)
        for i in range(40):
            deliver(client, RECEIPT, 1000 + i, "Receipts", 45 - i)
            deliver(client, NOTES[i % len(NOTES)], i, days=45 - i)
        prepare(app, profile, env, port, sink.port)
        print(f"Sandbox ready in {profile}", flush=True)
        window = stack.enter_context(subprocess.Popen([app], env=env))
        stack.callback(window.terminate)
        for i in range(1, 100000):
            try:
                window.wait(timeout=8 if i == 1 else 15)
                break
            except subprocess.TimeoutExpired:
                pass
            template = RECEIPT if i % 2 else NOTES[(i // 2) % len(NOTES)]
            deliver(client, template, 2000 + i)
            print(f"Delivered {template[2]}", flush=True)


def serve_imap():
    # Keep strong references until completion. Otherwise asyncio can collect a
    # pending IMAP session during the initial parallel folder sync.
    import asyncio
    from pymap.main import main as start_server

    pending = set()

    def retain(loop, coro, **kwargs):
        task = asyncio.Task(coro, loop=loop, **kwargs)
        pending.add(task)
        task.add_done_callback(pending.discard)
        return task

    class Policy(asyncio.DefaultEventLoopPolicy):
        def new_event_loop(self):
            loop = super().new_event_loop()
            loop.set_task_factory(retain)
            return loop

    asyncio.set_event_loop_policy(Policy())
    start_server()


if __name__ == "__main__":
    if sys.argv[1:2] == ["--imap"]:
        del sys.argv[1]
        serve_imap()
    else:
        main()
