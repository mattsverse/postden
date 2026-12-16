from datetime import datetime, timedelta
import unittest
from unittest.mock import patch

from nightly import app_changed, notes, previous

STABLE = "v0.6.0"
CANDIDATE = "v0.6.1-nightly.11"
PUBLISHED = "2026-12-13T10:00:00Z"


class NightlyTests(unittest.TestCase):
    def test_six_hours_from_publication_including_out_of_order_retries(self):
        releases = [
            ("v0.6.1-nightly.10", True, "2026-12-12T23:00:00Z"),
            ("v0.6.1-nightly.9", True, PUBLISHED),
        ]
        due = datetime.fromisoformat(PUBLISHED) + timedelta(hours=6)
        self.assertIsNone(previous(releases, STABLE, CANDIDATE, scheduled_at=due - timedelta(seconds=1)))
        self.assertEqual(previous(releases, STABLE, CANDIDATE, scheduled_at=due), "v0.6.1-nightly.10")
        self.assertEqual(previous(releases, STABLE, CANDIDATE), "v0.6.1-nightly.10")

    def test_first_build_after_stable_starts_new_notes(self):
        releases = [
            ("v0.5.1-nightly.99", True, PUBLISHED),
            (STABLE, False, PUBLISHED),
            ("v0.6.1-rc.12", True, PUBLISHED),
            ("v0.6.1-nightly.13", False, PUBLISHED),
        ]
        self.assertEqual(previous(releases, STABLE, CANDIDATE), STABLE)
        self.assertIsNone(previous([], STABLE, CANDIDATE), "a draft is not a published base")

    def test_retry_cannot_publish_behind_a_newer_nightly_or_stable(self):
        for tag in ("v0.6.1-nightly.12", "v0.10.1-nightly.1", "v0.6.1", "v0.7.0"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                previous([(tag, "-nightly." in tag, PUBLISHED)], STABLE, CANDIDATE)

    @patch.dict("os.environ", GITHUB_REPOSITORY="owner/app")
    @patch("nightly.published", return_value=[("v0.6.1-nightly.10", True, PUBLISHED)])
    @patch("nightly.subprocess.check_output")
    def test_notes_mark_the_build_and_compare_only_with_its_predecessor(self, api, releases):
        api.side_effect = [
            r"""{"body":"## What's Changed\r\n* a fix\n\n**Full Changelog**: https://github.com/owner/app/compare/v0.6.1-nightly.10...v0.6.1-nightly.11"}""",
            "abc123\n",
        ]
        self.assertEqual(notes(CANDIDATE, STABLE), (
            "## 0.6.1-nightly.11\n\n* a fix\n\n"
            "**Full Changelog**: https://github.com/owner/app/compare/abc123...v0.6.1-nightly.11\n\n"
            "[All changes since v0.6.0](https://github.com/owner/app/compare/v0.6.0...v0.6.1-nightly.11)"
        ))
        self.assertIn("previous_tag_name=v0.6.1-nightly.10", api.call_args_list[0].args[0])
        self.assertIn("repos/owner/app/commits/v0.6.1-nightly.10", api.call_args.args[0])
        with self.assertRaises(ValueError):
            notes("v0.6.1-nightly.10", STABLE)

    def test_only_app_changes_ahead_of_the_base_count(self):
        website = [{"filename": name} for name in (
            "web/index.html", "web/package.json",
        )]
        self.assertFalse(app_changed(dict(status="ahead", files=website)))
        mixed = website + [{"filename": "src/main.rs"}]
        self.assertTrue(app_changed(dict(status="ahead", files=mixed)))
        for status in ("identical", "behind", "diverged"):
            self.assertFalse(app_changed(dict(status=status, files=mixed)))
