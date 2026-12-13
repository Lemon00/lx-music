"""Exercise the migration SQL from db.rs against isolated in-memory SQLite.

This checks the SQL fixture only, not Rust transaction wiring or the GTK app.
"""
import re
import sqlite3
import unittest
from pathlib import Path


DB_DIR = Path(__file__).resolve().parents[1] / "crates/lx-music-core/src/core"
SOURCE = (DB_DIR / "db.rs").read_text(encoding="utf-8")
SCHEMA_SOURCE = (DB_DIR / "db/migrations.rs").read_text(encoding="utf-8")
SCHEMA = re.search(r'conn\.execute_batch\(\s*"(.*?)"\s*,?\s*\)',
                   SCHEMA_SOURCE[SCHEMA_SOURCE.index("fn initialize"):], re.S).group(1)
MIGRATION = re.search(
    r'conn\.execute_batch\(\s*"(.*?)"\s*,?\s*\)',
    SOURCE[SOURCE.index("fn migrate_music_order"):], re.S,
).group(1)


class OrderMigrationTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        self.db.executescript(SCHEMA)
        self.db.executemany(
            "INSERT INTO my_list_music_info_order VALUES (?, ?, ?)",
            [("a", "song-b", 10), ("a", "song-a", 10),
             ("a", "song-a", -100), ("b", "song-c", -5)],
        )
        self.db.commit()

    def migrate(self):
        self.db.executescript("BEGIN IMMEDIATE;\n" + MIGRATION + "\nCOMMIT;")

    def rows(self):
        return self.db.execute(
            "SELECT list_id, music_info_id, ord FROM my_list_music_info_order ORDER BY list_id, ord, music_info_id"
        ).fetchall()

    def test_deduplicates_and_renumbers_per_list(self):
        self.migrate()
        expected = [("a", "song-a", 1), ("a", "song-b", 2), ("b", "song-c", 1)]
        self.assertEqual(self.rows(), expected)
        self.assertEqual(self.db.execute(
            "SELECT v FROM kv WHERE k = 'order_migration_v2'"
        ).fetchone(), ("1",))
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute("INSERT INTO my_list_music_info_order VALUES ('a', 'song-a', 9)")
        self.db.rollback()
        self.migrate()
        self.assertEqual(self.rows(), expected)

    def test_failure_rolls_back_deduplication_and_marker(self):
        original = self.rows()
        self.db.executescript(
            "CREATE TRIGGER fail_reorder BEFORE UPDATE ON my_list_music_info_order "
            "BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
        )
        with self.assertRaises(sqlite3.IntegrityError):
            self.migrate()
        self.db.rollback()
        self.assertEqual(self.rows(), original)
        self.assertEqual(self.db.execute(
            "SELECT COUNT(*) FROM kv WHERE k = 'order_migration_v2'"
        ).fetchone()[0], 0)


if __name__ == "__main__":
    unittest.main()
