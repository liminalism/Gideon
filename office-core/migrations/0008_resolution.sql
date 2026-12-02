PRAGMA foreign_keys = ON;

-- Case resolution, structured judgments, count-level dispositions, appeal rights
-- advice, and complete office-search trigger coverage.
--
-- Table rebuilds that widen CHECK constraints on `matters.status` and
-- `matter_links.relation` run idempotently in Rust (`OfficeStore::migrate`)
-- immediately before this SQL batch.

-- Ensure matters triggers exist after any table rebuild.
CREATE TRIGGER IF NOT EXISTS matters_require_author
BEFORE INSERT ON matters
WHEN NEW.author_user_id IS NULL OR length(trim(NEW.author_user_id)) = 0
BEGIN
    SELECT RAISE(ABORT, 'a matter must name the person who opened it');
END;

CREATE TRIGGER IF NOT EXISTS matters_author_is_immutable
BEFORE UPDATE ON matters
WHEN NEW.author_user_id <> OLD.author_user_id OR NEW.created_at <> OLD.created_at
BEGIN
    SELECT RAISE(ABORT, 'who opened a record, and when, cannot be rewritten');
END;

CREATE TRIGGER IF NOT EXISTS matters_disposed_on_shape_on_insert
BEFORE INSERT ON matters
WHEN NEW.disposed_on IS NOT NULL
 AND NEW.disposed_on NOT GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
BEGIN
    SELECT RAISE(ABORT, 'a matter was disposed on a YYYY-MM-DD date or on no recorded date');
END;

CREATE TRIGGER IF NOT EXISTS matters_disposed_on_shape_on_update
BEFORE UPDATE OF disposed_on ON matters
WHEN NEW.disposed_on IS NOT NULL
 AND NEW.disposed_on NOT GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
BEGIN
    SELECT RAISE(ABORT, 'a matter was disposed on a YYYY-MM-DD date or on no recorded date');
END;

-- ----- structured judgments & count-by-count dispositions ------------------
--
-- Append-only versioned like `notes`: an amended judgment supersedes the prior
-- version rather than silently overwriting the original record of sentencing
-- and appeal-rights consultation.

