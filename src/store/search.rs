//! Full-text discovery search, faceted filtering, pagination, and index coverage.

use std::collections::HashMap;

use rusqlite::params;

use crate::{CaseId, Error, Result, SearchHit, Store};

impl Store {
    /// Full-text search over extracted content in one case, ranked by BM25.
    ///
    /// Only extracted content is searched. Advocacy items, annotations, and
    /// decision briefs are privileged, and a search that reached them would be a
    /// way for attorney analysis to surface somewhere that does not know it.
    pub fn search(&self, case_id: &CaseId, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        self.require_case(case_id)?;
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::InvalidSearch(
                "a search needs something to look for".to_owned(),
            ));
        }

        let mut statement = self.connection.prepare_cached(
            "SELECT c.id, c.kind,
                    snippet(content_search, 0, '[', ']', '…', 16),
                    c.text, src.logical_name, seg.locator, c.review_state, c.machine_generated
             FROM content_search
             JOIN content c ON c.rowid = content_search.rowid
             JOIN source_segments seg ON seg.id = c.segment_id
             JOIN sources src ON src.id = seg.source_id
             WHERE content_search MATCH ?1 AND c.case_id = ?2
             ORDER BY bm25(content_search), c.id
             LIMIT ?3",
        )?;
        let hits = statement
            .query_map(params![query, case_id.0, limit], |row| {
                Ok(SearchHit {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    excerpt: row.get(2)?,
                    text: row.get(3)?,
                    source: row.get(4)?,
                    locator: row.get(5)?,
                    review_state: row.get(6)?,
                    machine_generated: row.get(7)?,
                    bears_on: Vec::new(),
                })
            })
            .map_err(|error| unreadable_query(query, error))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| unreadable_query(query, error))?;

        let mut links = self.connection.prepare_cached(
            "SELECT e.source_id, e.relation || ': ' || p.text
             FROM edges e
             JOIN propositions p ON p.id = e.target_id AND p.case_id = e.case_id
             WHERE e.case_id = ?1 AND e.source_kind = 'content'
               AND e.target_kind = 'proposition' AND e.review_state <> 'rejected'
             ORDER BY e.source_id, e.relation, p.text",
        )?;
        let mut by_content: HashMap<String, Vec<String>> = HashMap::new();
        for row in links.query_map([&case_id.0], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (content_id, description) = row?;
            by_content.entry(content_id).or_default().push(description);
        }

        Ok(hits
            .into_iter()
            .map(|mut hit| {
                hit.bears_on = by_content.remove(&hit.id).unwrap_or_default();
                hit
            })
            .collect())
    }
}

pub(crate) fn unreadable_query(query: &str, error: rusqlite::Error) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("fts5") => {
            Error::InvalidSearch(format!("`{query}` is not a readable search: {message}"))
        }
        _ => Error::Database(error),
    }
}
