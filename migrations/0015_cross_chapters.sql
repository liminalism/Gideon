PRAGMA foreign_keys = ON;

-- Privileged Pozner & Dodd Cross-Examination Chapter Builder (§ 10.08).
--
-- Strictly attorney work product:
--   1. Freely editable, insertable, deletable, and reorderable in place during
--      trial prep (tracking `created_by`, `updated_by`, `updated_at`).
--   2. Underlying evidentiary anchors (`content`, `source_segments`,
--      `review_events`) are never modified; `content_id` is optional (`NULL`
--      for framing/setup leading questions) and FK-protected (`ON DELETE RESTRICT`)
--      plus same-case isolated by trigger.
--   3. Structurally isolated from `content_search` (FTS5) and from
--      `ExportAudience::Disclosable` in `Store::export_case`.

CREATE TABLE IF NOT EXISTS cross_chapters (
    id TEXT PRIMARY KEY,
    case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    witness_entity_id TEXT NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK(ordinal > 0),
    title TEXT NOT NULL CHECK(length(trim(title)) > 0),
    goal TEXT,
    created_by TEXT NOT NULL CHECK(length(trim(created_by)) > 0),
    updated_by TEXT NOT NULL CHECK(length(trim(updated_by)) > 0),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX IF NOT EXISTS idx_cross_chapters_witness
  ON cross_chapters(case_id, witness_entity_id, ordinal, id);

CREATE TABLE IF NOT EXISTS cross_chapter_lines (
    id TEXT PRIMARY KEY,
    chapter_id TEXT NOT NULL REFERENCES cross_chapters(id) ON DELETE CASCADE,
    case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK(ordinal > 0),
    leading_statement TEXT NOT NULL CHECK(length(trim(leading_statement)) > 0),
    content_id TEXT REFERENCES content(id) ON DELETE RESTRICT,
    tactic_note TEXT,
    created_by TEXT NOT NULL CHECK(length(trim(created_by)) > 0),
    updated_by TEXT NOT NULL CHECK(length(trim(updated_by)) > 0),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX IF NOT EXISTS idx_cross_chapter_lines_chapter
  ON cross_chapter_lines(chapter_id, ordinal, id);

CREATE INDEX IF NOT EXISTS idx_cross_chapter_lines_content
  ON cross_chapter_lines(content_id) WHERE content_id IS NOT NULL;

CREATE TRIGGER IF NOT EXISTS cross_chapters_same_case_witness_insert
BEFORE INSERT ON cross_chapters
WHEN NOT EXISTS (
    SELECT 1 FROM entities e
    WHERE e.id = NEW.witness_entity_id
      AND e.case_id = NEW.case_id
      AND e.kind = 'person'
)
BEGIN
    SELECT RAISE(ABORT, 'cross chapter witness must be a person entity in the same case');
END;

CREATE TRIGGER IF NOT EXISTS cross_chapters_same_case_witness_update
BEFORE UPDATE OF case_id, witness_entity_id ON cross_chapters
WHEN NOT EXISTS (
    SELECT 1 FROM entities e
    WHERE e.id = NEW.witness_entity_id
      AND e.case_id = NEW.case_id
      AND e.kind = 'person'
)
BEGIN
    SELECT RAISE(ABORT, 'cross chapter witness must be a person entity in the same case');
END;

CREATE TRIGGER IF NOT EXISTS cross_chapter_lines_same_case_insert
BEFORE INSERT ON cross_chapter_lines
WHEN NOT EXISTS (
    SELECT 1 FROM cross_chapters ch
    WHERE ch.id = NEW.chapter_id AND ch.case_id = NEW.case_id
)
  OR (NEW.content_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM content c
      WHERE c.id = NEW.content_id AND c.case_id = NEW.case_id
  ))
BEGIN
    SELECT RAISE(ABORT, 'cross chapter line must match its chapter case and cite content in the same case');
END;

CREATE TRIGGER IF NOT EXISTS cross_chapter_lines_same_case_update
BEFORE UPDATE OF chapter_id, case_id, content_id ON cross_chapter_lines
WHEN NOT EXISTS (
    SELECT 1 FROM cross_chapters ch
    WHERE ch.id = NEW.chapter_id AND ch.case_id = NEW.case_id
)
  OR (NEW.content_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM content c
      WHERE c.id = NEW.content_id AND c.case_id = NEW.case_id
  ))
BEGIN
    SELECT RAISE(ABORT, 'cross chapter line must match its chapter case and cite content in the same case');
END;