CREATE TABLE IF NOT EXISTS judgments (
    id TEXT PRIMARY KEY,
    matter_id TEXT NOT NULL REFERENCES matters(id) ON DELETE CASCADE,
    entered_on TEXT NOT NULL
      CHECK(entered_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    summary TEXT,
    incarceration_imposed TEXT,
    incarceration_suspended TEXT,
    sentence_concurrency TEXT NOT NULL DEFAULT 'not_applicable'
      CHECK(sentence_concurrency IN ('not_applicable','concurrent','consecutive','mixed')),
    concurrent_with_matter_id TEXT REFERENCES matters(id) ON DELETE SET NULL,
    credit_granted_days INTEGER
      CHECK(credit_granted_days IS NULL OR credit_granted_days >= 0),
    supervision_term TEXT,
    supervision_ends_on TEXT
      CHECK(supervision_ends_on IS NULL OR supervision_ends_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    fines_and_costs TEXT,
    restitution TEXT,
    diversion_review_on TEXT
      CHECK(diversion_review_on IS NULL OR diversion_review_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    collateral_terms TEXT,
    appeal_rights_advised_on TEXT
      CHECK(appeal_rights_advised_on IS NULL OR appeal_rights_advised_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    appeal_client_election TEXT
      CHECK(appeal_client_election IS NULL OR appeal_client_election IN ('requested_appeal','declined_in_writing','undecided')),
    appeal_advice_notes TEXT,
    version INTEGER NOT NULL DEFAULT 1 CHECK(version >= 1),
    supersedes_judgment_id TEXT REFERENCES judgments(id),
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK(concurrent_with_matter_id IS NULL OR concurrent_with_matter_id <> matter_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_judgments_supersedes
  ON judgments(supersedes_judgment_id) WHERE supersedes_judgment_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_judgments_matter
  ON judgments(matter_id, version);

CREATE TRIGGER IF NOT EXISTS judgments_are_append_only_no_update
BEFORE UPDATE ON judgments
BEGIN
    SELECT RAISE(ABORT, 'a judgment is append-only; record an amended judgment superseding it');
END;

CREATE TRIGGER IF NOT EXISTS judgments_are_append_only_no_delete
BEFORE DELETE ON judgments
BEGIN
    SELECT RAISE(ABORT, 'a judgment cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS judgments_supersede_same_matter
BEFORE INSERT ON judgments
WHEN NEW.supersedes_judgment_id IS NOT NULL
 AND (SELECT matter_id FROM judgments WHERE id = NEW.supersedes_judgment_id) <> NEW.matter_id
BEGIN
    SELECT RAISE(ABORT, 'a superseding judgment must belong to the same matter');
END;

CREATE VIEW IF NOT EXISTS current_judgments AS
SELECT j.*
FROM judgments j
WHERE NOT EXISTS (
    SELECT 1 FROM judgments later WHERE later.supersedes_judgment_id = j.id
);

CREATE TABLE IF NOT EXISTS count_dispositions (
    id TEXT PRIMARY KEY,
    judgment_id TEXT NOT NULL REFERENCES judgments(id) ON DELETE CASCADE,
    count_ordinal INTEGER NOT NULL CHECK(count_ordinal >= 1),
    count_label TEXT NOT NULL CHECK(length(trim(count_label)) > 0),
    original_statute TEXT,
    original_grade TEXT,
    amended_statute TEXT,
    amended_grade TEXT,
    manner TEXT NOT NULL
      CHECK(manner IN (
        'dismissed_pre_trial','nolle_pros','diversion_deferred',
        'plea_guilty','plea_no_contest','alford_plea',
        'bench_acquittal','bench_conviction',
        'jury_acquittal','jury_conviction','mistrial'
      )),
    sentence_terms TEXT,
    notes TEXT,
    UNIQUE(judgment_id, count_ordinal)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_count_dispositions_judgment
  ON count_dispositions(judgment_id, count_ordinal);

CREATE TRIGGER IF NOT EXISTS count_dispositions_are_append_only_no_update
BEFORE UPDATE ON count_dispositions
BEGIN
    SELECT RAISE(ABORT, 'a count disposition is immutable once recorded on a judgment');
END;

CREATE TRIGGER IF NOT EXISTS count_dispositions_are_append_only_no_delete
BEFORE DELETE ON count_dispositions
BEGIN
    SELECT RAISE(ABORT, 'a count disposition cannot be deleted');
END;

-- ----- complete office search trigger coverage -----------------------------
--
-- 0007 widened the UPDATE triggers on `matters` and `clients` without updating
-- their INSERT triggers, leaving newly inserted rows unindexed on sheet fields
-- until a subsequent UPDATE. Recreate INSERT, UPDATE, and DELETE triggers so
-- `search_documents` stays exact from the moment a row is created.

DROP TRIGGER IF EXISTS search_documents_from_matter_insert;
CREATE TRIGGER search_documents_from_matter_insert
AFTER INSERT ON matters BEGIN
    INSERT INTO search_documents (id, kind, subject_id, title, text)
    VALUES (
        new.id,
        'matter',
        new.id,
        new.caption,
        new.caption || ' ' || COALESCE(new.court_number, '') || ' '
          || COALESCE(new.charge_summary, '') || ' '
          || COALESCE((SELECT display_name FROM clients WHERE id = new.client_id), '')
          || ' ' || COALESCE(new.bond, '')
          || ' ' || COALESCE(new.facts_summary, '')
          || ' ' || COALESCE(new.disposition, '')
    )
    ON CONFLICT(kind, subject_id) DO UPDATE
      SET title = excluded.title, text = excluded.text;
END;

DROP TRIGGER IF EXISTS search_documents_from_matter_update;
CREATE TRIGGER search_documents_from_matter_update
AFTER UPDATE ON matters BEGIN
    UPDATE search_documents
       SET title = new.caption,
           text = new.caption || ' ' || COALESCE(new.court_number, '') || ' '
                    || COALESCE(new.charge_summary, '') || ' '
                    || COALESCE((SELECT display_name FROM clients WHERE id = new.client_id), '')
                    || ' ' || COALESCE(new.bond, '')
                    || ' ' || COALESCE(new.facts_summary, '')
                    || ' ' || COALESCE(new.disposition, '')
                    || ' ' || COALESCE((SELECT COALESCE(j.summary, '') || ' '
                                              || COALESCE(j.collateral_terms, '')
                                          FROM current_judgments j
                                         WHERE j.matter_id = new.id
                                         LIMIT 1), '')
     WHERE kind = 'matter' AND subject_id = new.id;
END;

DROP TRIGGER IF EXISTS search_documents_from_matter_delete;
CREATE TRIGGER search_documents_from_matter_delete
AFTER DELETE ON matters BEGIN
    DELETE FROM search_documents WHERE kind = 'matter' AND subject_id = old.id;
END;

DROP TRIGGER IF EXISTS search_documents_from_judgment_insert;
CREATE TRIGGER search_documents_from_judgment_insert
AFTER INSERT ON judgments BEGIN
    UPDATE matters SET caption = caption WHERE id = new.matter_id;
END;

DROP TRIGGER IF EXISTS search_documents_from_client_insert;
CREATE TRIGGER search_documents_from_client_insert
AFTER INSERT ON clients BEGIN
    INSERT INTO search_documents (id, kind, subject_id, title, text)
    VALUES (
        new.id,
        'client',
        new.id,
        new.display_name,
        new.display_name || ' ' || COALESCE(new.date_of_birth, '') || ' '
          || COALESCE(new.preferred_language, '') || ' '
          || COALESCE(new.notes, '') || ' '
          || COALESCE(new.location, '') || ' '
          || COALESCE(new.uncharged, '') || ' '
          || COALESCE(new.history, '')
    )
    ON CONFLICT(kind, subject_id) DO UPDATE
      SET title = excluded.title, text = excluded.text;
END;

DROP TRIGGER IF EXISTS search_documents_from_client_update;
CREATE TRIGGER search_documents_from_client_update
AFTER UPDATE ON clients BEGIN
    UPDATE search_documents
       SET title = new.display_name,
           text = new.display_name || ' ' || COALESCE(new.date_of_birth, '') || ' '
                    || COALESCE(new.preferred_language, '') || ' '
                    || COALESCE(new.notes, '') || ' '
                    || COALESCE(new.location, '') || ' '
                    || COALESCE(new.uncharged, '') || ' '
                    || COALESCE(new.history, '') || ' '
                    || COALESCE((SELECT group_concat(text, ' ') FROM client_alerts
                                  WHERE client_id = new.id AND cleared_on IS NULL), '') || ' '
                    || COALESCE((SELECT group_concat(alias, ' ') FROM client_aliases
                                  WHERE client_id = new.id), '') || ' '
                    || COALESCE((SELECT group_concat(value || ' ' || COALESCE(digits, ''), ' ')
                                   FROM client_contacts WHERE client_id = new.id), '')
     WHERE kind = 'client' AND subject_id = new.id;
END;

DROP TRIGGER IF EXISTS search_documents_from_client_rename;
CREATE TRIGGER search_documents_from_client_rename
AFTER UPDATE OF display_name ON clients
WHEN NEW.display_name <> OLD.display_name
BEGIN
    UPDATE matters SET caption = caption WHERE client_id = new.id;
END;

DROP TRIGGER IF EXISTS search_documents_from_client_delete;
CREATE TRIGGER search_documents_from_client_delete
AFTER DELETE ON clients BEGIN
    DELETE FROM search_documents WHERE kind = 'client' AND subject_id = old.id;
END;

-- Recompute existing search documents once so migrated databases are synced.
UPDATE matters SET caption = caption;
UPDATE clients SET display_name = display_name;
