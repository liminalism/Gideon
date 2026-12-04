//! Persistent async bulk intake batches, per-file recovery, and permanent production receipts.
//!
//! A batch is the durable record of one dropped discovery set: one
//! `intake_batches` row plus one `intake_batch_items` row per original. The
//! coordinator claims items one at a time, so a crash or a pause only ever
//! interrupts the single item in flight; committed work is never repeated.
//! `production_deliveries` is separate from physical SHA-256 deduplication:
//! identical bytes delivered twice still produce two delivery events.

use std::path::Path;

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use crate::intake_drop::DiscoveryDropPlan;
use crate::storage_vault::StorageMode;
use crate::{CaseId, Error, Result};

/// Aggregate state of one persistent intake batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeBatchSummary {
    /// Stable batch identifier.
    pub id: String,
    /// Owning case.
    pub case_id: String,
    /// Production receiving the originals.
    pub production_id: String,
    /// Vault handling requested for this batch (`copy`, `move`, `reference`).
    pub storage_mode: String,
    /// Lifecycle state (`queued`, `running`, `paused`, `completed`, `cancelled`, `failed`).
    pub state: String,
    /// Number of originals in the batch.
    pub total_files: u32,
    /// Summed byte length of the originals.
    pub total_bytes: u64,
    /// Items whose text/identity were indexed.
    pub indexed_files: u32,
    /// Items routed to a background adapter job.
    pub queued_files: u32,
    /// Items cataloged without text extraction.
    pub cataloged_only_files: u32,
    /// Items that failed and can be retried.
    pub failed_files: u32,
    /// Pages recorded across PDF items.
    pub pdf_pages_total: u32,
    /// Creation timestamp.
    pub created_at: String,
    /// Terminal timestamp, when finished.
    pub finished_at: Option<String>,
}

impl IntakeBatchSummary {
    /// Whether every item reached a terminal state.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        matches!(self.state.as_str(), "completed" | "cancelled" | "failed")
    }
}

/// One claimed or persisted unit of work inside a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeBatchItemRecord {
    /// Stable item identifier.
    pub id: String,
    /// Owning batch.
    pub batch_id: String,
    /// Owning case.
    pub case_id: String,
    /// Production receiving the original.
    pub production_id: String,
    /// Original path on disk.
    pub original_path: std::path::PathBuf,
    /// Display name.
    pub logical_name: String,
    /// Modality token (`pdf`, `image`, `docx`, `zip`, ...).
    pub modality: String,
    /// Byte length on disk.
    pub byte_length: u64,
    /// ZIP archive this member came from, when applicable.
    pub parent_archive_source_id: Option<String>,
    /// Path of this member inside its parent archive, when applicable.
    pub archive_member_path: Option<String>,
    /// Registered source identifier, once processed.
    pub source_id: Option<String>,
    /// Item state (`pending`, `processing`, `indexed`, ...).
    pub state: String,
    /// Lowercase hex SHA-256, once computed.
    pub sha256: Option<String>,
    /// Managed vault path, when the original was stored.
    pub storage_path: Option<String>,
    /// Number of PDF pages, when known.
    pub pdf_page_count: Option<u32>,
    /// Terminal diagnostic for a failed item.
    pub error: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Terminal timestamp.
    pub processed_at: Option<String>,
}

/// One delivery event of an original into a production.
///
/// Distinct from physical deduplication: the same SHA-256 delivered in two
/// productions records two deliveries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductionDelivery {
    /// Owning case.
    pub case_id: String,
    /// Receiving production.
    pub production_id: String,
    /// Registered source.
    pub source_id: String,
    /// Name under which the file was delivered.
    pub delivered_name: String,
    /// Where the original came from before vault handling.
    pub origin_path: Option<std::path::PathBuf>,
    /// ZIP archive this member came from, when applicable.
    pub parent_archive_source_id: Option<String>,
    /// Path of this member inside its parent archive, when applicable.
    pub archive_member_path: Option<String>,
    /// Lowercase hex SHA-256 of the delivered bytes.
    pub sha256: String,
    /// Byte length of the delivered bytes.
    pub byte_length: u64,
    /// Vault handling applied to the delivery.
    pub storage_mode: StorageMode,
}

