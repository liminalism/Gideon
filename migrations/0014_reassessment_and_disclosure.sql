PRAGMA foreign_keys = ON;

-- Phase 2 kernel refinements:
--   1. Append-only element re-assessment trail (`element_links` table rebuild
--      runs idempotently in Rust right before this SQL batch).
--   2. Protective-order / counsel-only disclosure restriction flags on
--      `productions` and `sources` (columns added via `add_column_if_missing`
--      right before this SQL batch; vocabulary enforced forward below).

-- ----- element_links append-only versioning & invariants -------------------

CREATE UNIQUE INDEX IF NOT EXISTS idx_element_links_supersedes
  ON element_links(supersedes_element_link_id)
  WHERE supersedes_element_link_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_element_links_proposition
  ON element_links(proposition_id);

CREATE INDEX IF NOT EXISTS idx_element_links_pair
  ON element_links(element_id, proposition_id);

CREATE INDEX IF NOT EXISTS idx_elements_charge
  ON elements(charge_id, ordinal);

CREATE TRIGGER IF NOT EXISTS element_links_require_author
BEFORE INSERT ON element_links
WHEN NEW.created_by IS NULL OR length(trim(NEW.created_by)) = 0
BEGIN
    SELECT RAISE(ABORT, 'an element mapping must name the person making it');
END;

CREATE TRIGGER IF NOT EXISTS element_links_same_case_insert
BEFORE INSERT ON element_links
WHEN EXISTS (
   SELECT 1 FROM elements el
   JOIN charges ch ON ch.id = el.charge_id
   JOIN propositions p ON p.id = NEW.proposition_id
   WHERE el.id = NEW.element_id AND ch.case_id <> p.case_id)
BEGIN
    SELECT RAISE(ABORT, 'element mapping must stay inside one case');
END;

CREATE TRIGGER IF NOT EXISTS element_links_supersedes_same_pair
BEFORE INSERT ON element_links
WHEN NEW.supersedes_element_link_id IS NOT NULL
 AND EXISTS (
   SELECT 1 FROM element_links prior
   WHERE prior.id = NEW.supersedes_element_link_id
     AND (prior.element_id <> NEW.element_id OR prior.proposition_id <> NEW.proposition_id))
BEGIN
    SELECT RAISE(ABORT, 'a revised element assessment must target the same element and proposition');
END;

-- Rule 22 preserved: at most one CURRENT (unsuperseded) assessment per
-- (element_id, proposition_id). A revision names `supersedes_element_link_id`
-- pointing to the prior current row, retiring it atomically.
CREATE TRIGGER IF NOT EXISTS element_links_one_current_mapping
BEFORE INSERT ON element_links
WHEN EXISTS (
   SELECT 1 FROM element_links existing
   WHERE existing.element_id = NEW.element_id
     AND existing.proposition_id = NEW.proposition_id
     AND existing.id <> COALESCE(NEW.supersedes_element_link_id, '')
     AND NOT EXISTS (
       SELECT 1 FROM element_links later
       WHERE later.supersedes_element_link_id = existing.id
     ))
BEGIN
    SELECT RAISE(ABORT, 'a proposition already has a current assessment on this element; supersede it instead');
END;

CREATE TRIGGER IF NOT EXISTS element_links_are_append_only_no_update
BEFORE UPDATE ON element_links
BEGIN
    SELECT RAISE(ABORT, 'element assessments are append-only; supersede the current mapping to re-assess');
END;

CREATE TRIGGER IF NOT EXISTS element_links_are_append_only_no_delete
BEFORE DELETE ON element_links
BEGIN
    SELECT RAISE(ABORT, 'element assessments are append-only and cannot be deleted');
END;

CREATE VIEW IF NOT EXISTS current_element_links AS
SELECT link.*
FROM element_links link
WHERE NOT EXISTS (
    SELECT 1 FROM element_links later
    WHERE later.supersedes_element_link_id = link.id
);

-- ----- disclosure restrictions (protective orders / redaction tiers) -------

CREATE TRIGGER IF NOT EXISTS productions_disclosure_restriction_insert
BEFORE INSERT ON productions
WHEN NEW.disclosure_restriction NOT IN ('unrestricted','redact_before_client_copy','counsel_only_protective_order')
BEGIN
    SELECT RAISE(ABORT, 'invalid production disclosure_restriction');
END;

CREATE TRIGGER IF NOT EXISTS productions_disclosure_restriction_update
BEFORE UPDATE OF disclosure_restriction ON productions
WHEN NEW.disclosure_restriction NOT IN ('unrestricted','redact_before_client_copy','counsel_only_protective_order')
BEGIN
    SELECT RAISE(ABORT, 'invalid production disclosure_restriction');
END;

CREATE TRIGGER IF NOT EXISTS sources_disclosure_restriction_insert
BEFORE INSERT ON sources
WHEN NEW.disclosure_restriction NOT IN ('unrestricted','redact_before_client_copy','counsel_only_protective_order')
BEGIN
    SELECT RAISE(ABORT, 'invalid source disclosure_restriction');
END;

CREATE TRIGGER IF NOT EXISTS sources_disclosure_restriction_update
BEFORE UPDATE OF disclosure_restriction ON sources
WHEN NEW.disclosure_restriction NOT IN ('unrestricted','redact_before_client_copy','counsel_only_protective_order')
BEGIN
    SELECT RAISE(ABORT, 'invalid source disclosure_restriction');
END;
