//! Ordinary non-evidence case document management for `office-core`.
//!
//! Stores motions, court orders, correspondence, investigator memoranda, client
//! documents, attorney work product, and sentencing materials in `office.sqlite`
//! backed by a SHA-256 managed file vault (Copy default, Link optional) with
//! append-only revision history, FTS5 native-text indexing, and **privileged by
//! default** classification so attorney work product is excluded from
//! disclosable exports by construction.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::civil_date::CivilDate;
use crate::error::{Error, Result};
use crate::store::OfficeStore;

/// Classification of an ordinary (non-evidence) case document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseDocumentCategory {
    /// Filed or draft court motion / brief.
    Motion,
    /// Signed court order, minute entry, or warrant.
    CourtOrder,
    /// Client, prosecutor, or court correspondence / email.
    Correspondence,
    /// Defense investigator memorandum or field report.
    InvestigatorMemo,
    /// Document supplied by or pertaining to the client.
    ClientDocument,
    /// Privileged attorney notes, outlines, or internal work product.
    AttorneyWorkProduct,
    /// Mitigation, letters of support, or sentencing materials.
    Sentencing,
    /// General uncategorized case file document.
    Other,
}

impl CaseDocumentCategory {
    /// Every category in display order.
    pub const ALL: [Self; 8] = [
        Self::Motion,
        Self::CourtOrder,
        Self::Correspondence,
        Self::InvestigatorMemo,
        Self::ClientDocument,
        Self::AttorneyWorkProduct,
        Self::Sentencing,
        Self::Other,
    ];

    /// Stable database token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Motion => "motion",
            Self::CourtOrder => "court_order",
            Self::Correspondence => "correspondence",
            Self::InvestigatorMemo => "investigator_memo",
            Self::ClientDocument => "client_document",
            Self::AttorneyWorkProduct => "attorney_work_product",
            Self::Sentencing => "sentencing",
            Self::Other => "other",
        }
    }

    /// Plain-language display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Motion => "Motion / Brief",
            Self::CourtOrder => "Court Order",
            Self::Correspondence => "Correspondence",
            Self::InvestigatorMemo => "Investigator Memo",
            Self::ClientDocument => "Client Document",
            Self::AttorneyWorkProduct => "Attorney Work Product",
            Self::Sentencing => "Sentencing Material",
            Self::Other => "Other Document",
        }
    }

    /// Parses a stored database token, defaulting to `Other`.
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "motion" => Self::Motion,
            "court_order" => Self::CourtOrder,
            "correspondence" => Self::Correspondence,
            "investigator_memo" => Self::InvestigatorMemo,
            "client_document" => Self::ClientDocument,
            "attorney_work_product" => Self::AttorneyWorkProduct,
            "sentencing" => Self::Sentencing,
            _ => Self::Other,
        }
    }
}

/// How an ordinary case document's bytes are stored on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentStorageMode {
    /// Copy the original into the managed SHA-256 office vault (default).
    #[default]
    Copy,
    /// Keep a reference to the original path on disk with SHA-256 hash verification.
    Link,
}

impl DocumentStorageMode {
    /// Stable database token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Link => "link",
        }
    }
}

/// Proposal to attach a new ordinary case document to a matter.
#[derive(Debug, Clone)]
pub struct ProposedCaseDocument {
    /// Owning matter identifier.
    pub matter_id: String,
    /// Human-readable document title (defaults to filename if blank).
    pub title: String,
    /// Document category.
    pub category: CaseDocumentCategory,
    /// Whether this document is privileged / excluded from disclosable exports.
    /// Defaults to `true` when constructed via [`Self::new_privileged`].
    pub is_privileged: bool,
    /// Optional `YYYY-MM-DD` created or received date.
    pub document_date: Option<String>,
    /// Optional notes describing the document.
    pub notes: Option<String>,
    /// Optional linked court appearance identifier.
    pub linked_appearance_id: Option<String>,
    /// Optional linked office note identifier.
    pub linked_note_id: Option<String>,
    /// Source file path on disk.
    pub source_path: PathBuf,
    /// Copy into vault (default) or link in place.
    pub storage_mode: DocumentStorageMode,
    /// Optional native text extracted by the caller (PDF via `exprim`, DOCX, TXT/EML).
    pub extracted_text: Option<String>,
    /// Total PDF pages, when known.
    pub page_count: Option<u32>,
    /// Count of scanned / image-only PDF pages needing OCR.
    pub image_only_pages: u32,
    /// Acting user identifier.
    pub author_user_id: String,
}