/// Permanent, queryable receipt for one production.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductionReceipt {
    /// Production identifier.
    pub production_id: String,
    /// Production display label.
    pub production_label: String,
    /// Number of recorded delivery events.
    pub files_received: u32,
    /// Summed byte length of the deliveries.
    pub total_bytes: u64,
    /// Pages recorded for PDFs in this production.
    pub pdf_pages: u32,
    /// Sources with searchable extracted content.
    pub indexed_searchable: u32,
    /// Adapter jobs still queued or running.
    pub processing_queued: u32,
    /// Sources cataloged with no text and no pending work.
    pub cataloged_without_text: u32,
    /// Failed batch items and failed intake jobs.
    pub failed: u32,
    /// Whether every delivery recorded a SHA-256.
    pub hashes_recorded: bool,
    /// Number of delivery events (may exceed `files_received` only if new
    /// deliveries arrive while the receipt is being read).
    pub deliveries_count: u32,
}

fn sql_u64(value: u64, label: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| Error::InvalidIntake(format!("{label} exceeds SQLite integer range")))
}

// The parent `store` module imports `SearchHit` for its read models.
// Referencing it from this split module keeps that shared import in use.
#[allow(dead_code)]
fn _search_hit_marker(_hit: &super::SearchHit) {}

fn row_to_batch(row: &rusqlite::Row<'_>) -> rusqlite::Result<IntakeBatchSummary> {
    Ok(IntakeBatchSummary {
        id: row.get(0)?,
        case_id: row.get(1)?,
        production_id: row.get(2)?,
        storage_mode: row.get(3)?,
        state: row.get(4)?,
        total_files: row.get(5)?,
        total_bytes: u64::try_from(row.get::<_, i64>(6)?).unwrap_or(0),
        indexed_files: row.get(7)?,
        queued_files: row.get(8)?,
        cataloged_only_files: row.get(9)?,
        failed_files: row.get(10)?,
        pdf_pages_total: row.get(11)?,
        created_at: row.get(12)?,
        finished_at: row.get(13)?,
    })
}

const BATCH_COLUMNS: &str = "id, case_id, production_id, storage_mode, state, total_files, \
     total_bytes, indexed_files, queued_files, cataloged_only_files, failed_files, \
     pdf_pages_total, created_at, finished_at";

fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<IntakeBatchItemRecord> {
    Ok(IntakeBatchItemRecord {
        id: row.get(0)?,
        batch_id: row.get(1)?,
        case_id: row.get(2)?,
        production_id: row.get(3)?,
        original_path: std::path::PathBuf::from(row.get::<_, String>(4)?),
        logical_name: row.get(5)?,
        modality: row.get(6)?,
        byte_length: u64::try_from(row.get::<_, i64>(7)?).unwrap_or(0),
        parent_archive_source_id: row.get(8)?,
        archive_member_path: row.get(9)?,
        source_id: row.get(10)?,
        state: row.get(11)?,
        sha256: row.get(12)?,
        storage_path: row.get(13)?,
        pdf_page_count: row.get(14)?,
        error: row.get(15)?,
        created_at: row.get(16)?,
        processed_at: row.get(17)?,
    })
}

const ITEM_COLUMNS: &str = "id, batch_id, case_id, production_id, original_path, logical_name, \
     modality, byte_length, parent_archive_source_id, archive_member_path, source_id, state, \
     sha256, storage_path, pdf_page_count, error, created_at, processed_at";

