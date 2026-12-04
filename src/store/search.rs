//! Full-text discovery search, faceted filtering, pagination, and index coverage.

use std::collections::HashMap;

use rusqlite::types::{Type, Value};
use rusqlite::{params, params_from_iter};

use crate::{
    CaseId, DocumentHitGroup, DocumentPageStatus, Error, IndexCoverage, Result, SearchFacetCount,
    SearchHit, SearchPage, SearchRequest, Store,
};

/// Tables and joins every search query shares.
const SEARCH_FROM: &str = "FROM content_search
     JOIN content c ON c.rowid = content_search.rowid
     JOIN source_segments seg ON seg.id = c.segment_id
     JOIN sources src ON src.id = seg.source_id
     LEFT JOIN productions prod ON prod.id = src.production_id
     WHERE content_search MATCH ? AND c.case_id = ?";

/// The date a hit is navigated by, preferring an explicit creation time.
const CONTENT_DATE: &str = "COALESCE(c.content_created_at, c.normalized_start, c.raw_time)";

/// Columns returned for one ranked hit.
const SEARCH_HIT_COLUMNS: &str = "SELECT c.id, c.kind,
            snippet(content_search, 0, '[', ']', '…', 24),
            c.text, src.logical_name, seg.locator, c.review_state, c.machine_generated,
            src.id, seg.id, src.production_id, src.source_kind,
            seg.page, seg.bbox_json, seg.start_ms, seg.end_ms,
            COALESCE(c.content_created_at, c.normalized_start, c.raw_time)";

/// One source's index state, derived from integrity, intake, pages, and content
/// in a single set-based pass (avoiding correlated per-source subqueries).
const SOURCE_INDEX_STATUS: &str = "WITH
      job_flags AS (
        SELECT source_id,
               MAX(CASE WHEN state = 'failed' THEN 1 ELSE 0 END) AS has_failed,
               MAX(CASE WHEN state IN ('queued','running','interrupted') THEN 1 ELSE 0 END) AS has_pending
        FROM intake_jobs
        WHERE case_id = ?1
        GROUP BY source_id
      ),
      page_flags AS (
        SELECT source_id,
               MAX(CASE WHEN extraction_state = 'failed' THEN 1 ELSE 0 END) AS has_failed,
               MAX(CASE WHEN extraction_state = 'pending' THEN 1 ELSE 0 END) AS has_pending,
               MAX(CASE WHEN extraction_state IN ('no_text','skipped') THEN 1 ELSE 0 END) AS has_terminal_empty
        FROM document_pages
        WHERE case_id = ?1
        GROUP BY source_id
      ),
      content_sources AS (
        SELECT DISTINCT seg.source_id
        FROM content c
        JOIN source_segments seg ON seg.id = c.segment_id
        WHERE c.case_id = ?1
      )
      SELECT s.id,
        CASE
          WHEN s.integrity_status IN ('unreadable','corrupt','password_protected','missing')
            THEN 'failed'
          WHEN COALESCE(jf.has_failed, 0) = 1 OR COALESCE(pf.has_failed, 0) = 1
            THEN 'failed'
          WHEN COALESCE(pf.has_pending, 0) = 1 OR COALESCE(jf.has_pending, 0) = 1
            THEN 'incomplete'
          WHEN cs.source_id IS NULL AND COALESCE(pf.has_terminal_empty, 0) = 0
            THEN 'incomplete'
          ELSE 'indexed'
        END AS status
      FROM sources s
      LEFT JOIN job_flags jf ON jf.source_id = s.id
      LEFT JOIN page_flags pf ON pf.source_id = s.id
      LEFT JOIN content_sources cs ON cs.source_id = s.id
      WHERE s.case_id = ?1";

impl Store {
    /// Full-text search over extracted content in one case, ranked by BM25.
    ///
    /// Only extracted content is searched. Advocacy items, annotations, and
    /// decision briefs are privileged, and a search that reached them would be a
    /// way for attorney analysis to surface somewhere that does not know it.
    pub fn search(&self, case_id: &CaseId, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        let request = SearchRequest {
            query: query.to_owned(),
            limit,
            ..SearchRequest::default()
        };
        Ok(self.search_page(case_id, &request)?.hits)
    }

