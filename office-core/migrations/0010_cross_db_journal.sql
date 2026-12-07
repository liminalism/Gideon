-- Persistent cross-database operation journal for coordinating office.sqlite
-- mutations with an external sibling database (such as evidence.sqlite in
-- unified builds) without introducing cross-database foreign keys or schema
-- coupling.

CREATE TABLE IF NOT EXISTS cross_db_operations (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK(length(trim(kind)) > 0),
    payload_json TEXT NOT NULL CHECK(length(trim(payload_json)) > 0),
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending', 'completed', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
) STRICT;

CREATE INDEX IF NOT EXISTS idx_cross_db_operations_status
    ON cross_db_operations(status, created_at);