impl ProposedCaseDocument {
    /// Constructs a new proposal with safe defaults (`is_privileged = true`,
    /// `storage_mode = DocumentStorageMode::Copy`).
    pub fn new_privileged(
        matter_id: impl Into<String>,
        source_path: PathBuf,
        category: CaseDocumentCategory,
        author_user_id: impl Into<String>,
    ) -> Self {
        let title = source_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled Document")
            .to_owned();
        Self {
            matter_id: matter_id.into(),
            title,
            category,
            is_privileged: true,
            document_date: None,
            notes: None,
            linked_appearance_id: None,
            linked_note_id: None,
            source_path,
            storage_mode: DocumentStorageMode::Copy,
            extracted_text: None,
            page_count: None,
            image_only_pages: 0,
            author_user_id: author_user_id.into(),
        }
    }
}

/// Proposal to append a new revision to an existing ordinary case document.
#[derive(Debug, Clone)]
pub struct ProposedCaseDocumentRevision {
    /// Existing document identifier.
    pub document_id: String,
    /// New file version on disk.
    pub source_path: PathBuf,
    /// Copy into vault or link in place.
    pub storage_mode: DocumentStorageMode,
    /// Optional native text extracted from the new version.
    pub extracted_text: Option<String>,
    /// Total PDF pages, when known.
    pub page_count: Option<u32>,
    /// Count of scanned / image-only PDF pages.
    pub image_only_pages: u32,
    /// Acting user identifier.
    pub author_user_id: String,
}

/// Summary view of one ordinary case document with its latest revision metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseDocumentView {
    /// Document identifier.
    pub id: String,
    /// Owning matter identifier.
    pub matter_id: String,
    /// Human-readable document title.
    pub title: String,
    /// Category token.
    pub category: String,
    /// Whether this document is privileged and excluded from disclosable exports.
    pub is_privileged: bool,
    /// Optional `YYYY-MM-DD` document date.
    pub document_date: Option<String>,
    /// Optional notes.
    pub notes: Option<String>,
    /// Linked court appearance identifier, if any.
    pub linked_appearance_id: Option<String>,
    /// Linked note identifier, if any.
    pub linked_note_id: Option<String>,
    /// Author display name.
    pub author: String,
    /// UTC creation timestamp.
    pub created_at: String,
    /// UTC last-updated timestamp.
    pub updated_at: String,
    /// Latest revision identifier.
    pub latest_revision_id: String,
    /// Latest revision number (1-based).
    pub revision_number: i64,
    /// Original filename of the latest revision.
    pub original_filename: String,
    /// Stored path on disk for the latest revision.
    pub stored_path: String,
    /// Storage mode (`copy` or `link`).
    pub storage_mode: String,
    /// Lowercase hex SHA-256 of the latest revision.
    pub sha256: String,
    /// File size in bytes.
    pub byte_length: i64,
    /// Guessed MIME type.
    pub mime_type: String,
    /// Total PDF pages, when applicable.
    pub page_count: Option<u32>,
    /// Count of image-only PDF pages needing OCR.
    pub image_only_pages: u32,
    /// Whether native searchable text was extracted.
    pub has_searchable_text: bool,
}

/// One historical revision row of a case document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseDocumentRevisionRow {
    /// Revision identifier.
    pub id: String,
    /// Owning document identifier.
    pub document_id: String,
    /// 1-based revision number.
    pub revision_number: i64,
    /// Original filename.
    pub original_filename: String,
    /// Stored path on disk.
    pub stored_path: String,
    /// Storage mode (`copy` or `link`).
    pub storage_mode: String,
    /// Lowercase hex SHA-256.
    pub sha256: String,
    /// Byte length.
    pub byte_length: i64,
    /// MIME type.
    pub mime_type: String,
    /// Author display name.
    pub author: String,
    /// UTC creation timestamp.
    pub created_at: String,
}

