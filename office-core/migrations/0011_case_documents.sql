-- Ordinary non-evidence case documents (motions, court orders, correspondence,
-- investigator memoranda, client documents, attorney work product, sentencing
-- materials) with revision history, SHA-256 integrity, privilege defaults, and
-- FTS5 native-text search — structurally separate from evidence discovery.

CREATE TABLE IF NOT EXISTS case_documents (
    id TEXT PRIMARY KEY,
    matter_id TEXT NOT NULL REFERENCES matters(id),
    title TEXT NOT NULL CHECK(length(trim(title)) > 0),
    category TEXT NOT NULL DEFAULT 'attorney_work_product'
        CHECK(category IN (
            'motion',
            'court_order',
            'correspondence',
            'investigator_memo',
            'client_document',
            'attorney_work_product',
            'sentencing',
            'other'
        )),
    is_privileged INTEGER NOT NULL DEFAULT 1 CHECK(is_privileged IN (0, 1)),
    document_date TEXT
        CHECK(document_date IS NULL OR document_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
    notes TEXT,
    linked_appearance_id TEXT REFERENCES appearances(id),
    linked_note_id TEXT REFERENCES notes(id),
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX IF NOT EXISTS idx_case_documents_matter
    ON case_documents(matter_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS case_document_revisions (
    id TEXT PRIMARY KEY,
    document_id TEXT NOT NULL REFERENCES case_documents(id),
    revision_number INTEGER NOT NULL CHECK(revision_number >= 1),
    original_filename TEXT NOT NULL CHECK(length(trim(original_filename)) > 0),
    stored_path TEXT NOT NULL CHECK(length(trim(stored_path)) > 0),
    storage_mode TEXT NOT NULL DEFAULT 'copy' CHECK(storage_mode IN ('copy', 'link')),
    sha256 TEXT NOT NULL CHECK(length(trim(sha256)) = 64),
    byte_length INTEGER NOT NULL CHECK(byte_length >= 0),
    mime_type TEXT NOT NULL,
    page_count INTEGER,
    image_only_pages INTEGER NOT NULL DEFAULT 0 CHECK(image_only_pages >= 0),
    extracted_text TEXT,
    author_user_id TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(document_id, revision_number)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_case_doc_revisions_doc
    ON case_document_revisions(document_id, revision_number DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS case_documents_fts USING fts5(
    document_id UNINDEXED,
    matter_id UNINDEXED,
    title,
    notes,
    original_filename,
    extracted_text,
    tokenize = 'unicode61 remove_diacritics 2'
);