impl super::Store {
    /// Persists one dropped discovery plan as a batch and its per-file items.
    pub fn enqueue_intake_batch(
        &mut self,
        case_id: &CaseId,
        production_id: &str,
        plan: &DiscoveryDropPlan,
        storage_mode: StorageMode,
    ) -> Result<IntakeBatchSummary> {
        self.require_case(case_id)?;
        if !self.exists(
            "SELECT 1 FROM productions WHERE id = ?1 AND case_id = ?2",
            params![production_id, case_id.0],
        )? {
            return Err(Error::NotFound {
                kind: "production",
                id: production_id.to_owned(),
            });
        }
        let batch_id = Uuid::now_v7().to_string();
        let total_files = u32::try_from(plan.files.len()).unwrap_or(u32::MAX);
        let total_bytes = plan.files.iter().map(|file| file.byte_length).sum::<u64>();
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT INTO intake_batches
               (id, case_id, production_id, storage_mode, state, total_files, total_bytes)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6)",
            params![
                batch_id,
                case_id.0,
                production_id,
                storage_mode.as_db_str(),
                i64::from(total_files),
                sql_u64(total_bytes, "batch bytes")?,
            ],
        )?;
        {
            let mut insert = transaction.prepare_cached(
                "INSERT INTO intake_batch_items
                   (id, batch_id, case_id, production_id, original_path, logical_name,
                    modality, byte_length, state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending')",
            )?;
            for file in &plan.files {
                let path = file
                    .path
                    .to_str()
                    .ok_or_else(|| Error::InvalidIntake("intake path is not Unicode".to_owned()))?;
                insert.execute(params![
                    Uuid::now_v7().to_string(),
                    batch_id,
                    case_id.0,
                    production_id,
                    path,
                    file.logical_name,
                    file.modality.as_db_str(),
                    sql_u64(file.byte_length, "file bytes")?,
                ])?;
            }
        }
        transaction.commit()?;
        self.intake_batch(&batch_id)
    }

    /// Returns one batch summary by identifier.
    pub fn intake_batch(&self, batch_id: &str) -> Result<IntakeBatchSummary> {
        self.connection
            .query_row(
                &format!("SELECT {BATCH_COLUMNS} FROM intake_batches WHERE id = ?1"),
                [batch_id],
                row_to_batch,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "intake batch",
                id: batch_id.to_owned(),
            })
    }

    /// Lists the batches of one case, newest first.
    pub fn intake_batches(&self, case_id: &CaseId) -> Result<Vec<IntakeBatchSummary>> {
        self.require_case(case_id)?;
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {BATCH_COLUMNS} FROM intake_batches
             WHERE case_id = ?1 ORDER BY created_at DESC, id DESC"
        ))?;
        let rows = statement.query_map([&case_id.0], row_to_batch)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Returns every item of one batch, in creation order.
    pub fn intake_batch_items(&self, batch_id: &str) -> Result<Vec<IntakeBatchItemRecord>> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {ITEM_COLUMNS} FROM intake_batch_items
             WHERE batch_id = ?1 ORDER BY created_at, id"
        ))?;
        let rows = statement.query_map([batch_id], row_to_item)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Pauses claiming new items; the item in flight may still finish.
    pub fn pause_intake_batch(&mut self, batch_id: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE intake_batches SET state = 'paused'
             WHERE id = ?1 AND state IN ('queued', 'running')",
            [batch_id],
        )?;
        if changed == 0 {
            self.intake_batch(batch_id)?;
        }
        Ok(())
    }

    /// Resumes a paused batch.
    pub fn resume_intake_batch(&mut self, batch_id: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE intake_batches SET state = 'queued', finished_at = NULL
             WHERE id = ?1 AND state = 'paused'",
            [batch_id],
        )?;
        if changed == 0 {
            self.intake_batch(batch_id)?;
        }
        Ok(())
    }

    /// Cancels a batch and every still-pending item.
    pub fn cancel_intake_batch(&mut self, batch_id: &str) -> Result<()> {
        self.intake_batch(batch_id)?;
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE intake_batch_items SET state = 'cancelled', processed_at = CURRENT_TIMESTAMP
             WHERE batch_id = ?1 AND state IN ('pending', 'processing')",
            [batch_id],
        )?;
        transaction.execute(
            "UPDATE intake_batches SET state = 'cancelled', finished_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            [batch_id],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Returns failed items to `pending` so they are claimed again.
    pub fn retry_failed_batch_items(&mut self, batch_id: &str) -> Result<u32> {
        self.intake_batch(batch_id)?;
        let retried = self.connection.execute(
            "UPDATE intake_batch_items
             SET state = 'pending', error = NULL, processed_at = NULL
             WHERE batch_id = ?1 AND state = 'failed'",
            [batch_id],
        )?;
        self.connection.execute(
            "UPDATE intake_batches SET state = 'queued', finished_at = NULL
             WHERE id = ?1 AND state IN ('failed', 'completed')",
            [batch_id],
        )?;
        self.refresh_batch_counters(batch_id)?;
        Ok(u32::try_from(retried).unwrap_or(u32::MAX))
    }

    /// Atomically claims the oldest pending item of a runnable batch.
    ///
    /// Batches in `paused` or `cancelled` state are never claimed.
    pub fn claim_next_intake_batch_item(&mut self) -> Result<Option<IntakeBatchItemRecord>> {
        let transaction = self.connection.transaction()?;
        let id: Option<String> = transaction
            .query_row(
                "SELECT i.id FROM intake_batch_items i
                 JOIN intake_batches b ON b.id = i.batch_id
                 WHERE i.state = 'pending'
                   AND b.state NOT IN ('paused', 'cancelled')
                 ORDER BY i.created_at, i.id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            transaction.commit()?;
            return Ok(None);
        };
        let changed = transaction.execute(
            "UPDATE intake_batch_items SET state = 'processing'
             WHERE id = ?1 AND state = 'pending'",
            [&id],
        )?;
        let batch_id: Option<String> = transaction
            .query_row(
                "SELECT batch_id FROM intake_batch_items WHERE id = ?1",
                [&id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(batch_id) = &batch_id {
            transaction.execute(
                "UPDATE intake_batches SET state = 'running'
                 WHERE id = ?1 AND state = 'queued'",
                [batch_id],
            )?;
        }
        transaction.commit()?;
        if changed == 0 {
            return Ok(None);
        }
        let item = self
            .connection
            .query_row(
                &format!("SELECT {ITEM_COLUMNS} FROM intake_batch_items WHERE id = ?1"),
                [&id],
                row_to_item,
            )
            .optional()?;
        Ok(item)
    }

    /// Marks one claimed item terminal and refreshes its batch counters.
    ///
    /// `state` must be one of `indexed`, `queued_adapter`, `cataloged_only`,
    /// `skipped`, or `cancelled`.
    pub fn complete_intake_batch_item(
        &mut self,
        item_id: &str,
        state: &str,
        source_id: Option<&str>,
        sha256: Option<&str>,
        storage_path: Option<&Path>,
        pdf_page_count: Option<u32>,
    ) -> Result<()> {
        if !matches!(
            state,
            "indexed" | "queued_adapter" | "cataloged_only" | "skipped" | "cancelled"
        ) {
            return Err(Error::InvalidIntake(format!(
                "`{state}` is not a terminal intake batch item state"
            )));
        }
        let storage_path = storage_path
            .map(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::InvalidIntake("storage path is not Unicode".to_owned()))
            })
            .transpose()?;
        let batch_id: String = self
            .connection
            .query_row(
                "SELECT batch_id FROM intake_batch_items WHERE id = ?1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "intake batch item",
                id: item_id.to_owned(),
            })?;
        self.connection.execute(
            "UPDATE intake_batch_items
             SET state = ?2, source_id = COALESCE(?3, source_id),
                 sha256 = COALESCE(?4, sha256), storage_path = COALESCE(?5, storage_path),
                 pdf_page_count = COALESCE(?6, pdf_page_count), error = NULL,
                 processed_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![
                item_id,
                state,
                source_id,
                sha256,
                storage_path,
                pdf_page_count.map(i64::from),
            ],
        )?;
        self.refresh_batch_counters(&batch_id)?;
        Ok(())
    }

    /// Marks one item failed with a diagnostic; the batch continues.
    pub fn fail_intake_batch_item(&mut self, item_id: &str, error: &str) -> Result<()> {
        let batch_id: String = self
            .connection
            .query_row(
                "SELECT batch_id FROM intake_batch_items WHERE id = ?1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "intake batch item",
                id: item_id.to_owned(),
            })?;
        self.connection.execute(
            "UPDATE intake_batch_items
             SET state = 'failed', error = ?2, processed_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![item_id, error],
        )?;
        self.refresh_batch_counters(&batch_id)?;
        Ok(())
    }

    /// Recomputes a batch's counters and lifecycle state from its items.
    pub fn refresh_batch_counters(&mut self, batch_id: &str) -> Result<()> {
        let (total, indexed, queued, cataloged, failed, pages, pending): (
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = self.connection.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(state = 'indexed'), 0),
                    COALESCE(SUM(state = 'queued_adapter'), 0),
                    COALESCE(SUM(state = 'cataloged_only'), 0),
                    COALESCE(SUM(state = 'failed'), 0),
                    COALESCE(SUM(pdf_page_count), 0),
                    COALESCE(SUM(state IN ('pending', 'processing')), 0)
             FROM intake_batch_items WHERE batch_id = ?1",
            [batch_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )?;
        let current: String = self.connection.query_row(
            "SELECT state FROM intake_batches WHERE id = ?1",
            [batch_id],
            |row| row.get(0),
        )?;
        let (state, finished) = if matches!(current.as_str(), "paused" | "cancelled") {
            (current, false)
        } else if pending > 0 {
            ("running".to_owned(), false)
        } else if failed > 0 {
            ("failed".to_owned(), true)
        } else {
            ("completed".to_owned(), true)
        };
        self.connection.execute(
            "UPDATE intake_batches
             SET total_files = ?2, indexed_files = ?3, queued_files = ?4,
                 cataloged_only_files = ?5, failed_files = ?6, pdf_pages_total = ?7,
                 state = ?8,
                 finished_at = CASE WHEN ?9 THEN CURRENT_TIMESTAMP ELSE finished_at END
             WHERE id = ?1",
            params![
                batch_id, total, indexed, queued, cataloged, failed, pages, state, finished,
            ],
        )?;
        Ok(())
    }

    /// Resets items left `processing` by a crash back to `pending`.
    pub fn recover_interrupted_batch_items(&mut self) -> Result<u64> {
        let changed = self.connection.execute(
            "UPDATE intake_batch_items SET state = 'pending'
             WHERE state = 'processing'",
            [],
        )?;
        self.connection.execute(
            "UPDATE intake_batches SET state = 'queued'
             WHERE state = 'running'",
            [],
        )?;
        Ok(u64::try_from(changed).unwrap_or(0))
    }

    /// Records one delivery event for a production.
    pub fn record_production_delivery(&mut self, delivery: &ProductionDelivery) -> Result<()> {
        self.record_delivery(
            &delivery.case_id,
            &delivery.production_id,
            &delivery.source_id,
            &delivery.delivered_name,
            delivery.origin_path.as_deref(),
            delivery.parent_archive_source_id.as_deref(),
            delivery.archive_member_path.as_deref(),
            &delivery.sha256,
            delivery.byte_length,
            delivery.storage_mode,
        )
    }

    /// Records one delivery event from its individual fields.
    #[allow(clippy::too_many_arguments)]
    pub fn record_delivery(
        &mut self,
        case_id: &str,
        production_id: &str,
        source_id: &str,
        delivered_name: &str,
        origin_path: Option<&Path>,
        parent_archive_source_id: Option<&str>,
        archive_member_path: Option<&str>,
        sha256: &str,
        byte_length: u64,
        storage_mode: StorageMode,
    ) -> Result<()> {
        let case_id = CaseId(case_id.to_owned());
        self.require_case(&case_id)?;
        if sha256.len() != 64 {
            return Err(Error::InvalidIntake(
                "a production delivery needs a hexadecimal SHA-256".to_owned(),
            ));
        }
        let origin_path = origin_path
            .map(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::InvalidIntake("origin path is not Unicode".to_owned()))
            })
            .transpose()?;
        self.connection.execute(
            "INSERT INTO production_deliveries
               (id, case_id, production_id, source_id, delivered_name, origin_path,
                parent_archive_source_id, archive_member_path, sha256, byte_length, storage_mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                Uuid::now_v7().to_string(),
                case_id.0,
                production_id,
                source_id,
                delivered_name,
                origin_path,
                parent_archive_source_id,
                archive_member_path,
                sha256,
                sql_u64(byte_length, "delivery bytes")?,
                storage_mode.as_db_str(),
            ],
        )?;
        Ok(())
    }

    /// Records the vault handling of one registered source path.
    pub fn set_source_storage_metadata(
        &mut self,
        source_id: &str,
        storage_mode: StorageMode,
        origin_path: Option<&Path>,
    ) -> Result<()> {
        let origin_path = origin_path
            .map(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::InvalidIntake("origin path is not Unicode".to_owned()))
            })
            .transpose()?;
        self.connection.execute(
            "UPDATE source_locations
             SET storage_mode = ?2, origin_path = COALESCE(?3, origin_path)
             WHERE source_id = ?1",
            params![source_id, storage_mode.as_db_str(), origin_path],
        )?;
        Ok(())
    }

    /// Builds the permanent receipt for one production.
    pub fn production_receipt(
        &self,
        case_id: &CaseId,
        production_id: &str,
    ) -> Result<ProductionReceipt> {
        self.require_case(case_id)?;
        let production_label: String = self
            .connection
            .query_row(
                "SELECT label FROM productions WHERE id = ?1 AND case_id = ?2",
                params![production_id, case_id.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "production",
                id: production_id.to_owned(),
            })?;

        let (deliveries_count, total_bytes): (i64, i64) = self.connection.query_row(
            "SELECT COUNT(*), COALESCE(SUM(byte_length), 0)
             FROM production_deliveries WHERE case_id = ?1 AND production_id = ?2",
            params![case_id.0, production_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let missing_hashes: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM production_deliveries
             WHERE case_id = ?1 AND production_id = ?2
               AND (sha256 IS NULL OR length(sha256) <> 64)",
            params![case_id.0, production_id],
            |row| row.get(0),
        )?;
        let pdf_pages: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM document_pages d
             JOIN sources s ON s.id = d.source_id
             WHERE s.case_id = ?1 AND s.production_id = ?2",
            params![case_id.0, production_id],
            |row| row.get(0),
        )?;
        let indexed_searchable: i64 = self.connection.query_row(
            "SELECT COUNT(DISTINCT s.id) FROM sources s
             JOIN source_segments seg ON seg.source_id = s.id
             WHERE s.case_id = ?1 AND s.production_id = ?2",
            params![case_id.0, production_id],
            |row| row.get(0),
        )?;
        let processing_queued: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM intake_jobs
             WHERE case_id = ?1 AND production_id = ?2
               AND state IN ('queued', 'running', 'importing')",
            params![case_id.0, production_id],
            |row| row.get(0),
        )?;
        let cataloged_without_text: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM sources s
             WHERE s.case_id = ?1 AND s.production_id = ?2
               AND NOT EXISTS (SELECT 1 FROM source_segments seg WHERE seg.source_id = s.id)
               AND NOT EXISTS (
                   SELECT 1 FROM intake_jobs j
                   WHERE j.source_id = s.id AND j.state IN ('queued', 'running', 'importing'))",
            params![case_id.0, production_id],
            |row| row.get(0),
        )?;
        let failed: i64 = self.connection.query_row(
            "SELECT
               (SELECT COUNT(*) FROM intake_batch_items i
                JOIN intake_batches b ON b.id = i.batch_id
                WHERE b.case_id = ?1 AND b.production_id = ?2 AND i.state = 'failed')
             + (SELECT COUNT(*) FROM intake_jobs j
                WHERE j.case_id = ?1 AND j.production_id = ?2
                  AND j.state IN ('failed', 'interrupted'))",
            params![case_id.0, production_id],
            |row| row.get(0),
        )?;

        Ok(ProductionReceipt {
            production_id: production_id.to_owned(),
            production_label,
            files_received: u32::try_from(deliveries_count).unwrap_or(u32::MAX),
            total_bytes: u64::try_from(total_bytes).unwrap_or(0),
            pdf_pages: u32::try_from(pdf_pages).unwrap_or(u32::MAX),
            indexed_searchable: u32::try_from(indexed_searchable).unwrap_or(u32::MAX),
            processing_queued: u32::try_from(processing_queued).unwrap_or(u32::MAX),
            cataloged_without_text: u32::try_from(cataloged_without_text).unwrap_or(u32::MAX),
            failed: u32::try_from(failed).unwrap_or(u32::MAX),
            hashes_recorded: deliveries_count > 0 && missing_hashes == 0,
            deliveries_count: u32::try_from(deliveries_count).unwrap_or(u32::MAX),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intake_drop::{DropModality, ScannedDropFile};
    use crate::{ProposedCase, ProposedProduction};

    fn seed() -> (crate::Store, CaseId, String) {
        let mut store = crate::Store::in_memory().expect("store");
        let opened = store
            .open_case(&ProposedCase {
                id: Some("case-batches".to_owned()),
                name: "State v. Batches".to_owned(),
                reference: None,
                jurisdiction: None,
                production: None,
            })
            .expect("case");
        let case_id = CaseId(opened.id);
        let production = store
            .open_production(
                &case_id,
                &ProposedProduction {
                    id: Some("prod-batches".to_owned()),
                    label: "Production 1".to_owned(),
                    received_at: None,
                    producing_party: None,
                    notes: None,
                },
            )
            .expect("production");
        (store, case_id, production.id)
    }

    fn plan(dir: &Path) -> DiscoveryDropPlan {
        let first = dir.join("statement.pdf");
        let second = dir.join("notes.txt");
        std::fs::write(&first, b"pdf-bytes").expect("write pdf");
        std::fs::write(&second, b"hello world").expect("write txt");
        DiscoveryDropPlan {
            suggested_production_label: "Discovery".to_owned(),
            files: vec![
                ScannedDropFile {
                    path: first,
                    logical_name: "statement.pdf".to_owned(),
                    modality: DropModality::Document,
                    byte_length: 9,
                },
                ScannedDropFile {
                    path: second,
                    logical_name: "notes.txt".to_owned(),
                    modality: DropModality::SidecarData,
                    byte_length: 11,
                },
            ],
            skipped: Vec::new(),
        }
    }

    #[test]
    fn batch_enqueue_pause_resume_cancel_and_retry() {
        let dir = tempfile::tempdir().expect("temp");
        let (mut store, case_id, production) = seed();
        let summary = store
            .enqueue_intake_batch(
                &case_id,
                &production,
                &plan(dir.path()),
                StorageMode::Reference,
            )
            .expect("enqueue");
        assert_eq!(summary.total_files, 2);
        assert_eq!(summary.total_bytes, 20);
        assert_eq!(store.intake_batches(&case_id).expect("list").len(), 1);

        let first = store
            .claim_next_intake_batch_item()
            .expect("claim")
            .expect("item");
        assert_eq!(first.state, "processing");
        store.pause_intake_batch(&summary.id).expect("pause");
        assert_eq!(
            store.intake_batch(&summary.id).expect("batch").state,
            "paused"
        );
        // The in-flight item may finish; no new item is claimed while paused.
        store
            .complete_intake_batch_item(&first.id, "indexed", None, None, None, None)
            .expect("complete");
        assert!(
            store
                .claim_next_intake_batch_item()
                .expect("claim")
                .is_none()
        );

        store.resume_intake_batch(&summary.id).expect("resume");
        let second = store
            .claim_next_intake_batch_item()
            .expect("claim")
            .expect("item");
        store
            .fail_intake_batch_item(&second.id, "synthetic failure")
            .expect("fail");
        let batch = store.intake_batch(&summary.id).expect("batch");
        assert_eq!(batch.failed_files, 1);
        assert_eq!(batch.indexed_files, 1);
        assert_eq!(batch.state, "failed");

        assert_eq!(
            store.retry_failed_batch_items(&summary.id).expect("retry"),
            1
        );
        assert_eq!(
            store.intake_batch(&summary.id).expect("batch").state,
            "running"
        );

        store.cancel_intake_batch(&summary.id).expect("cancel");
        assert!(
            store
                .claim_next_intake_batch_item()
                .expect("claim")
                .is_none()
        );
    }

    #[test]
    fn recovery_resets_processing_items_without_losing_committed_work() {
        let dir = tempfile::tempdir().expect("temp");
        let (mut store, case_id, production) = seed();
        let summary = store
            .enqueue_intake_batch(
                &case_id,
                &production,
                &plan(dir.path()),
                StorageMode::Reference,
            )
            .expect("enqueue");
        let first = store
            .claim_next_intake_batch_item()
            .expect("claim")
            .expect("item");
        store
            .complete_intake_batch_item(&first.id, "indexed", None, None, None, None)
            .expect("complete");
        let in_flight = store
            .claim_next_intake_batch_item()
            .expect("claim")
            .expect("item");
        assert_eq!(in_flight.state, "processing");

        assert_eq!(store.recover_interrupted_batch_items().expect("recover"), 1);
        let items = store.intake_batch_items(&summary.id).expect("items");
        assert_eq!(
            items.iter().filter(|item| item.state == "indexed").count(),
            1
        );
        assert_eq!(
            items.iter().filter(|item| item.state == "pending").count(),
            1
        );
    }

    #[test]
    fn production_receipt_counts_deliveries_pages_and_failures() {
        let dir = tempfile::tempdir().expect("temp");
        let (mut store, case_id, production) = seed();
        let source_id = "receipt-source";
        store
            .import_normalized(&crate::NormalizedBatch {
                case_id: case_id.clone(),
                sources: vec![crate::NormalizedSource {
                    id: source_id.to_owned(),
                    production_id: production.clone(),
                    logical_name: "statement.pdf".to_owned(),
                    media_type: "application/pdf".to_owned(),
                    source_kind: crate::SourceKind::Document,
                    temporal_relation: crate::TemporalRelation::Unknown,
                    sha256: "a".repeat(64),
                    byte_length: 9,
                    integrity_status: crate::IntegrityStatus::Available,
                    disclosure_restriction: crate::DisclosureRestriction::Unrestricted,
                    segments: Vec::new(),
                }],
                edges: Vec::new(),
            })
            .expect("import");
        store
            .relink_source(source_id, &dir.path().join("statement.pdf"))
            .ok();
        store
            .record_production_delivery(&ProductionDelivery {
                case_id: case_id.0.clone(),
                production_id: production.clone(),
                source_id: source_id.to_owned(),
                delivered_name: "statement.pdf".to_owned(),
                origin_path: None,
                parent_archive_source_id: None,
                archive_member_path: None,
                sha256: "a".repeat(64),
                byte_length: 9,
                storage_mode: StorageMode::Copy,
            })
            .expect("delivery");
        store
            .upsert_document_page(
                &case_id,
                &crate::DocumentPageStatus {
                    source_id: source_id.to_owned(),
                    page_number: 1,
                    extraction_state: "native_text".to_owned(),
                    extraction_method: Some("exprim-native".to_owned()),
                    extractor_version: None,
                    word_count: Some(12),
                    last_error: None,
                    processed_at: None,
                },
            )
            .expect("page");

        let receipt = store
            .production_receipt(&case_id, &production)
            .expect("receipt");
        assert_eq!(receipt.files_received, 1);
        assert_eq!(receipt.deliveries_count, 1);
        assert_eq!(receipt.total_bytes, 9);
        assert_eq!(receipt.pdf_pages, 1);
        assert!(receipt.hashes_recorded);
        assert_eq!(receipt.failed, 0);
    }
}