    /// Runs a filtered, paginated search and returns facets and coverage with it.
    ///
    /// `total_hits` counts every matching row under the active filters, so a
    /// caller can page without losing the size of the result. The returned hits
    /// are the requested slice only, and proposition links are loaded for those
    /// hits alone rather than for the whole case.
    pub fn search_page(&self, case_id: &CaseId, request: &SearchRequest) -> Result<SearchPage> {
        self.require_case(case_id)?;
        let query = request.query.trim();
        if query.is_empty() {
            return Err(Error::InvalidSearch(
                "a search needs something to look for".to_owned(),
            ));
        }

        let (count_sql, count_values) =
            search_statement("SELECT COUNT(*)", "", case_id, request, true, true);
        let total_hits: i64 = self
            .connection
            .prepare_cached(&count_sql)?
            .query_row(params_from_iter(count_values.iter()), |row| row.get(0))
            .map_err(|error| unreadable_query(query, error))?;

        let (hits_sql, mut hits_values) = search_statement(
            SEARCH_HIT_COLUMNS,
            "ORDER BY bm25(content_search), c.id LIMIT ? OFFSET ?",
            case_id,
            request,
            true,
            true,
        );
        hits_values.push(Value::Integer(i64::from(request.limit)));
        hits_values.push(Value::Integer(i64::from(request.offset)));
        let mut statement = self.connection.prepare_cached(&hits_sql)?;
        let mut hits = statement
            .query_map(params_from_iter(hits_values.iter()), |row| {
                let bbox: Option<String> = row.get(13)?;
                let bounding_box = bbox
                    .map(|json| {
                        serde_json::from_str::<[f64; 4]>(&json).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                13,
                                Type::Text,
                                Box::new(error),
                            )
                        })
                    })
                    .transpose()?;
                let start_ms = row
                    .get::<_, Option<i64>>(14)?
                    .and_then(|value| u64::try_from(value).ok());
                let end_ms = row
                    .get::<_, Option<i64>>(15)?
                    .and_then(|value| u64::try_from(value).ok());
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
                    source_id: row.get(8)?,
                    segment_id: row.get(9)?,
                    production_id: row.get(10)?,
                    source_kind: row.get(11)?,
                    page: row.get(12)?,
                    bounding_box,
                    start_ms,
                    end_ms,
                    content_date: row.get(16)?,
                })
            })
            .map_err(|error| unreadable_query(query, error))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| unreadable_query(query, error))?;
        drop(statement);

        self.attach_bears_on(case_id, &mut hits)?;

        let mut grouped: Vec<DocumentHitGroup> = Vec::new();
        for hit in &hits {
            if let Some(group) = grouped
                .iter_mut()
                .find(|group| group.source_id == hit.source_id)
            {
                group.hit_count += 1;
                group.hits.push(hit.clone());
            } else {
                grouped.push(DocumentHitGroup {
                    source_id: hit.source_id.clone(),
                    source: hit.source.clone(),
                    source_kind: hit.source_kind.clone(),
                    production_id: hit.production_id.clone(),
                    hit_count: 1,
                    hits: vec![hit.clone()],
                });
            }
        }

        let media_facets = self.facet_counts(
            "SELECT src.source_kind, COUNT(*)",
            "GROUP BY src.source_kind ORDER BY src.source_kind",
            case_id,
            request,
            false,
            true,
            query,
        )?;
        let production_facets = self.facet_counts(
            "SELECT COALESCE(src.production_id, ''), COALESCE(prod.label, ''), COUNT(*)",
            "GROUP BY 1, 2 ORDER BY 1, 2",
            case_id,
            request,
            true,
            false,
            query,
        )?;

        Ok(SearchPage {
            query: request.query.clone(),
            total_hits: u64::try_from(total_hits).unwrap_or(0),
            offset: request.offset,
            limit: request.limit,
            hits,
            grouped,
            media_facets,
            production_facets,
            coverage: self.index_coverage(case_id)?,
        })
    }

    /// Loads proposition links for exactly the hits that were returned.
    fn attach_bears_on(&self, case_id: &CaseId, hits: &mut [SearchHit]) -> Result<()> {
        if hits.is_empty() {
            return Ok(());
        }
        let mut sql = String::from(
            "SELECT e.source_id, e.relation || ': ' || p.text
             FROM edges e
             JOIN propositions p ON p.id = e.target_id AND p.case_id = e.case_id
             WHERE e.case_id = ? AND e.source_kind = 'content'
               AND e.target_kind = 'proposition' AND e.review_state <> 'rejected'
               AND e.source_id IN (",
        );
        for index in 0..hits.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push_str(") ORDER BY e.source_id, e.relation, p.text");

        let mut values = Vec::with_capacity(hits.len() + 1);
        values.push(Value::Text(case_id.0.clone()));
        values.extend(hits.iter().map(|hit| Value::Text(hit.id.clone())));

        let mut statement = self.connection.prepare_cached(&sql)?;
        let mut by_content: HashMap<String, Vec<String>> = HashMap::new();
        let rows = statement
            .query_map(params_from_iter(values.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (content_id, description) in rows {
            by_content.entry(content_id).or_default().push(description);
        }
        for hit in hits {
            hit.bears_on = by_content.remove(&hit.id).unwrap_or_default();
        }
        Ok(())
    }

    /// Counts one facet's values while ignoring that facet's own filter.
    fn facet_counts(
        &self,
        select: &str,
        tail: &str,
        case_id: &CaseId,
        request: &SearchRequest,
        include_media: bool,
        include_production: bool,
        query: &str,
    ) -> Result<Vec<SearchFacetCount>> {
        let (sql, values) = search_statement(
            select,
            tail,
            case_id,
            request,
            include_media,
            include_production,
        );
        let mut statement = self.connection.prepare_cached(&sql)?;
        let rows = statement
            .query_map(params_from_iter(values.iter()), |row| {
                let key: String = row.get(0)?;
                let (label, count) = if row.as_ref().column_count() > 2 {
                    (row.get::<_, String>(1)?, row.get::<_, i64>(2)?)
                } else {
                    (key.clone(), row.get::<_, i64>(1)?)
                };
                Ok(SearchFacetCount {
                    key,
                    label,
                    count: u64::try_from(count).unwrap_or(0),
                })
            })
            .map_err(|error| unreadable_query(query, error))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| unreadable_query(query, error))?;
        Ok(rows)
    }

    /// Counts how much of a case's material the search index actually covers.
    pub fn index_coverage(&self, case_id: &CaseId) -> Result<IndexCoverage> {
        self.require_case(case_id)?;

        let mut statement = self.connection.prepare_cached(SOURCE_INDEX_STATUS)?;
        let statuses = statement
            .query_map([&case_id.0], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(statement);

        let mut coverage = IndexCoverage::default();
        for status in statuses {
            coverage.total_sources += 1;
            match status.as_str() {
                "failed" => coverage.failed_sources += 1,
                "incomplete" => coverage.incomplete_sources += 1,
                _ => coverage.indexed_sources += 1,
            }
        }

        let (indexed_pages, pending_pages, failed_pages): (i64, i64, i64) =
            self.connection.query_row(
                "SELECT
                   COALESCE(SUM(CASE WHEN extraction_state IN
                     ('native_text','ocr_complete','no_text') THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN extraction_state = 'pending' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN extraction_state = 'failed' THEN 1 ELSE 0 END), 0)
                 FROM document_pages WHERE case_id = ?1",
                [&case_id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        coverage.indexed_pages = u64::try_from(indexed_pages).unwrap_or(0);
        coverage.pending_pages = u64::try_from(pending_pages).unwrap_or(0);
        coverage.failed_pages = u64::try_from(failed_pages).unwrap_or(0);
        Ok(coverage)
    }

    /// Records or replaces one page's extraction state.
    pub fn upsert_document_page(&self, case_id: &CaseId, page: &DocumentPageStatus) -> Result<()> {
        self.require_case(case_id)?;
        self.connection.execute(
            "INSERT INTO document_pages
               (source_id, case_id, page_number, extraction_state, extraction_method,
                extractor_version, word_count, last_error, processed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(source_id, page_number) DO UPDATE SET
               extraction_state = excluded.extraction_state,
               extraction_method = excluded.extraction_method,
               extractor_version = excluded.extractor_version,
               word_count = excluded.word_count,
               last_error = excluded.last_error,
               processed_at = excluded.processed_at",
            params![
                page.source_id,
                case_id.0,
                i64::from(page.page_number),
                page.extraction_state,
                page.extraction_method,
                page.extractor_version,
                page.word_count.map(i64::from),
                page.last_error,
                page.processed_at,
            ],
        )?;
        Ok(())
    }

    /// Returns every recorded page state for one source, in page order.
    pub fn document_pages(
        &self,
        case_id: &CaseId,
        source_id: &str,
    ) -> Result<Vec<DocumentPageStatus>> {
        self.require_case(case_id)?;
        let mut statement = self.connection.prepare_cached(
            "SELECT source_id, page_number, extraction_state, extraction_method,
                    extractor_version, word_count, last_error, processed_at
             FROM document_pages
             WHERE case_id = ?1 AND source_id = ?2
             ORDER BY page_number",
        )?;
        let pages = statement
            .query_map(params![case_id.0, source_id], |row| {
                Ok(DocumentPageStatus {
                    source_id: row.get(0)?,
                    page_number: row.get(1)?,
                    extraction_state: row.get(2)?,
                    extraction_method: row.get(3)?,
                    extractor_version: row.get(4)?,
                    word_count: row.get(5)?,
                    last_error: row.get(6)?,
                    processed_at: row.get(7)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(pages)
    }

    /// Returns the page numbers of one source still waiting for extraction.
    pub fn pending_document_pages(&self, case_id: &CaseId, source_id: &str) -> Result<Vec<u32>> {
        self.require_case(case_id)?;
        let mut statement = self.connection.prepare_cached(
            "SELECT page_number FROM document_pages
             WHERE case_id = ?1 AND source_id = ?2 AND extraction_state = 'pending'
             ORDER BY page_number",
        )?;
        let pages = statement
            .query_map(params![case_id.0, source_id], |row| row.get::<_, u32>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(pages)
    }
}

/// Builds one search query with the requested filters and their bound values.
///
/// `include_media` and `include_production` let a facet query drop exactly its
/// own filter, so a checkbox count reflects every other active restriction.
fn search_statement(
    select: &str,
    tail: &str,
    case_id: &CaseId,
    request: &SearchRequest,
    include_media: bool,
    include_production: bool,
) -> (String, Vec<Value>) {
    let mut sql = format!("{select} {SEARCH_FROM}");
    let mut values = vec![
        Value::Text(request.query.trim().to_owned()),
        Value::Text(case_id.0.clone()),
    ];

    if include_media && !request.media_types.is_empty() {
        sql.push_str(" AND src.source_kind IN (");
        for (index, media) in request.media_types.iter().enumerate() {
            if index > 0 {
                sql.push(',');
            }
            sql.push('?');
            values.push(Value::Text(media.clone()));
        }
        sql.push(')');
    }
    if include_production {
        if let Some(production) = &request.production_id {
            sql.push_str(" AND src.production_id = ?");
            values.push(Value::Text(production.clone()));
        }
    }
    if let Some(source) = &request.source_id {
        sql.push_str(" AND src.id = ?");
        values.push(Value::Text(source.clone()));
    }
    if let Some(state) = &request.review_state {
        sql.push_str(" AND c.review_state = ?");
        values.push(Value::Text(state.clone()));
    }
    if let Some(from) = &request.date_from {
        sql.push_str(&format!(" AND substr({CONTENT_DATE}, 1, 10) >= ?"));
        values.push(Value::Text(from.clone()));
    }
    if let Some(to) = &request.date_to {
        sql.push_str(&format!(" AND substr({CONTENT_DATE}, 1, 10) <= ?"));
        values.push(Value::Text(to.clone()));
    }

    if !tail.is_empty() {
        sql.push(' ');
        sql.push_str(tail);
    }
    (sql, values)
}

pub(crate) fn unreadable_query(query: &str, error: rusqlite::Error) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("fts5") => {
            Error::InvalidSearch(format!("`{query}` is not a readable search: {message}"))
        }
        _ => Error::Database(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DemoFixture;

    fn hit_and_run() -> (Store, CaseId) {
        let mut store = Store::in_memory().expect("in-memory store");
        let case = DemoFixture::HitAndRun.seed(&mut store).expect("seed");
        (store, case)
    }

    fn page(source_id: &str, page_number: u32, state: &str) -> DocumentPageStatus {
        DocumentPageStatus {
            source_id: source_id.to_owned(),
            page_number,
            extraction_state: state.to_owned(),
            extraction_method: None,
            extractor_version: None,
            word_count: None,
            last_error: None,
            processed_at: None,
        }
    }

    #[test]
    fn a_hit_carries_navigation_identifiers() {
        let (store, case) = hit_and_run();
        let page = store
            .search_page(&case, &SearchRequest::new("sedan"))
            .expect("search");

        let report = page
            .hits
            .iter()
            .find(|hit| hit.source_id == "hr-src-crash-report")
            .expect("a report hit");
        assert_eq!(report.source_kind, "document");
        assert_eq!(report.production_id.as_deref(), Some("hr-prod-initial"));
        assert!(report.segment_id.starts_with("hr-seg-"));
        assert!(report.page == Some(2) || report.page == Some(3));
        let bbox = report.bounding_box.expect("the report segment has a bbox");
        assert!(bbox[2] > bbox[0] && bbox[3] > bbox[1]);
        assert!(report.start_ms.is_none());

        let camera = page
            .hits
            .iter()
            .find(|hit| hit.source_id == "hr-src-camera")
            .expect("a camera hit");
        assert_eq!(camera.source_kind, "video");
        assert_eq!(camera.page, None);
        assert!(camera.start_ms.is_some());
        assert!(camera.end_ms >= camera.start_ms);

        let call_page = store
            .search_page(&case, &SearchRequest::new("ambulance"))
            .expect("search");
        let call = call_page
            .hits
            .iter()
            .find(|hit| hit.source_id == "hr-src-911")
            .expect("a 911 hit");
        assert_eq!(call.content_date.as_deref(), Some("2026-02-27T21:08:00Z"));
    }

    #[test]
    fn pagination_facets_filters_and_grouping_agree() {
        let (store, case) = hit_and_run();
        let first = store
            .search_page(
                &case,
                &SearchRequest {
                    limit: 3,
                    ..SearchRequest::new("the")
                },
            )
            .expect("first page");
        assert_eq!(first.query, "the");
        assert_eq!(first.offset, 0);
        assert_eq!(first.limit, 3);
        assert_eq!(first.hits.len(), 3);
        assert!(first.total_hits > 3, "total is not capped by the page");

        let second = store
            .search_page(
                &case,
                &SearchRequest {
                    offset: 3,
                    ..SearchRequest::new("the")
                },
            )
            .expect("second page");
        assert_ne!(first.hits[0].id, second.hits[0].id);

        let all = store
            .search_page(
                &case,
                &SearchRequest {
                    limit: 100,
                    ..SearchRequest::new("the")
                },
            )
            .expect("all hits");
        assert_eq!(all.hits.len() as u64, all.total_hits);
        assert_eq!(
            all.media_facets
                .iter()
                .map(|facet| facet.count)
                .sum::<u64>(),
            all.total_hits
        );
        assert_eq!(
            all.production_facets
                .iter()
                .map(|facet| facet.count)
                .sum::<u64>(),
            all.total_hits
        );

        let audio = store
            .search_page(
                &case,
                &SearchRequest {
                    media_types: vec!["audio".to_owned()],
                    ..SearchRequest::new("the")
                },
            )
            .expect("audio search");
        assert!(!audio.hits.is_empty());
        assert!(audio.hits.iter().all(|hit| hit.source_kind == "audio"));
        assert!(audio.total_hits < all.total_hits);
        assert_eq!(
            audio.media_facets, all.media_facets,
            "the media facet keeps every media type visible"
        );

        let production = store
            .search_page(
                &case,
                &SearchRequest {
                    production_id: Some("hr-prod-supp".to_owned()),
                    ..SearchRequest::new("the")
                },
            )
            .expect("production search");
        assert!(!production.hits.is_empty());
        assert!(
            production
                .hits
                .iter()
                .all(|hit| hit.production_id.as_deref() == Some("hr-prod-supp"))
        );
        assert_eq!(production.production_facets, all.production_facets);

        let within = store
            .search_page(
                &case,
                &SearchRequest {
                    source_id: Some("hr-src-crash-report".to_owned()),
                    ..SearchRequest::new("the")
                },
            )
            .expect("within-document search");
        assert!(!within.hits.is_empty());
        assert!(
            within
                .hits
                .iter()
                .all(|hit| hit.source_id == "hr-src-crash-report")
        );

        let verified = store
            .search_page(
                &case,
                &SearchRequest {
                    review_state: Some("verified".to_owned()),
                    ..SearchRequest::new("the")
                },
            )
            .expect("review-state search");
        assert!(!verified.hits.is_empty());
        assert!(
            verified
                .hits
                .iter()
                .all(|hit| hit.review_state == "verified")
        );

        assert_eq!(
            all.grouped
                .iter()
                .map(|group| group.hit_count)
                .sum::<usize>(),
            all.hits.len()
        );
        for group in &all.grouped {
            assert_eq!(group.hit_count, group.hits.len());
            assert!(
                group
                    .hits
                    .iter()
                    .all(|hit| hit.source_id == group.source_id)
            );
            assert!(group.hits.iter().all(|hit| hit.source == group.source));
        }
        let mut flattened: Vec<String> = all
            .grouped
            .iter()
            .flat_map(|group| &group.hits)
            .map(|hit| hit.id.clone())
            .collect();
        let mut ranked: Vec<String> = all.hits.iter().map(|hit| hit.id.clone()).collect();
        flattened.sort_unstable();
        ranked.sort_unstable();
        assert_eq!(flattened, ranked, "grouping loses no hit and adds none");

        let mut first_appearance: Vec<&str> = Vec::new();
        for hit in &all.hits {
            if !first_appearance.contains(&hit.source_id.as_str()) {
                first_appearance.push(hit.source_id.as_str());
            }
        }
        let grouped_order: Vec<&str> = all
            .grouped
            .iter()
            .map(|group| group.source_id.as_str())
            .collect();
        assert_eq!(grouped_order, first_appearance);
    }

    #[test]
    fn bears_on_is_loaded_only_for_returned_hits() {
        let (store, case) = hit_and_run();
        let page = store
            .search_page(
                &case,
                &SearchRequest {
                    limit: 4,
                    ..SearchRequest::new("the")
                },
            )
            .expect("search");

        for hit in &page.hits {
            let mut statement = store
                .connection
                .prepare(
                    "SELECT e.relation || ': ' || p.text
                     FROM edges e
                     JOIN propositions p ON p.id = e.target_id AND p.case_id = e.case_id
                     WHERE e.case_id = ?1 AND e.source_kind = 'content' AND e.source_id = ?2
                       AND e.target_kind = 'proposition' AND e.review_state <> 'rejected'
                     ORDER BY e.relation, p.text",
                )
                .expect("links query");
            let expected: Vec<String> = statement
                .query_map(params![case.0, hit.id], |row| row.get(0))
                .expect("links")
                .collect::<std::result::Result<_, _>>()
                .expect("links");
            assert_eq!(hit.bears_on, expected, "links for {}", hit.id);
        }

        let quiet = store
            .search_page(
                &case,
                &SearchRequest {
                    limit: 1,
                    ..SearchRequest::new("sitting")
                },
            )
            .expect("search");
        assert_eq!(quiet.hits.len(), 1);
        assert!(
            quiet.hits[0].bears_on.is_empty(),
            "unrelated case edges must not leak onto a hit"
        );
    }

    #[test]
    fn index_coverage_distinguishes_complete_incomplete_and_failed() {
        let (store, case) = hit_and_run();
        let initial = store.index_coverage(&case).expect("coverage");
        assert_eq!(initial.total_sources, 9);
        assert_eq!(initial.failed_sources, 1, "the missing export fails");
        assert_eq!(initial.incomplete_sources, 0);
        assert_eq!(initial.indexed_sources, 8);
        assert!(!initial.is_complete());

        store
            .connection
            .execute(
                "UPDATE sources SET integrity_status = 'available' WHERE id = 'hr-src-full-video'",
                [],
            )
            .expect("mark available");
        let zero_content = store.index_coverage(&case).expect("coverage");
        assert_eq!(zero_content.failed_sources, 0);
        assert_eq!(
            zero_content.incomplete_sources, 1,
            "no extracted content and no no-text page means incomplete"
        );

        store
            .upsert_document_page(&case, &page("hr-src-full-video", 1, "no_text"))
            .expect("no-text page");
        let complete = store.index_coverage(&case).expect("coverage");
        assert!(complete.is_complete(), "{complete:?}");
        assert_eq!(complete.indexed_pages, 1);

        store
            .upsert_document_page(&case, &page("hr-src-victim", 1, "pending"))
            .expect("pending page");
        assert_eq!(
            store
                .pending_document_pages(&case, "hr-src-victim")
                .expect("pending"),
            vec![1]
        );
        let pending = store.index_coverage(&case).expect("coverage");
        assert_eq!(pending.incomplete_sources, 1);
        assert_eq!(pending.indexed_sources, 8);
        assert_eq!(pending.pending_pages, 1);
        assert!(!pending.is_complete());

        store
            .upsert_document_page(&case, &page("hr-src-test", 1, "failed"))
            .expect("failed page");
        let failed = store.index_coverage(&case).expect("coverage");
        assert_eq!(failed.failed_sources, 1);
        assert_eq!(failed.failed_pages, 1);

        store
            .upsert_document_page(&case, &page("hr-src-victim", 1, "ocr_complete"))
            .expect("complete page");
        store
            .upsert_document_page(&case, &page("hr-src-test", 1, "native_text"))
            .expect("native page");
        let done = store.index_coverage(&case).expect("coverage");
        assert!(done.is_complete(), "{done:?}");
        assert_eq!(done.indexed_pages, 3);
        assert_eq!(done.pending_pages, 0);
        assert_eq!(done.failed_pages, 0);

        let pages = store.document_pages(&case, "hr-src-victim").expect("pages");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].extraction_state, "ocr_complete");
    }

    #[test]
    fn search_and_coverage_stay_inside_their_case() {
        let (mut store, hit_run) = hit_and_run();
        let vehicle = DemoFixture::VehicleStop
            .seed(&mut store)
            .expect("second case");

        let hit_run_coverage = store.index_coverage(&hit_run).expect("coverage");
        let vehicle_coverage = store.index_coverage(&vehicle).expect("coverage");
        assert_eq!(hit_run_coverage.total_sources, 9);
        assert_eq!(vehicle_coverage.total_sources, 5);

        assert!(
            !store
                .search_page(&hit_run, &SearchRequest::new("hatchback"))
                .expect("search")
                .hits
                .is_empty()
        );
        assert!(
            store
                .search_page(&vehicle, &SearchRequest::new("hatchback"))
                .expect("search")
                .hits
                .is_empty()
        );

        store
            .upsert_document_page(&hit_run, &page("hr-src-victim", 2, "pending"))
            .expect("page");
        assert_eq!(
            store
                .index_coverage(&vehicle)
                .expect("coverage")
                .pending_pages,
            0
        );
        assert_eq!(
            store
                .pending_document_pages(&vehicle, "hr-src-victim")
                .expect("pending"),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn search_page_refuses_an_empty_query_and_search_delegates() {
        let (store, case) = hit_and_run();
        for query in ["", "   "] {
            let error = store
                .search_page(&case, &SearchRequest::new(query))
                .expect_err("empty search");
            assert!(matches!(error, Error::InvalidSearch(_)), "{error}");
            let error = store.search(&case, query, 10).expect_err("empty search");
            assert!(matches!(error, Error::InvalidSearch(_)), "{error}");
        }

        let hits = store.search(&case, "hatchback", 2).expect("search");
        assert!(!hits.is_empty());
        assert!(hits.len() <= 2);
    }
}
