PRAGMA foreign_keys = ON;

-- Office charge templates (`gideon-charge-pack/v1`), customizable Amsterdam/NLADA
-- stage checklists (procedural memory aids only — zero progress scores), and
-- additive resolution/appellate handoff metadata.

-- ----- forward date-shape triggers for appellate handoff metadata -----------

CREATE TRIGGER IF NOT EXISTS matter_links_record_transmitted_insert
BEFORE INSERT ON matter_links
WHEN NEW.record_transmitted_on IS NOT NULL
 AND NEW.record_transmitted_on NOT GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
BEGIN
    SELECT RAISE(ABORT, 'record_transmitted_on must be YYYY-MM-DD when recorded');
END;

CREATE TRIGGER IF NOT EXISTS matter_links_record_transmitted_update
BEFORE UPDATE OF record_transmitted_on ON matter_links
WHEN NEW.record_transmitted_on IS NOT NULL
 AND NEW.record_transmitted_on NOT GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
BEGIN
    SELECT RAISE(ABORT, 'record_transmitted_on must be YYYY-MM-DD when recorded');
END;

-- ----- office charge & pattern-instruction element templates ----------------

CREATE TABLE IF NOT EXISTS charge_templates (
    id TEXT PRIMARY KEY,
    jurisdiction TEXT NOT NULL CHECK(length(trim(jurisdiction)) > 0),
    label TEXT NOT NULL CHECK(length(trim(label)) > 0),
    citation TEXT,
    default_grade TEXT,
    pattern_instruction_ref TEXT,
    effective_from TEXT
      CHECK(effective_from IS NULL
         OR effective_from GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    effective_until TEXT
      CHECK(effective_until IS NULL
         OR effective_until GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    notes TEXT,
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_charge_templates_identity
  ON charge_templates(
      jurisdiction,
      label,
      COALESCE(citation, ''),
      COALESCE(effective_from, '')
  );

CREATE INDEX IF NOT EXISTS idx_charge_templates_lookup
  ON charge_templates(jurisdiction, label);

CREATE TABLE IF NOT EXISTS charge_template_elements (
    id TEXT PRIMARY KEY,
    template_id TEXT NOT NULL REFERENCES charge_templates(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK(ordinal > 0),
    text TEXT NOT NULL CHECK(length(trim(text)) > 0),
    UNIQUE(template_id, ordinal)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_charge_template_elements_template
  ON charge_template_elements(template_id, ordinal);

-- ----- customizable Amsterdam / NLADA procedural stage checklists -----------
--
-- Strictly opt-in, non-blocking procedural memory aids:
--   * No hardcoded item text in SQL CHECK constraints so offices can edit and
--     share local JSON stage packs.
--   * No readiness scores or completion percentages.
--   * Procedural steps only; substantive defense strategy stays in evidence.sqlite.

CREATE TABLE IF NOT EXISTS checklist_stage_templates (
    id TEXT PRIMARY KEY,
    stage_key TEXT NOT NULL CHECK(length(trim(stage_key)) > 0),
    stage_label TEXT NOT NULL CHECK(length(trim(stage_label)) > 0),
    stage_ordinal INTEGER NOT NULL CHECK(stage_ordinal > 0),
    item_ordinal INTEGER NOT NULL CHECK(item_ordinal > 0),
    label TEXT NOT NULL CHECK(length(trim(label)) > 0),
    suggested_mention TEXT
      CHECK(suggested_mention IS NULL
         OR suggested_mention IN ('investigator','socialwork','immigration','supervisor')),
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(stage_key, item_ordinal)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_checklist_stage_templates_order
  ON checklist_stage_templates(stage_ordinal, item_ordinal);

CREATE TABLE IF NOT EXISTS matter_checklist_items (
    id TEXT PRIMARY KEY,
    matter_id TEXT NOT NULL REFERENCES matters(id) ON DELETE CASCADE,
    stage_key TEXT NOT NULL CHECK(length(trim(stage_key)) > 0),
    stage_label TEXT NOT NULL CHECK(length(trim(stage_label)) > 0),
    ordinal INTEGER NOT NULL CHECK(ordinal > 0),
    label TEXT NOT NULL CHECK(length(trim(label)) > 0),
    status TEXT NOT NULL DEFAULT 'open'
      CHECK(status IN ('open','done','not_applicable')),
    note TEXT,
    suggested_mention TEXT
      CHECK(suggested_mention IS NULL
         OR suggested_mention IN ('investigator','socialwork','immigration','supervisor')),
    actor_user_id TEXT NOT NULL REFERENCES users(id),
    updated_on TEXT NOT NULL
      CHECK(updated_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX IF NOT EXISTS idx_matter_checklist_matter
  ON matter_checklist_items(matter_id, stage_key, ordinal);
