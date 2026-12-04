PRAGMA foreign_keys = ON;

-- Page-level extraction coverage for PDF and multi-page image documents.
-- Tracks processing progress and search completeness without mutating
-- append-only evidentiary content or review history.
CREATE TABLE IF NOT EXISTS document_pages (
    source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    page_number INTEGER NOT NULL CHECK (page_number >= 1),
    extraction_state TEXT NOT NULL CHECK (
        extraction_state IN (
            'pending',
            'native_text',
            'ocr_complete',
            'no_text',
            'failed',
            'skipped'
        )
    ),
    extraction_method TEXT,
    extractor_version TEXT,
    word_count INTEGER CHECK (word_count IS NULL OR word_count >= 0),
    last_error TEXT,
    processed_at TEXT,
    PRIMARY KEY (source_id, page_number)
) STRICT;

CREATE INDEX IF NOT EXISTS document_pages_case_state
ON document_pages(case_id, extraction_state, source_id, page_number);

CREATE TRIGGER IF NOT EXISTS document_pages_same_case_insert
BEFORE INSERT ON document_pages
WHEN EXISTS (
    SELECT 1 FROM sources s
    WHERE s.id = NEW.source_id AND s.case_id <> NEW.case_id
)
BEGIN
    SELECT RAISE(ABORT, 'document page must belong to the source case');
END;

-- Case-level delivery events separate from physical SHA-256 deduplication.
-- Preserves every production receipt event even when identical bytes arrive
-- in multiple discovery productions.
CREATE TABLE IF NOT EXISTS production_deliveries (
    id TEXT PRIMARY KEY,
    case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    production_id TEXT NOT NULL REFERENCES productions(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    delivered_name TEXT NOT NULL,
    origin_path TEXT,
    parent_archive_source_id TEXT REFERENCES sources(id),
    archive_member_path TEXT,
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    byte_length INTEGER NOT NULL CHECK (byte_length >= 0),
    storage_mode TEXT NOT NULL DEFAULT 'reference'
      CHECK (storage_mode IN ('copy', 'move', 'reference')),
    received_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;

CREATE INDEX IF NOT EXISTS production_deliveries_case_prod
ON production_deliveries(case_id, production_id, received_at, id);

CREATE TRIGGER IF NOT EXISTS production_deliveries_same_case_insert
BEFORE INSERT ON production_deliveries
WHEN EXISTS (
    SELECT 1 FROM sources s
    WHERE s.id = NEW.source_id AND s.case_id <> NEW.case_id
) OR NOT EXISTS (
    SELECT 1 FROM productions p
    WHERE p.id = NEW.production_id AND p.case_id = NEW.case_id
)
BEGIN
    SELECT RAISE(ABORT, 'production delivery must belong to the same case');
END;

-- Persistent bulk discovery intake batches and permanent production receipts.
CREATE TABLE IF NOT EXISTS intake_batches (
    id TEXT PRIMARY KEY,
    case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    production_id TEXT NOT NULL REFERENCES productions(id) ON DELETE CASCADE,
    storage_mode TEXT NOT NULL DEFAULT 'copy'
      CHECK (storage_mode IN ('copy', 'move', 'reference')),
    state TEXT NOT NULL DEFAULT 'queued'
      CHECK (state IN ('queued', 'running', 'paused', 'completed', 'cancelled', 'failed')),
    total_files INTEGER NOT NULL DEFAULT 0 CHECK (total_files >= 0),
    total_bytes INTEGER NOT NULL DEFAULT 0 CHECK (total_bytes >= 0),
    indexed_files INTEGER NOT NULL DEFAULT 0 CHECK (indexed_files >= 0),
    queued_files INTEGER NOT NULL DEFAULT 0 CHECK (queued_files >= 0),
    cataloged_only_files INTEGER NOT NULL DEFAULT 0 CHECK (cataloged_only_files >= 0),
    failed_files INTEGER NOT NULL DEFAULT 0 CHECK (failed_files >= 0),
    pdf_pages_total INTEGER NOT NULL DEFAULT 0 CHECK (pdf_pages_total >= 0),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    finished_at TEXT
) STRICT;

CREATE INDEX IF NOT EXISTS intake_batches_case_state
ON intake_batches(case_id, state, created_at, id);

CREATE TABLE IF NOT EXISTS intake_batch_items (
    id TEXT PRIMARY KEY,
    batch_id TEXT NOT NULL REFERENCES intake_batches(id) ON DELETE CASCADE,
    case_id TEXT NOT NULL REFERENCES cases(id) ON DELETE CASCADE,
    production_id TEXT NOT NULL REFERENCES productions(id) ON DELETE CASCADE,
    original_path TEXT NOT NULL,
    logical_name TEXT NOT NULL,
    modality TEXT NOT NULL,
    byte_length INTEGER NOT NULL DEFAULT 0 CHECK (byte_length >= 0),
    parent_archive_source_id TEXT REFERENCES sources(id),
    archive_member_path TEXT,
    source_id TEXT REFERENCES sources(id),
    state TEXT NOT NULL DEFAULT 'pending'
      CHECK (state IN ('pending', 'processing', 'indexed', 'queued_adapter', 'cataloged_only', 'failed', 'skipped', 'cancelled')),
    sha256 TEXT CHECK (sha256 IS NULL OR length(sha256) = 64),
    storage_path TEXT,
    pdf_page_count INTEGER CHECK (pdf_page_count IS NULL OR pdf_page_count >= 0),
    error TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    processed_at TEXT
) STRICT;

CREATE INDEX IF NOT EXISTS intake_batch_items_batch_state
ON intake_batch_items(batch_id, state, created_at, id);

-- Speeds up source-to-content coverage joins and segment lookups on large cases.
CREATE INDEX IF NOT EXISTS content_case_segment
ON content(case_id, segment_id);

CREATE INDEX IF NOT EXISTS content_segment_id
ON content(segment_id);
