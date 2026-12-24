#!/usr/bin/env python3
"""Tests for check_migrations.py."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_migrations as cm  # noqa: E402


class Problems(unittest.TestCase):
    def check(self, name: str, sql: str) -> list[str]:
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / name
            p.write_text(sql)
            return cm.problems(p)

    def test_an_index_on_a_new_table_is_fine(self):
        sql = "CREATE TABLE notes (id uuid);\nCREATE INDEX notes_id ON notes (id);\n"
        self.assertEqual(self.check("20270101000000_notes.sql", sql), [])

    def test_an_index_on_an_existing_table_needs_concurrently(self):
        sql = "CREATE INDEX documents_x ON public.documents (tenant_id);\n"
        (msg,) = self.check("20270101000000_x.sql", sql)
        self.assertIn("an index on documents, which already has rows", msg)

    def test_concurrently_needs_no_transaction(self):
        sql = "CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS x ON documents (id);\n"
        (msg,) = self.check("20270101000000_x.sql", sql)
        self.assertIn("needs `-- no-transaction`", msg)
        self.assertEqual(self.check("20270101000000_x.sql", "-- no-transaction\n" + sql), [])

    def test_a_commented_out_index_is_ignored(self):
        sql = "-- CREATE INDEX x ON documents (id);\n/* CREATE INDEX y ON versions (id); */\n"
        self.assertEqual(self.check("20270101000000_x.sql", sql), [])

    def test_only_migrations_after_the_cutoff_are_checked(self):
        with tempfile.TemporaryDirectory() as d:
            Path(d, f"{cm.CUTOFF}_shipped.sql").write_text("CREATE INDEX x ON documents (id);\n")
            self.assertEqual(cm.main(["", d]), 0)
            Path(d, "20991231000000_new.sql").write_text("CREATE INDEX y ON documents (id);\n")
            self.assertEqual(cm.main(["", d]), 1)

    def test_the_repository_passes(self):
        self.assertEqual(cm.main([""]), 0)


if __name__ == "__main__":
    unittest.main()
