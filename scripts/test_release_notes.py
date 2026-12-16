import io
import json
import unittest
from unittest.mock import patch

from release_notes import release_notes

STABLE = """## [0.6.0](https://github.com/example/app/compare/v0.5.0...v0.6.0) (2026-12-12)

### Features

* **compose:** Schedule messages ([abc123](https://github.com/example/app/commit/abc123))
"""
NIGHTLY = """## 0.6.1-nightly.42

* Schedule messages by @someone in https://github.com/example/app/pull/42

**Full Changelog**: https://github.com/example/app/compare/v0.6.0...v0.6.1-nightly.42
"""
HIGHLIGHT = {"source": 1, "sentence": "You can now schedule messages."}


def response(highlights, status="completed", kind="output_text"):
    part = {"type": kind, "text": json.dumps({"highlights": highlights})}
    result = {"status": status, "output": [{"type": "reasoning"}, {"type": "message", "content": [part]}]}
    return io.BytesIO(json.dumps(result).encode())


@patch("release_notes.urlopen")
class ReleaseNotesTests(unittest.TestCase):
    @patch.dict("os.environ", GITHUB_REPOSITORY="example/app")
    @patch("release_notes.subprocess.check_output")
    def test_both_tracks_keep_the_full_list_in_one_html_block(self, markdown, api):
        markdown.return_value = "<ul>\r\n  \r\n<li>Schedule messages</li>\n\n</ul>\n"
        for tag, draft, source in (
            ("v0.6.0", STABLE, "**compose:** Schedule messages"),
            ("v0.6.1-nightly.42", NIGHTLY, "Schedule messages"),
        ):
            with self.subTest(tag=tag):
                api.return_value = response([HIGHLIGHT])
                notes = release_notes(tag, draft, "test")
                request = json.loads(api.call_args.args[0].data)
                self.assertEqual(json.loads(request["input"]), {"1": source})
                self.assertFalse(request["store"])
                heading, details = draft.split("\n\n", 1)
                self.assertEqual(json.loads(markdown.call_args.kwargs["input"])["text"], details.strip())
                self.assertEqual(notes, (
                    f"{heading}\n\n- You can now schedule messages.\n\n"
                    "<details>\n<summary>Full changelog</summary>\n<ul>\n<li>Schedule messages</li>\n</ul>\n</details>"
                ))
                self.assertIsNone(release_notes(tag, notes, "test"), "retry must not nest summaries")

    def test_no_key_or_no_changes_skips_request(self, api):
        self.assertIsNone(release_notes("v0.6.0", STABLE, ""))
        self.assertIsNone(release_notes("v0.6.0", "## 0.6.0", "test"))
        api.assert_not_called()

    def test_no_user_visible_highlights_keeps_draft(self, api):
        api.return_value = response([])
        self.assertIsNone(release_notes("v0.6.0", STABLE, "test"))

    def test_unusable_output_never_yields_a_replacement(self, api):
        for result in (
            response([HIGHLIGHT], status="incomplete"),
            response([HIGHLIGHT], kind="refusal"),
            io.BytesIO(b"invalid JSON"),
            response([HIGHLIGHT | {"source": 2}]),
            response([HIGHLIGHT | {"sentence": "[link](https://example.com)"}]),
            response([HIGHLIGHT | {"sentence": "one\ntwo"}]),
            response([HIGHLIGHT] * 6),
        ):
            api.return_value = result
            with self.assertRaises(ValueError):
                release_notes("v0.6.0", STABLE, "test")
