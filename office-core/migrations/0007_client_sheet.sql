PRAGMA foreign_keys = ON;

-- The client sheet: what a defender keeps on one page per client.
--
-- A working public defender's own file is a page per person: flags at the
-- top, a block per cause number with bond, credit and a short account of the
-- facts, and one dated log shared by every cause. This migration gives each of
-- those a home. Everything here is optional -- a sheet with blanks is a sheet,
-- and nothing below makes a field mandatory.
--
-- Retrofitted columns are added by `add_column_if_missing` in Rust before this
-- batch runs, so they are nullable and their shape is enforced forward by
-- triggers:
--
--   clients:  location, uncharged, history
--   matters:  bond, facts_summary, disposition, disposed_on
--   notes:    kind, occurred_on
--
-- A note written before this migration has neither a kind nor a date of its
-- own, and never will: notes are append-only, so there is no backfill. Such a
-- note reads as a memo dated the day it was written.

-- ----- the case log --------------------------------------------------------

CREATE TRIGGER IF NOT EXISTS notes_kind_vocabulary
BEFORE INSERT ON notes
WHEN NEW.kind IS NOT NULL
 AND NEW.kind NOT IN ('court','client','prosecutor','contact','memo','coverage')
BEGIN
    SELECT RAISE(ABORT, 'a log entry is court, client, prosecutor, contact, memo, or coverage');
END;

CREATE TRIGGER IF NOT EXISTS notes_occurred_on_shape
BEFORE INSERT ON notes
WHEN NEW.occurred_on IS NOT NULL
 AND NEW.occurred_on NOT GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
BEGIN
    SELECT RAISE(ABORT, 'a log entry happened on a YYYY-MM-DD date or on no recorded date');
END;

-- The standing instruction for whoever covers a hearing belongs to the person,
-- not to one cause or one setting.
CREATE TRIGGER IF NOT EXISTS notes_coverage_follows_the_client
BEFORE INSERT ON notes
WHEN NEW.kind = 'coverage' AND NEW.client_id IS NULL
BEGIN
    SELECT RAISE(ABORT, 'a coverage note is filed under the client');
END;

CREATE INDEX IF NOT EXISTS idx_notes_kind ON notes(kind) WHERE kind IS NOT NULL;

-- ----- matters -------------------------------------------------------------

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

-- ----- alerts --------------------------------------------------------------
--
-- An alert is a person's own words -- "Habitual eligible", "Immigration" -- not
-- a vocabulary. It is cleared with a name and a date rather than deleted, so
-- that a flag which once governed advice is still on the record.

CREATE TABLE IF NOT EXISTS client_alerts (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL REFERENCES clients(id),
    text TEXT NOT NULL CHECK(length(trim(text)) > 0),
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    cleared_on TEXT
      CHECK(cleared_on IS NULL OR cleared_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    cleared_by_user_id TEXT REFERENCES users(id),
    CHECK((cleared_on IS NULL AND cleared_by_user_id IS NULL)
       OR (cleared_on IS NOT NULL AND cleared_by_user_id IS NOT NULL))
) STRICT;

CREATE TRIGGER IF NOT EXISTS client_alerts_are_never_deleted
BEFORE DELETE ON client_alerts
BEGIN
    SELECT RAISE(ABORT, 'an alert is cleared, never deleted');
END;

CREATE TRIGGER IF NOT EXISTS client_alerts_keep_their_words
BEFORE UPDATE ON client_alerts
WHEN NEW.text <> OLD.text
  OR NEW.client_id <> OLD.client_id
  OR NEW.author_user_id <> OLD.author_user_id
  OR NEW.created_at <> OLD.created_at
  OR OLD.cleared_on IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'an alert can only be cleared, and only once');
END;

CREATE INDEX IF NOT EXISTS idx_client_alerts_live
  ON client_alerts(client_id) WHERE cleared_on IS NULL;

-- ----- custody periods -----------------------------------------------------
--
-- Credit is arithmetic on these rows: the days actually spent held, both ends
-- counted. Nothing here computes earned or good-time credit, which differs by
-- jurisdiction and by offense and is a lawyer's calculation.

CREATE TABLE IF NOT EXISTS custody_periods (
    id TEXT PRIMARY KEY,
    matter_id TEXT NOT NULL REFERENCES matters(id) ON DELETE CASCADE,
    began_on TEXT NOT NULL
      CHECK(began_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    ended_on TEXT
      CHECK(ended_on IS NULL OR ended_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK(ended_on IS NULL OR ended_on >= began_on)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_custody_periods_one_open
  ON custody_periods(matter_id) WHERE ended_on IS NULL;
CREATE INDEX IF NOT EXISTS idx_custody_periods_matter
  ON custody_periods(matter_id, began_on);

-- ----- citations -----------------------------------------------------------
--
-- A pointer from a matter to a passage in its discovery. Both identifiers are
-- bare: this database cannot open the evidence database and never resolves
-- them. Whoever holds both databases open resolves a citation, and reports one
-- the kernel does not hold as broken rather than dropping it.

CREATE TABLE IF NOT EXISTS matter_citations (
    id TEXT PRIMARY KEY,
    matter_id TEXT NOT NULL REFERENCES matters(id) ON DELETE CASCADE,
    evidence_case_id TEXT NOT NULL CHECK(length(trim(evidence_case_id)) > 0),
    node_kind TEXT NOT NULL CHECK(node_kind IN ('content','source')),
    node_id TEXT NOT NULL CHECK(length(trim(node_id)) > 0),
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(matter_id, evidence_case_id, node_kind, node_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_matter_citations_matter
  ON matter_citations(matter_id, created_at);

-- ----- search --------------------------------------------------------------
--
-- A matter is found by its facts, bond and disposition; a client by where they
-- are, what is uncharged, their history and their live alerts. Every trigger
-- that rebuilds a whole document is recreated with the wider text.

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
     WHERE kind = 'matter' AND subject_id = new.id;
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

-- An alias or contact removed, or an alert raised or cleared, rebuilds the
-- client document by touching the client row: one definition of the text
-- instead of one per trigger.
DROP TRIGGER IF EXISTS search_documents_from_alias_delete;
CREATE TRIGGER search_documents_from_alias_delete
AFTER DELETE ON client_aliases BEGIN
    UPDATE clients SET display_name = display_name WHERE id = old.client_id;
END;

DROP TRIGGER IF EXISTS search_documents_from_contact_delete;
CREATE TRIGGER search_documents_from_contact_delete
AFTER DELETE ON client_contacts BEGIN
    UPDATE clients SET display_name = display_name WHERE id = old.client_id;
END;

CREATE TRIGGER IF NOT EXISTS search_documents_from_alert_insert
AFTER INSERT ON client_alerts BEGIN
    UPDATE clients SET display_name = display_name WHERE id = new.client_id;
END;

CREATE TRIGGER IF NOT EXISTS search_documents_from_alert_update
AFTER UPDATE ON client_alerts BEGIN
    UPDATE clients SET display_name = display_name WHERE id = new.client_id;
END;

-- Recompute both kinds of document once, so a database migrated from v6 is
-- indexed the way a new one is. Touching each row runs the triggers above, and
-- re-running this migration cannot double any text.
UPDATE matters SET caption = caption;
UPDATE clients SET display_name = display_name;
