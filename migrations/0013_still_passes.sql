PRAGMA foreign_keys = ON;

-- Which retained stills a visual pass has already looked at.
--
-- A pass over a still usually finds nothing: no readable text, or the model
-- abstains. Nothing is written to `content` for those, and nothing should be
-- (rule 8: silence is not an observation), so "has an observation" cannot
-- stand in for "has been examined". Without this table every such still stays
-- pending and is sent back to the model on every later run.
--
-- This is a work index, like `keyframe_embeddings`: it is not content, not an
-- edge, carries no review state, and no export reads it.
CREATE TABLE IF NOT EXISTS still_passes (
    still_source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    extractor TEXT NOT NULL CHECK(length(extractor) > 0),
    case_id TEXT NOT NULL REFERENCES cases(id),
    -- The pack that looked, kept so a later pack can be told apart from it.
    model_id TEXT NOT NULL,
    model_revision TEXT NOT NULL,
    job_id TEXT NOT NULL,
    examined_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY(still_source_id, extractor)
) STRICT;

CREATE INDEX IF NOT EXISTS still_passes_case_extractor
ON still_passes(case_id, extractor);

CREATE TRIGGER IF NOT EXISTS still_passes_same_case_insert
BEFORE INSERT ON still_passes
WHEN NOT EXISTS (
    SELECT 1 FROM sources s
    WHERE s.id = NEW.still_source_id AND s.case_id = NEW.case_id
)
BEGIN
    SELECT RAISE(ABORT, 'a still pass must belong to the still''s case');
END;

-- Passes that finished before this table existed already named every still
-- they examined in their durable request, so they are read back from there.
INSERT OR IGNORE INTO still_passes
    (still_source_id, extractor, case_id, model_id, model_revision, job_id, examined_at)
SELECT json_extract(still.value, '$.still_source_id'),
       CASE j.profile WHEN 'scene_ocr' THEN 'scene_ocr' ELSE 'vlm_scene' END,
       j.case_id,
       COALESCE(json_extract(j.request_json, '$.profile.ocr.id'),
                json_extract(j.request_json, '$.profile.caption.id'), ''),
       COALESCE(json_extract(j.request_json, '$.profile.ocr.revision'),
                json_extract(j.request_json, '$.profile.caption.revision'), ''),
       j.id,
       COALESCE(j.finished_at, CURRENT_TIMESTAMP)
FROM intake_jobs j, json_each(j.request_json, '$.profile.stills') AS still
WHERE j.profile IN ('scene_ocr', 'vlm_caption')
  AND j.state = 'completed'
  AND EXISTS (
      SELECT 1 FROM sources s
      WHERE s.id = json_extract(still.value, '$.still_source_id')
        AND s.case_id = j.case_id
  );