/// One ranked full-text search hit across ordinary case documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseDocumentSearchHit {
    /// Document identifier.
    pub document_id: String,
    /// Owning matter identifier.
    pub matter_id: String,
    /// Document title.
    pub title: String,
    /// Category token.
    pub category: String,
    /// Whether the document is privileged.
    pub is_privileged: bool,
    /// Stored path of the latest revision.
    pub stored_path: String,
    /// Original filename of the latest revision.
    pub original_filename: String,
    /// Highlighted FTS5 snippet.
    pub snippet: String,
}

/// Computes the default managed vault root beside an `office.sqlite` database.
pub fn office_vault_root_beside(office_db_path: &Path) -> PathBuf {
    office_db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("office-documents-vault")
}

impl OfficeStore {
    /// Attaches a new ordinary case document (defaulting to privileged) and
    /// records revision 1 + FTS5 native-text indexing.
    pub fn attach_case_document(
        &self,
        proposal: &ProposedCaseDocument,
        vault_root: Option<&Path>,
    ) -> Result<CaseDocumentView> {
        if let Some(date) = proposal.document_date.as_deref()
            && CivilDate::parse(date).is_none()
        {
            return Err(Error::InvalidDate {
                value: date.to_owned(),
                expected: "YYYY-MM-DD date",
            });
        }
        let original_filename = proposal
            .source_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::InvalidRecord("document path has no valid filename".to_owned()))?
            .to_owned();
        let title = if proposal.title.trim().is_empty() {
            original_filename.clone()
        } else {
            proposal.title.trim().to_owned()
        };

        let (stored_path, sha256, byte_length) = stage_document_file(
            &proposal.source_path,
            &proposal.matter_id,
            &original_filename,
            proposal.storage_mode,
            vault_root,
        )?;
        let mime_type = mime_type_for_filename(&original_filename).to_owned();
        let doc_id = format!("doc-{}", Uuid::now_v7());
        let rev_id = format!("docrev-{}", Uuid::now_v7());

        self.connection().execute(
            "INSERT INTO case_documents (
                id, matter_id, title, category, is_privileged, document_date,
                notes, linked_appearance_id, linked_note_id, author_user_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                doc_id,
                proposal.matter_id,
                title,
                proposal.category.as_str(),
                i64::from(proposal.is_privileged),
                proposal.document_date,
                proposal.notes,
                proposal.linked_appearance_id,
                proposal.linked_note_id,
                proposal.author_user_id,
            ],
        )?;
        self.connection().execute(
            "INSERT INTO case_document_revisions (
                id, document_id, revision_number, original_filename, stored_path,
                storage_mode, sha256, byte_length, mime_type, page_count,
                image_only_pages, extracted_text, author_user_id
             ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                rev_id,
                doc_id,
                original_filename,
                stored_path.to_string_lossy().as_ref(),
                proposal.storage_mode.as_str(),
                sha256,
                byte_length as i64,
                mime_type,
                proposal.page_count.map(i64::from),
                i64::from(proposal.image_only_pages),
                proposal.extracted_text.as_deref(),
                proposal.author_user_id,
            ],
        )?;
        self.refresh_case_document_fts(&doc_id)?;
        self.case_document(&doc_id)
    }

    /// Appends a new versioned revision to an existing ordinary case document.
    pub fn add_case_document_revision(
        &self,
        proposal: &ProposedCaseDocumentRevision,
        vault_root: Option<&Path>,
    ) -> Result<CaseDocumentView> {
        let existing = self.case_document(&proposal.document_id)?;
        let original_filename = proposal
            .source_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::InvalidRecord("document path has no valid filename".to_owned()))?
            .to_owned();
        let (stored_path, sha256, byte_length) = stage_document_file(
            &proposal.source_path,
            &existing.matter_id,
            &original_filename,
            proposal.storage_mode,
            vault_root,
        )?;
        let mime_type = mime_type_for_filename(&original_filename).to_owned();
        let next_rev = existing.revision_number + 1;
        let rev_id = format!("docrev-{}", Uuid::now_v7());
        self.connection().execute(
            "INSERT INTO case_document_revisions (
                id, document_id, revision_number, original_filename, stored_path,
                storage_mode, sha256, byte_length, mime_type, page_count,
                image_only_pages, extracted_text, author_user_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                rev_id,
                proposal.document_id,
                next_rev,
                original_filename,
                stored_path.to_string_lossy().as_ref(),
                proposal.storage_mode.as_str(),
                sha256,
                byte_length as i64,
                mime_type,
                proposal.page_count.map(i64::from),
                i64::from(proposal.image_only_pages),
                proposal.extracted_text.as_deref(),
                proposal.author_user_id,
            ],
        )?;
        self.connection().execute(
            "UPDATE case_documents SET updated_at = datetime('now') WHERE id = ?1",
            params![proposal.document_id],
        )?;
        self.refresh_case_document_fts(&proposal.document_id)?;
        self.case_document(&proposal.document_id)
    }

    /// Reads one case document with its latest revision metadata.
    pub fn case_document(&self, document_id: &str) -> Result<CaseDocumentView> {
        let mut stmt = self.connection().prepare_cached(
            "SELECT d.id, d.matter_id, d.title, d.category, d.is_privileged,
                    d.document_date, d.notes, d.linked_appearance_id, d.linked_note_id,
                    u.display_name, d.created_at, d.updated_at,
                    r.id, r.revision_number, r.original_filename, r.stored_path,
                    r.storage_mode, r.sha256, r.byte_length, r.mime_type,
                    r.page_count, r.image_only_pages,
                    CASE WHEN r.extracted_text IS NOT NULL AND length(trim(r.extracted_text)) > 0
                         THEN 1 ELSE 0 END
             FROM case_documents d
             JOIN users u ON u.id = d.author_user_id
             JOIN case_document_revisions r
               ON r.document_id = d.id
              AND r.revision_number = (
                  SELECT MAX(r2.revision_number)
                  FROM case_document_revisions r2
                  WHERE r2.document_id = d.id
              )
             WHERE d.id = ?1",
        )?;
        stmt.query_row(params![document_id], row_to_case_document_view)
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "case_document",
                id: document_id.to_owned(),
            })
    }

    /// Lists every ordinary case document attached to `matter_id`, newest first.
    pub fn matter_documents(&self, matter_id: &str) -> Result<Vec<CaseDocumentView>> {
        let mut stmt = self.connection().prepare_cached(
            "SELECT d.id, d.matter_id, d.title, d.category, d.is_privileged,
                    d.document_date, d.notes, d.linked_appearance_id, d.linked_note_id,
                    u.display_name, d.created_at, d.updated_at,
                    r.id, r.revision_number, r.original_filename, r.stored_path,
                    r.storage_mode, r.sha256, r.byte_length, r.mime_type,
                    r.page_count, r.image_only_pages,
                    CASE WHEN r.extracted_text IS NOT NULL AND length(trim(r.extracted_text)) > 0
                         THEN 1 ELSE 0 END
             FROM case_documents d
             JOIN users u ON u.id = d.author_user_id
             JOIN case_document_revisions r
               ON r.document_id = d.id
              AND r.revision_number = (
                  SELECT MAX(r2.revision_number)
                  FROM case_document_revisions r2
                  WHERE r2.document_id = d.id
              )
             WHERE d.matter_id = ?1
             ORDER BY d.updated_at DESC, d.id DESC",
        )?;
        let rows = stmt.query_map(params![matter_id], row_to_case_document_view)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Error::from)
    }

    /// Lists ONLY documents explicitly marked non-privileged (`is_privileged = 0`).
    ///
    /// Privileged documents and unclassified defaults are structurally excluded
    /// from disclosable exports by construction.
    pub fn disclosable_matter_documents(&self, matter_id: &str) -> Result<Vec<CaseDocumentView>> {
        Ok(self
            .matter_documents(matter_id)?
            .into_iter()
            .filter(|doc| !doc.is_privileged)
            .collect())
    }

    /// Lists all historical revisions for one ordinary case document, newest first.
    pub fn case_document_revisions(
        &self,
        document_id: &str,
    ) -> Result<Vec<CaseDocumentRevisionRow>> {
        let mut stmt = self.connection().prepare_cached(
            "SELECT r.id, r.document_id, r.revision_number, r.original_filename,
                    r.stored_path, r.storage_mode, r.sha256, r.byte_length,
                    r.mime_type, u.display_name, r.created_at
             FROM case_document_revisions r
             JOIN users u ON u.id = r.author_user_id
             WHERE r.document_id = ?1
             ORDER BY r.revision_number DESC",
        )?;
        let rows = stmt.query_map(params![document_id], |row| {
            Ok(CaseDocumentRevisionRow {
                id: row.get(0)?,
                document_id: row.get(1)?,
                revision_number: row.get(2)?,
                original_filename: row.get(3)?,
                stored_path: row.get(4)?,
                storage_mode: row.get(5)?,
                sha256: row.get(6)?,
                byte_length: row.get(7)?,
                mime_type: row.get(8)?,
                author: row.get(9)?,
                created_at: row.get(10)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Error::from)
    }

    /// Updates a document's privilege classification (`true` = privileged /
    /// excluded from disclosable exports).
    pub fn update_case_document_privilege(
        &self,
        document_id: &str,
        is_privileged: bool,
    ) -> Result<()> {
        let changed = self.connection().execute(
            "UPDATE case_documents
             SET is_privileged = ?2, updated_at = datetime('now')
             WHERE id = ?1",
            params![document_id, i64::from(is_privileged)],
        )?;
        if changed == 0 {
            return Err(Error::NotFound {
                kind: "case_document",
                id: document_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Updates a document's category.
    pub fn update_case_document_category(
        &self,
        document_id: &str,
        category: CaseDocumentCategory,
    ) -> Result<()> {
        let changed = self.connection().execute(
            "UPDATE case_documents
             SET category = ?2, updated_at = datetime('now')
             WHERE id = ?1",
            params![document_id, category.as_str()],
        )?;
        if changed == 0 {
            return Err(Error::NotFound {
                kind: "case_document",
                id: document_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Streams the stored file for `revision_id` and verifies its SHA-256 matches
    /// the digest recorded at attachment time.
    pub fn verify_case_document_hash(&self, revision_id: &str) -> Result<bool> {
        let row: Option<(String, String)> = self
            .connection()
            .prepare_cached(
                "SELECT stored_path, sha256 FROM case_document_revisions WHERE id = ?1",
            )?
            .query_row(params![revision_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((path, expected_sha)) = row else {
            return Err(Error::NotFound {
                kind: "case_document_revision",
                id: revision_id.to_owned(),
            });
        };
        match hash_file_sha256(Path::new(&path)) {
            Ok((actual, _)) => Ok(actual.eq_ignore_ascii_case(&expected_sha)),
            Err(_) => Ok(false),
        }
    }

    /// Full-text FTS5 search over ordinary case documents (titles, notes,
    /// filenames, and extracted native text), scoped to `matter_id` when given.
    pub fn search_case_documents(
        &self,
        matter_id: Option<&str>,
        query: &str,
        limit: u32,
    ) -> Result<Vec<CaseDocumentSearchHit>> {
        let fts_query = build_prefix_fts_query(query);
        if fts_query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = i64::from(limit.clamp(1, 200));
        if let Some(mid) = matter_id {
            let mut stmt = self.connection().prepare_cached(
                "SELECT d.id, d.matter_id, d.title, d.category, d.is_privileged,
                        r.stored_path, r.original_filename,
                        snippet(case_documents_fts, 5, '[', ']', '...', 20)
                 FROM case_documents_fts
                 JOIN case_documents d ON d.id = case_documents_fts.document_id
                 JOIN case_document_revisions r
                   ON r.document_id = d.id
                  AND r.revision_number = (
                      SELECT MAX(r2.revision_number)
                      FROM case_document_revisions r2
                      WHERE r2.document_id = d.id
                  )
                 WHERE case_documents_fts MATCH ?1 AND d.matter_id = ?2
                 ORDER BY bm25(case_documents_fts)
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![fts_query, mid, limit], row_to_search_hit)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Error::from)
        } else {
            let mut stmt = self.connection().prepare_cached(
                "SELECT d.id, d.matter_id, d.title, d.category, d.is_privileged,
                        r.stored_path, r.original_filename,
                        snippet(case_documents_fts, 5, '[', ']', '...', 20)
                 FROM case_documents_fts
                 JOIN case_documents d ON d.id = case_documents_fts.document_id
                 JOIN case_document_revisions r
                   ON r.document_id = d.id
                  AND r.revision_number = (
                      SELECT MAX(r2.revision_number)
                      FROM case_document_revisions r2
                      WHERE r2.document_id = d.id
                  )
                 WHERE case_documents_fts MATCH ?1
                 ORDER BY bm25(case_documents_fts)
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![fts_query, limit], row_to_search_hit)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Error::from)
        }
    }

    fn refresh_case_document_fts(&self, document_id: &str) -> Result<()> {
        self.connection().execute(
            "DELETE FROM case_documents_fts WHERE document_id = ?1",
            params![document_id],
        )?;
        self.connection().execute(
            "INSERT INTO case_documents_fts (
                document_id, matter_id, title, notes, original_filename, extracted_text
             )
             SELECT d.id, d.matter_id, d.title, COALESCE(d.notes, ''),
                    r.original_filename, COALESCE(r.extracted_text, '')
             FROM case_documents d
             JOIN case_document_revisions r
               ON r.document_id = d.id
              AND r.revision_number = (
                  SELECT MAX(r2.revision_number)
                  FROM case_document_revisions r2
                  WHERE r2.document_id = d.id
              )
             WHERE d.id = ?1",
            params![document_id],
        )?;
        Ok(())
    }
}

fn row_to_case_document_view(row: &rusqlite::Row<'_>) -> rusqlite::Result<CaseDocumentView> {
    let page_count: Option<i64> = row.get(20)?;
    let image_only_pages: i64 = row.get(21)?;
    let has_text: i64 = row.get(22)?;
    Ok(CaseDocumentView {
        id: row.get(0)?,
        matter_id: row.get(1)?,
        title: row.get(2)?,
        category: row.get(3)?,
        is_privileged: row.get::<_, i64>(4)? != 0,
        document_date: row.get(5)?,
        notes: row.get(6)?,
        linked_appearance_id: row.get(7)?,
        linked_note_id: row.get(8)?,
        author: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        latest_revision_id: row.get(12)?,
        revision_number: row.get(13)?,
        original_filename: row.get(14)?,
        stored_path: row.get(15)?,
        storage_mode: row.get(16)?,
        sha256: row.get(17)?,
        byte_length: row.get(18)?,
        mime_type: row.get(19)?,
        page_count: page_count.and_then(|v| u32::try_from(v).ok()),
        image_only_pages: u32::try_from(image_only_pages).unwrap_or(0),
        has_searchable_text: has_text != 0,
    })
}

fn row_to_search_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<CaseDocumentSearchHit> {
    Ok(CaseDocumentSearchHit {
        document_id: row.get(0)?,
        matter_id: row.get(1)?,
        title: row.get(2)?,
        category: row.get(3)?,
        is_privileged: row.get::<_, i64>(4)? != 0,
        stored_path: row.get(5)?,
        original_filename: row.get(6)?,
        snippet: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
    })
}

fn stage_document_file(
    source_path: &Path,
    matter_id: &str,
    original_filename: &str,
    storage_mode: DocumentStorageMode,
    vault_root: Option<&Path>,
) -> Result<(PathBuf, String, u64)> {
    let (sha256, byte_length) = hash_file_sha256(source_path)?;
    match storage_mode {
        DocumentStorageMode::Link => Ok((source_path.to_path_buf(), sha256, byte_length)),
        DocumentStorageMode::Copy => {
            let Some(root) = vault_root else {
                // In-memory store with no disk vault falls back to keeping the source path.
                return Ok((source_path.to_path_buf(), sha256, byte_length));
            };
            let safe_matter = sanitize_segment(matter_id);
            let safe_name = sanitize_segment(original_filename);
            let dir = root.join(safe_matter);
            fs::create_dir_all(&dir).map_err(|err| {
                Error::InvalidRecord(format!("could not create office document vault: {err}"))
            })?;
            let prefix = &sha256[..12.min(sha256.len())];
            let dest = dir.join(format!("{prefix}_{safe_name}"));
            if !dest.exists() {
                fs::copy(source_path, &dest).map_err(|err| {
                    Error::InvalidRecord(format!(
                        "could not copy `{}` into office vault: {err}",
                        source_path.display()
                    ))
                })?;
            }
            Ok((dest, sha256, byte_length))
        }
    }
}

fn hash_file_sha256(path: &Path) -> Result<(String, u64)> {
    use std::io::Read as _;
    let mut file = File::open(path).map_err(|err| {
        Error::InvalidRecord(format!("could not open `{}`: {err}", path.display()))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            Error::InvalidRecord(format!("could not hash `{}`: {err}", path.display()))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn sanitize_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "document".to_owned()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn mime_type_for_filename(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("rtf") => "application/rtf",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("txt" | "log" | "md") => "text/plain",
        Some("csv") => "text/csv",
        Some("eml") => "message/rfc822",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("tif" | "tiff") => "image/tiff",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

fn build_prefix_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .filter_map(|token| {
            let cleaned: String = token
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{cleaned}\"*"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::OfficeFixture;

    #[test]
    fn ordinary_documents_default_privileged_verify_sha256_track_revisions_and_search() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("office.sqlite");
        let vault_root = office_vault_root_beside(&db_path);
        let mut store = OfficeStore::open(&db_path).expect("open store");
        OfficeFixture::MisdemeanorDocket
            .seed_from(&mut store, "2026-11-23")
            .expect("seed fixture");
        let author = store.user_named("A. Reyes", "attorney").expect("author");

        let v1_path = dir.path().join("Motion_to_Suppress.txt");
        fs::write(
            &v1_path,
            "Defendant moves to suppress all evidence seized after the warrantless stop.",
        )
        .expect("write v1");

        let mut prop = ProposedCaseDocument::new_privileged(
            "matter-rivera-1",
            v1_path.clone(),
            CaseDocumentCategory::Motion,
            &author,
        );
        prop.title = "Motion to Suppress".to_owned();
        prop.extracted_text = Some(
            "Defendant moves to suppress all evidence seized after the warrantless stop."
                .to_owned(),
        );
        let doc = store
            .attach_case_document(&prop, Some(&vault_root))
            .expect("attach v1");

        // Privileged by default -> excluded from disclosable list by construction.
        assert!(doc.is_privileged);
        assert_eq!(doc.revision_number, 1);
        assert!(doc.has_searchable_text);
        assert!(
            store
                .disclosable_matter_documents("matter-rivera-1")
                .expect("disclosable")
                .is_empty()
        );
        assert!(
            store
                .verify_case_document_hash(&doc.latest_revision_id)
                .expect("verify hash")
        );

        // Vault copy is independent of the original file on disk.
        assert_ne!(Path::new(&doc.stored_path), v1_path.as_path());
        assert!(Path::new(&doc.stored_path).exists());

        // Add revision 2 and confirm FTS5 updates cleanly.
        let v2_path = dir.path().join("Motion_to_Suppress_v2.txt");
        fs::write(
            &v2_path,
            "Amended motion citing Terry v. Ohio regarding prolonged detention.",
        )
        .expect("write v2");
        let doc_v2 = store
            .add_case_document_revision(
                &ProposedCaseDocumentRevision {
                    document_id: doc.id.clone(),
                    source_path: v2_path,
                    storage_mode: DocumentStorageMode::Copy,
                    extracted_text: Some(
                        "Amended motion citing Terry v. Ohio regarding prolonged detention."
                            .to_owned(),
                    ),
                    page_count: None,
                    image_only_pages: 0,
                    author_user_id: author,
                },
                Some(&vault_root),
            )
            .expect("add rev 2");
        assert_eq!(doc_v2.revision_number, 2);
        assert_eq!(
            store
                .case_document_revisions(&doc.id)
                .expect("revisions")
                .len(),
            2
        );

        let hits = store
            .search_case_documents(Some("matter-rivera-1"), "Terry", 10)
            .expect("fts search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].document_id, doc.id);

        // Matter isolation: searching another matter must never return Rivera's doc.
        let other_hits = store
            .search_case_documents(Some("matter-other-999"), "Terry", 10)
            .expect("other matter search");
        assert!(other_hits.is_empty());

        // Explicitly clearing privilege exposes the filed motion to disclosable exports.
        store
            .update_case_document_privilege(&doc.id, false)
            .expect("clear privilege");
        assert_eq!(
            store
                .disclosable_matter_documents("matter-rivera-1")
                .expect("disclosable after clear")
                .len(),
            1
        );

        // Tampering with vaulted bytes fails hash verification.
        fs::write(&doc_v2.stored_path, b"corrupted").expect("tamper");
        assert!(
            !store
                .verify_case_document_hash(&doc_v2.latest_revision_id)
                .expect("tampered hash check")
        );
    }
}
