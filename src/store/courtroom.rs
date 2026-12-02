//! Courtroom preparation queries & privileged Cross-Examination Chapter Builder:
//! - Upgraded Pozner & Dodd Witness Statement / Criss-Cross Chart (§ 7.25–7.26)
//! - Privileged Pozner & Dodd Cross-Examination Chapter Builder (§ 10.08)
//! - Plain-language Anderson Proof Outline with independent reporting-lineage
//!   counts and Rule 29 / directed-verdict readiness flags.

use std::collections::HashSet;

use rusqlite::params;
use uuid::Uuid;

use super::{Store, is_intake_state};
use crate::{
    CaseId, ContestedCrossChapter, CrossChapterView, CrossLineView, Error, ExportAudience,
    ExportedWorkProduct, ImpeachmentContrast, ImpeachmentRow, NodeKind, NodeRef,
    ProofAncillaryLink, ProofChargeSection, ProofElementFlags, ProofElementSection, ProofOutline,
    ProofPassageAnchor, ProofPropositionBranch, ProposedCrossChapter, ProposedCrossLine, Result,
    WitnessCrossPlan, WitnessImpeachmentSheet,
};

impl Store {
    /// Builds the upgraded Pozner & Dodd Witness Statement & Impeachment Chart.
    pub(super) fn build_witness_impeachment_sheet(
        &self,
        case_id: &CaseId,
        entity_id: &str,
        audience: ExportAudience,
    ) -> Result<WitnessImpeachmentSheet> {
        let case_name = self.case_name(case_id)?;
        let (witness_name, witness_notes): (String, Option<String>) = self
            .query_one(
                "SELECT display_name, notes FROM entities WHERE id = ?1 AND case_id = ?2",
                params![entity_id, case_id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "entity",
                id: entity_id.to_owned(),
            })?;

        // Gather every non-rejected passage spoken/authored by or attributed to
        // this witness, honoring active non-rejected `current_content_interpretations`.
        let mut stmt_query = self.connection.prepare_cached(
            "SELECT DISTINCT c.id,
                    COALESCE(ci.speaker_entity_id, c.speaker_entity_id) AS eff_speaker,
                    COALESCE(ci.attributed_entity_id, c.attributed_to_entity_id) AS eff_attr,
                    sp_ent.display_name AS speaker_name,
                    c.text,
                    src.logical_name,
                    seg.locator,
                    COALESCE(ci.content_created_at, c.content_created_at, c.raw_time) AS st_time,
                    COALESCE(ci.asserted_start, c.asserted_time) AS as_time,
                    c.review_state,
                    seg.page,
                    seg.start_ms
             FROM content c
             JOIN source_segments seg ON seg.id = c.segment_id
             JOIN sources src ON src.id = seg.source_id
             LEFT JOIN current_content_interpretations ci
               ON ci.content_id = c.id AND ci.char_start IS NULL AND ci.review_state <> 'rejected'
             LEFT JOIN entities sp_ent
               ON sp_ent.id = COALESCE(ci.speaker_entity_id, c.speaker_entity_id)
             WHERE c.case_id = ?1
               AND c.review_state <> 'rejected'
               AND (COALESCE(ci.speaker_entity_id, c.speaker_entity_id) = ?2
                 OR COALESCE(ci.attributed_entity_id, c.attributed_to_entity_id) = ?2)
             ORDER BY COALESCE(ci.content_created_at, c.content_created_at, c.raw_time, ''),
                      src.logical_name,
                      CASE WHEN seg.page IS NULL THEN 1 ELSE 0 END, seg.page,
                      CASE WHEN seg.start_ms IS NULL THEN 1 ELSE 0 END, seg.start_ms,
                      seg.locator, c.id",
        )?;

        #[allow(clippy::type_complexity)]
        let raw_rows: Vec<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            String,
        )> = stmt_query
            .query_map(params![case_id.0, entity_id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        // Deduplicate by content_id in case multiple interpretations touched the same row.
        let mut seen_stmt_ids = HashSet::new();
        let mut dedup_rows = Vec::with_capacity(raw_rows.len());
        for row in raw_rows {
            if seen_stmt_ids.insert(row.0.clone()) {
                dedup_rows.push(row);
            }
        }
        let witness_content_ids: HashSet<String> = seen_stmt_ids;

        let mut direct_edges = self.connection.prepare_cached(
            "SELECT e.relation, e.rationale, e.review_state,
                    other.id, other.text, other.review_state, seg.locator, src.logical_name
             FROM edges e
             JOIN content other
               ON other.id = CASE WHEN e.source_id = ?2 THEN e.target_id ELSE e.source_id END
              AND other.case_id = ?1
             JOIN source_segments seg ON seg.id = other.segment_id
             JOIN sources src ON src.id = seg.source_id
             WHERE e.case_id = ?1
               AND e.source_kind = 'content' AND e.target_kind = 'content'
               AND (e.source_id = ?2 OR e.target_id = ?2)
               AND e.relation IN ('impeaches','contradicts','qualifies','consistent_with','independently_corroborates','explains')
               AND e.review_state <> 'rejected'
               AND other.review_state <> 'rejected'
             ORDER BY CASE e.relation
               WHEN 'impeaches' THEN 1 WHEN 'contradicts' THEN 2
               WHEN 'qualifies' THEN 3 ELSE 4 END, src.logical_name, seg.locator",
        )?;

        let mut prop_topics = self.connection.prepare_cached(
            "SELECT p.id, p.text
             FROM edges e
             JOIN propositions p ON p.id = e.target_id AND p.case_id = ?1
             WHERE e.case_id = ?1 AND e.source_kind = 'content' AND e.source_id = ?2
               AND e.target_kind = 'proposition' AND e.review_state <> 'rejected'
               AND p.review_state <> 'rejected'
             ORDER BY p.text, p.id",
        )?;

        let mut peer_prop_evidence = self.connection.prepare_cached(
            "SELECT e.relation, e.rationale, e.review_state,
                    other.id, other.text, other.review_state, seg.locator, src.logical_name
             FROM edges e
             JOIN content other ON other.id = e.source_id AND other.case_id = ?1
             JOIN source_segments seg ON seg.id = other.segment_id
             JOIN sources src ON src.id = seg.source_id
             WHERE e.case_id = ?1 AND e.source_kind = 'content'
               AND e.target_kind = 'proposition' AND e.target_id = ?2
               AND e.source_id <> ?3
               AND e.review_state <> 'rejected'
               AND other.review_state <> 'rejected'
             ORDER BY src.logical_name, seg.locator",
        )?;

        let mut count_rejected = self.connection.prepare_cached(
            "SELECT count(*) FROM edges
             WHERE case_id = ?1 AND review_state = 'rejected'
               AND ((source_kind = 'content' AND source_id = ?2)
                 OR (target_kind = 'content' AND target_id = ?2))",
        )?;

        let mut unreviewed_items_included = 0u32;
        let mut unverified_citations = 0u32;
        let mut rejected_links_omitted = 0u32;
        let mut rows = Vec::with_capacity(dedup_rows.len());

        for (
            cid,
            eff_speaker,
            eff_attr,
            speaker_name,
            text,
            source,
            locator,
            st_time,
            as_time,
            rev,
        ) in dedup_rows
        {
            if is_intake_state(&rev) {
                unreviewed_items_included = unreviewed_items_included.saturating_add(1);
            }
            if rev != "verified" {
                unverified_citations = unverified_citations.saturating_add(1);
            }
            let rej: u32 = count_rejected
                .query_row(params![case_id.0, cid], |row| row.get(0))
                .unwrap_or(0);
            rejected_links_omitted = rejected_links_omitted.saturating_add(rej);

            let (role, reported_by) = if eff_attr.as_deref() == Some(entity_id)
                && eff_speaker.as_deref() != Some(entity_id)
            {
                ("Attributed / Reported Statement".to_owned(), speaker_name)
            } else {
                ("Direct Statement / Report".to_owned(), None)
            };

            let mut contrasts = Vec::new();
            let mut seen_contrast_ids: HashSet<String> = HashSet::new();

            for edge_row in direct_edges.query_map(params![case_id.0, cid], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })? {
                let (relation, rationale, link_state, other_id, other_text, other_rev, loc, src) =
                    edge_row?;
                let internal = witness_content_ids.contains(&other_id);
                if seen_contrast_ids.insert(other_id) {
                    if is_intake_state(&other_rev) || is_intake_state(&link_state) {
                        unreviewed_items_included = unreviewed_items_included.saturating_add(1);
                    }
                    if other_rev != "verified" {
                        unverified_citations = unverified_citations.saturating_add(1);
                    }
                    contrasts.push(ImpeachmentContrast {
                        relation,
                        internal_inconsistency: internal,
                        source: src,
                        locator: loc,
                        text: other_text,
                        rationale,
                        review_state: other_rev,
                        link_review_state: link_state,
                    });
                }
            }

            let topic_rows: Vec<(String, String)> = prop_topics
                .query_map(params![case_id.0, cid], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let topics: Vec<String> = topic_rows.iter().map(|(_, t)| t.clone()).collect();

            for (prop_id, _) in &topic_rows {
                for peer_row in
                    peer_prop_evidence.query_map(params![case_id.0, prop_id, cid], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                            row.get::<_, String>(6)?,
                            row.get::<_, String>(7)?,
                        ))
                    })?
                {
                    let (
                        relation,
                        rationale,
                        link_state,
                        other_id,
                        other_text,
                        other_rev,
                        loc,
                        src,
                    ) = peer_row?;
                    let internal = witness_content_ids.contains(&other_id);
                    if seen_contrast_ids.insert(other_id) {
                        if is_intake_state(&other_rev) || is_intake_state(&link_state) {
                            unreviewed_items_included = unreviewed_items_included.saturating_add(1);
                        }
                        if other_rev != "verified" {
                            unverified_citations = unverified_citations.saturating_add(1);
                        }
                        contrasts.push(ImpeachmentContrast {
                            relation: format!("on same topic ({relation})"),
                            internal_inconsistency: internal,
                            source: src,
                            locator: loc,
                            text: other_text,
                            rationale,
                            review_state: other_rev,
                            link_review_state: link_state,
                        });
                    }
                }
            }

            rows.push(ImpeachmentRow {
                statement_id: cid,
                role,
                reported_by,
                topics,
                source,
                locator,
                statement_time: st_time,
                asserted_time: as_time,
                text,
                review_state: rev,
                contrasts,
            });
        }

        // Build Pozner & Dodd Contested Chapters around contested propositions
        // touched by at least one of this witness's statements.
        let mut prop_stmt = self.connection.prepare_cached(
            "SELECT id, text FROM propositions
             WHERE case_id = ?1 AND status = 'contested' AND review_state <> 'rejected'
             ORDER BY text, id",
        )?;
        let props: Vec<(String, String)> = prop_stmt
            .query_map(params![case_id.0], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut prop_ev_stmt = self.connection.prepare_cached(
            "SELECT c.id, e.relation, src.logical_name, seg.locator, c.text,
                    c.review_state, e.review_state, e.rationale
             FROM edges e
             JOIN content c ON e.source_kind = 'content' AND e.source_id = c.id
             JOIN source_segments seg ON seg.id = c.segment_id
             JOIN sources src ON src.id = seg.source_id
             WHERE e.case_id = ?1
               AND e.target_kind = 'proposition'
               AND e.target_id = ?2
               AND e.review_state <> 'rejected'
               AND c.review_state <> 'rejected'
             ORDER BY e.relation, src.logical_name, seg.locator",
        )?;

        let mut contested_chapters = Vec::new();
        for (prop_id, prop_text) in props {
            let linked: Vec<(String, ImpeachmentContrast)> = prop_ev_stmt
                .query_map(params![case_id.0, prop_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        ImpeachmentContrast {
                            relation: row.get(1)?,
                            internal_inconsistency: false,
                            source: row.get(2)?,
                            locator: row.get(3)?,
                            text: row.get(4)?,
                            review_state: row.get(5)?,
                            link_review_state: row.get(6)?,
                            rationale: row.get(7)?,
                        },
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;

            let mut witness_commitments = Vec::new();
            let mut contrary_anchors = Vec::new();
            for (cid, mut item) in linked {
                if witness_content_ids.contains(&cid) {
                    item.internal_inconsistency = false;
                    witness_commitments.push(item);
                } else {
                    contrary_anchors.push(item);
                }
            }
            if !witness_commitments.is_empty() {
                contested_chapters.push(ContestedCrossChapter {
                    proposition_id: prop_id,
                    proposition_text: prop_text,
                    witness_commitments,
                    contrary_anchors,
                });
            }
        }

        // Rule 28: structural privilege boundary — never query advocacy_items for Disclosable.
        let cross_examination_points = if audience.includes_privileged() {
            let mut adv = self.connection.prepare_cached(
                "SELECT id, title, body, version, author
                 FROM advocacy_items current
                 WHERE case_id = ?1 AND kind = 'cross_examination_point'
                   AND NOT EXISTS (
                       SELECT 1 FROM advocacy_items later
                       WHERE later.supersedes_advocacy_id = current.id
                   )
                 ORDER BY title, id",
            )?;
            adv.query_map([&case_id.0], |row| {
                Ok(ExportedWorkProduct {
                    id: row.get(0)?,
                    kind: "cross_examination_point".to_owned(),
                    title: row.get(1)?,
                    body: row.get(2)?,
                    version: row.get(3)?,
                    author: row.get(4)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };

        Ok(WitnessImpeachmentSheet {
            case_id: case_id.0.clone(),
            case_name,
            entity_id: entity_id.to_owned(),
            witness_name,
            witness_notes,
            audience: audience.as_str().to_owned(),
            includes_privileged: audience.includes_privileged(),
            unverified_citations,
            contested_chapters,
            rows,
            cross_examination_points,
            unreviewed_items_included,
            rejected_links_omitted,
            disclosure_warnings: self.disclosure_warnings(case_id)?,
        })
    }

    // ----- Privileged Pozner & Dodd Cross-Examination Chapter Builder --------

    /// Creates one editable Pozner & Dodd cross-examination chapter for a person witness.
    pub fn create_cross_chapter(
        &self,
        case_id: &CaseId,
        proposal: &ProposedCrossChapter,
    ) -> Result<String> {
        self.require_case(case_id)?;
        let title = proposal.title.trim();
        if title.is_empty() {
            return Err(Error::InvalidAuthoring(
                "cross-examination chapter must have a title".to_owned(),
            ));
        }
        let author = proposal.author.trim();
        if author.is_empty() {
            return Err(Error::InvalidAuthoring(
                "cross-examination chapter must name its author".to_owned(),
            ));
        }
        let next_ordinal: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM cross_chapters
             WHERE case_id = ?1 AND witness_entity_id = ?2",
            params![case_id.0, proposal.witness_entity_id],
            |row| row.get(0),
        )?;
        let id = Uuid::now_v7().to_string();
        let goal = proposal
            .goal
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        self.connection
            .prepare_cached(
                "INSERT INTO cross_chapters
                   (id, case_id, witness_entity_id, ordinal, title, goal, created_by, updated_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            )?
            .execute(params![
                id,
                case_id.0,
                proposal.witness_entity_id,
                next_ordinal,
                title,
                goal,
                author,
            ])?;
        Ok(id)
    }

    /// Updates a cross-examination chapter's title and goal in place.
    pub fn update_cross_chapter(
        &self,
        case_id: &CaseId,
        chapter_id: &str,
        title: &str,
        goal: Option<&str>,
        author: &str,
    ) -> Result<()> {
        let title = title.trim();
        let author = author.trim();
        if title.is_empty() || author.is_empty() {
            return Err(Error::InvalidAuthoring(
                "chapter title and editor name cannot be empty".to_owned(),
            ));
        }
        let goal = goal.map(str::trim).filter(|s| !s.is_empty());
        let updated = self
            .connection
            .prepare_cached(
                "UPDATE cross_chapters
                    SET title = ?3,
                        goal = ?4,
                        updated_by = ?5,
                        updated_at = datetime('now')
                  WHERE id = ?1 AND case_id = ?2",
            )?
            .execute(params![chapter_id, case_id.0, title, goal, author])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "cross_chapter",
                id: chapter_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Reorders a witness's cross-examination chapters to match `ordered_chapter_ids`.
    pub fn reorder_cross_chapters(
        &mut self,
        case_id: &CaseId,
        witness_entity_id: &str,
        ordered_chapter_ids: &[String],
        author: &str,
    ) -> Result<()> {
        let author = author.trim();
        if author.is_empty() {
            return Err(Error::InvalidAuthoring(
                "editor name cannot be empty".to_owned(),
            ));
        }
        let tx = self.connection.transaction()?;
        for (idx, chapter_id) in ordered_chapter_ids.iter().enumerate() {
            let ordinal = i64::try_from(idx + 1).unwrap_or(i64::MAX);
            let updated = tx
                .prepare_cached(
                    "UPDATE cross_chapters
                        SET ordinal = ?4,
                            updated_by = ?5,
                            updated_at = datetime('now')
                      WHERE id = ?1 AND case_id = ?2 AND witness_entity_id = ?3",
                )?
                .execute(params![
                    chapter_id,
                    case_id.0,
                    witness_entity_id,
                    ordinal,
                    author
                ])?;
            if updated == 0 {
                return Err(Error::NotFound {
                    kind: "cross_chapter",
                    id: chapter_id.clone(),
                });
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a cross-examination chapter and its lines (never touches `content`).
    pub fn delete_cross_chapter(&self, case_id: &CaseId, chapter_id: &str) -> Result<()> {
        let deleted = self
            .connection
            .prepare_cached("DELETE FROM cross_chapters WHERE id = ?1 AND case_id = ?2")?
            .execute(params![chapter_id, case_id.0])?;
        if deleted == 0 {
            return Err(Error::NotFound {
                kind: "cross_chapter",
                id: chapter_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Appends one leading-fact line to a cross-examination chapter.
    pub fn add_cross_chapter_line(
        &self,
        case_id: &CaseId,
        chapter_id: &str,
        proposal: &ProposedCrossLine,
    ) -> Result<String> {
        let stmt_text = proposal.leading_statement.trim();
        let author = proposal.author.trim();
        if stmt_text.is_empty() || author.is_empty() {
            return Err(Error::InvalidAuthoring(
                "leading statement and author cannot be empty".to_owned(),
            ));
        }
        let next_ordinal: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM cross_chapter_lines
             WHERE chapter_id = ?1 AND case_id = ?2",
            params![chapter_id, case_id.0],
            |row| row.get(0),
        )?;
        let id = Uuid::now_v7().to_string();
        let content_id = proposal
            .content_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tactic_note = proposal
            .tactic_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        self.connection
            .prepare_cached(
                "INSERT INTO cross_chapter_lines
                   (id, chapter_id, case_id, ordinal, leading_statement,
                    content_id, tactic_note, created_by, updated_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            )?
            .execute(params![
                id,
                chapter_id,
                case_id.0,
                next_ordinal,
                stmt_text,
                content_id,
                tactic_note,
                author,
            ])?;
        Ok(id)
    }

    /// Updates one leading-fact line in place (keeping underlying `content` immutable).
    pub fn update_cross_chapter_line(
        &self,
        case_id: &CaseId,
        line_id: &str,
        proposal: &ProposedCrossLine,
    ) -> Result<()> {
        let stmt_text = proposal.leading_statement.trim();
        let author = proposal.author.trim();
        if stmt_text.is_empty() || author.is_empty() {
            return Err(Error::InvalidAuthoring(
                "leading statement and author cannot be empty".to_owned(),
            ));
        }
        let content_id = proposal
            .content_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tactic_note = proposal
            .tactic_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let updated = self
            .connection
            .prepare_cached(
                "UPDATE cross_chapter_lines
                    SET leading_statement = ?3,
                        content_id = ?4,
                        tactic_note = ?5,
                        updated_by = ?6,
                        updated_at = datetime('now')
                  WHERE id = ?1 AND case_id = ?2",
            )?
            .execute(params![
                line_id,
                case_id.0,
                stmt_text,
                content_id,
                tactic_note,
                author,
            ])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "cross_chapter_line",
                id: line_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Reorders leading-fact lines within one cross-examination chapter.
    pub fn reorder_cross_chapter_lines(
        &mut self,
        case_id: &CaseId,
        chapter_id: &str,
        ordered_line_ids: &[String],
        author: &str,
    ) -> Result<()> {
        let author = author.trim();
        if author.is_empty() {
            return Err(Error::InvalidAuthoring(
                "editor name cannot be empty".to_owned(),
            ));
        }
        let tx = self.connection.transaction()?;
        for (idx, line_id) in ordered_line_ids.iter().enumerate() {
            let ordinal = i64::try_from(idx + 1).unwrap_or(i64::MAX);
            let updated = tx
                .prepare_cached(
                    "UPDATE cross_chapter_lines
                        SET ordinal = ?4,
                            updated_by = ?5,
                            updated_at = datetime('now')
                      WHERE id = ?1 AND case_id = ?2 AND chapter_id = ?3",
                )?
                .execute(params![line_id, case_id.0, chapter_id, ordinal, author])?;
            if updated == 0 {
                return Err(Error::NotFound {
                    kind: "cross_chapter_line",
                    id: line_id.clone(),
                });
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes one leading-fact line without touching any underlying evidence.
    pub fn delete_cross_chapter_line(&self, case_id: &CaseId, line_id: &str) -> Result<()> {
        let deleted = self
            .connection
            .prepare_cached("DELETE FROM cross_chapter_lines WHERE id = ?1 AND case_id = ?2")?
            .execute(params![line_id, case_id.0])?;
        if deleted == 0 {
            return Err(Error::NotFound {
                kind: "cross_chapter_line",
                id: line_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Loads the privileged Pozner & Dodd § 10.08 prepared Cross-Examination Plan
    /// for one witness, resolving every pinned `content_id` to its exact source,
    /// locator, verbatim text, and Rule 17 verification status.
    pub fn cross_examination_plan(
        &self,
        case_id: &CaseId,
        witness_entity_id: &str,
    ) -> Result<WitnessCrossPlan> {
        let case_name = self.case_name(case_id)?;
        let (witness_name, witness_notes): (String, Option<String>) = self
            .query_one(
                "SELECT display_name, notes FROM entities WHERE id = ?1 AND case_id = ?2",
                params![witness_entity_id, case_id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "entity",
                id: witness_entity_id.to_owned(),
            })?;

        let mut chapter_stmt = self.connection.prepare_cached(
            "SELECT id, ordinal, title, goal, updated_by, updated_at
             FROM cross_chapters
             WHERE case_id = ?1 AND witness_entity_id = ?2
             ORDER BY ordinal ASC, id ASC",
        )?;
        let raw_chapters: Vec<(String, u32, String, Option<String>, String, String)> = chapter_stmt
            .query_map(params![case_id.0, witness_entity_id], |row| {
                Ok((
                    row.get(0)?,
                    u32::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut line_stmt = self.connection.prepare_cached(
            "SELECT l.id, l.ordinal, l.leading_statement, l.content_id,
                    src.logical_name, seg.locator, c.text, c.review_state, l.tactic_note
             FROM cross_chapter_lines l
             LEFT JOIN content c ON c.id = l.content_id AND c.case_id = l.case_id
             LEFT JOIN source_segments seg ON seg.id = c.segment_id
             LEFT JOIN sources src ON src.id = seg.source_id
             WHERE l.chapter_id = ?1 AND l.case_id = ?2
             ORDER BY l.ordinal ASC, l.id ASC",
        )?;

        let mut unverified_citations = 0u32;
        let mut chapters = Vec::with_capacity(raw_chapters.len());
        for (id, ordinal, title, goal, updated_by, updated_at) in raw_chapters {
            let lines: Vec<CrossLineView> = line_stmt
                .query_map(params![id, case_id.0], |row| {
                    Ok(CrossLineView {
                        id: row.get(0)?,
                        ordinal: u32::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                        leading_statement: row.get(2)?,
                        content_id: row.get(3)?,
                        source: row.get(4)?,
                        locator: row.get(5)?,
                        verbatim_text: row.get(6)?,
                        review_state: row.get(7)?,
                        tactic_note: row.get(8)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for line in &lines {
                if line.content_id.is_some() && line.review_state.as_deref() != Some("verified") {
                    unverified_citations = unverified_citations.saturating_add(1);
                }
            }
            chapters.push(CrossChapterView {
                id,
                ordinal,
                title,
                goal,
                lines,
                updated_by,
                updated_at,
            });
        }

        Ok(WitnessCrossPlan {
            case_id: case_id.0.clone(),
            case_name,
            witness_entity_id: witness_entity_id.to_owned(),
            witness_name,
            witness_notes,
            unverified_citations,
            chapters,
            disclosure_warnings: self.disclosure_warnings(case_id)?,
        })
    }

    // ----- Plain-language Anderson Proof Outline & Rule 29 Readiness ---------

    /// Builds a courtroom-ready Proof Outline (`Charge -> Element -> Proposition
    /// -> Source Passages`) with independent reporting-lineage counts, perception
    /// transparency, ancillary credibility links, and Rule 29 readiness flags.
    ///
    /// Dismissed charges (`posture = 'dismissed'`) are collapsed into
    /// `dismissed_charges` so resolved counts stay out of active trial exposure.
    pub fn proof_outline(
        &self,
        case_id: &CaseId,
        audience: ExportAudience,
    ) -> Result<ProofOutline> {
        let case_name = self.case_name(case_id)?;

        let mut charge_stmt = self.connection.prepare_cached(
            "SELECT id, label, citation, grade, posture, disposition
             FROM charges
             WHERE case_id = ?1
             ORDER BY CASE posture
               WHEN 'charged' THEN 1 WHEN 'lesser_candidate' THEN 2
               WHEN 'alternative' THEN 3 ELSE 4 END, label, id",
        )?;
        #[allow(clippy::type_complexity)]
        let raw_charges: Vec<(
            String,
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
        )> = charge_stmt
            .query_map([&case_id.0], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut elem_stmt = self.connection.prepare_cached(
            "SELECT id, ordinal, text FROM elements
             WHERE charge_id = ?1
             ORDER BY ordinal ASC, id ASC",
        )?;

        let mut mapping_stmt = self.connection.prepare_cached(
            "SELECT p.id, p.text, el.assessment, p.status, el.notes
             FROM current_element_links el
             JOIN propositions p ON p.id = el.proposition_id AND p.case_id = ?1
             WHERE el.element_id = ?2
               AND p.review_state <> 'rejected'
             ORDER BY CASE el.assessment
               WHEN 'supports' THEN 1 WHEN 'opposes' THEN 2
               WHEN 'uncertain' THEN 3 ELSE 4 END, p.text, p.id",
        )?;

        let mut passage_stmt = self.connection.prepare_cached(
            "SELECT c.id, src.id, e.relation, src.logical_name, seg.locator,
                    seg.page, seg.start_ms, c.text, c.review_state,
                    COALESCE(ci.perception_basis, sp.default_perception_basis)
             FROM edges e
             JOIN content c ON e.source_kind = 'content' AND e.source_id = c.id AND c.case_id = ?1
             JOIN source_segments seg ON seg.id = c.segment_id
             JOIN sources src ON src.id = seg.source_id
             LEFT JOIN current_content_interpretations ci
               ON ci.content_id = c.id AND ci.char_start IS NULL AND ci.review_state <> 'rejected'
             LEFT JOIN current_source_profiles sp
               ON sp.source_id = src.id AND sp.case_id = ?1 AND sp.review_state <> 'rejected'
             WHERE e.case_id = ?1
               AND e.target_kind = 'proposition' AND e.target_id = ?2
               AND e.review_state <> 'rejected'
               AND c.review_state <> 'rejected'
             ORDER BY src.logical_name,
                      CASE WHEN seg.page IS NULL THEN 1 ELSE 0 END, seg.page,
                      CASE WHEN seg.start_ms IS NULL THEN 1 ELSE 0 END, seg.start_ms,
                      seg.locator, c.id",
        )?;

        let mut ancillary_stmt = self.connection.prepare_cached(
            "SELECT e.relation, src.logical_name, seg.locator, other.text,
                    e.rationale, other.review_state
             FROM edges e
             JOIN content other
               ON other.id = CASE WHEN e.source_id = ?2 THEN e.target_id ELSE e.source_id END
              AND other.case_id = ?1
             JOIN source_segments seg ON seg.id = other.segment_id
             JOIN sources src ON src.id = seg.source_id
             WHERE e.case_id = ?1
               AND e.source_kind = 'content' AND e.target_kind = 'content'
               AND (e.source_id = ?2 OR e.target_id = ?2)
               AND e.relation IN ('impeaches','contradicts','qualifies','explains')
               AND e.review_state <> 'rejected'
               AND other.review_state <> 'rejected'
             ORDER BY e.relation, src.logical_name, seg.locator",
        )?;

        let mut active_charges = Vec::new();
        let mut dismissed_charges = Vec::new();

        for (charge_id, label, citation, grade, posture, disposition) in raw_charges {
            let raw_elems: Vec<(String, u32, String)> = elem_stmt
                .query_map([&charge_id], |row| {
                    Ok((
                        row.get(0)?,
                        u32::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                        row.get(2)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;

            let mut elements = Vec::with_capacity(raw_elems.len());
            for (element_id, ordinal, elem_text) in raw_elems {
                let raw_props: Vec<(String, String, String, String, Option<String>)> = mapping_stmt
                    .query_map(params![case_id.0, element_id], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;

                let mut propositions = Vec::with_capacity(raw_props.len());
                let mut supporting_nodes: Vec<NodeRef> = Vec::new();
                let mut supporting_perceptions: Vec<Option<String>> = Vec::new();
                let mut unverified_supporting_locators = 0u32;
                let mut has_supporting_prop = false;

                for (prop_id, prop_text, assessment, status, rationale) in raw_props {
                    let is_supporting = assessment == "supports";
                    if is_supporting {
                        has_supporting_prop = true;
                    }
                    #[allow(clippy::type_complexity)]
                    let raw_passages: Vec<(
                        String,
                        String,
                        String,
                        String,
                        String,
                        Option<u32>,
                        Option<u64>,
                        String,
                        String,
                        Option<String>,
                    )> = passage_stmt
                        .query_map(params![case_id.0, prop_id], |row| {
                            let page: Option<i64> = row.get(5)?;
                            let start_ms: Option<i64> = row.get(6)?;
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                                page.and_then(|v| u32::try_from(v).ok()),
                                start_ms.and_then(|v| u64::try_from(v).ok()),
                                row.get(7)?,
                                row.get(8)?,
                                row.get(9)?,
                            ))
                        })?
                        .collect::<std::result::Result<Vec<_>, _>>()?;

                    let mut seen_cids = HashSet::new();
                    let mut prop_nodes = Vec::new();
                    let mut passages = Vec::new();

                    for (
                        cid,
                        source_id,
                        relation,
                        source,
                        locator,
                        page,
                        start_ms,
                        text,
                        review_state,
                        perception_basis,
                    ) in raw_passages
                    {
                        if !seen_cids.insert(cid.clone()) {
                            continue;
                        }
                        let node = NodeRef::new(NodeKind::Content, cid.clone());
                        let lineage = self.lineage(case_id, &node)?;
                        let lineage_depth = u32::try_from(lineage.members.len()).unwrap_or(1);

                        let ancillary_links: Vec<ProofAncillaryLink> = ancillary_stmt
                            .query_map(params![case_id.0, cid], |row| {
                                Ok(ProofAncillaryLink {
                                    relation: row.get(0)?,
                                    source: row.get(1)?,
                                    locator: row.get(2)?,
                                    text: row.get(3)?,
                                    rationale: row.get(4)?,
                                    review_state: row.get(5)?,
                                })
                            })?
                            .collect::<std::result::Result<Vec<_>, _>>()?;

                        if is_supporting
                            && matches!(
                                relation.as_str(),
                                "supports" | "consistent_with" | "independently_corroborates"
                            )
                        {
                            supporting_nodes.push(node.clone());
                            supporting_perceptions.push(perception_basis.clone());
                            if review_state != "verified" {
                                unverified_supporting_locators =
                                    unverified_supporting_locators.saturating_add(1);
                            }
                        }

                        prop_nodes.push(node);
                        passages.push(ProofPassageAnchor {
                            content_id: cid,
                            source_id,
                            relation,
                            source,
                            locator,
                            page,
                            start_ms,
                            text,
                            review_state,
                            perception_basis,
                            lineage_depth,
                            ancillary_links,
                        });
                    }

                    let prop_count = self.structural_count(case_id, &prop_nodes)?;
                    propositions.push(ProofPropositionBranch {
                        proposition_id: prop_id,
                        text: prop_text,
                        assessment,
                        status,
                        mapping_rationale: rationale,
                        original_files: prop_count.original_files,
                        independent_lineages: prop_count.reporting_lineages,
                        passages,
                    });
                }

                let elem_count = self.structural_count(case_id, &supporting_nodes)?;
                let supporting_citation_count =
                    u32::try_from(supporting_nodes.len()).unwrap_or(u32::MAX);
                let has_firsthand = supporting_perceptions.iter().any(|p| {
                    matches!(
                        p.as_deref(),
                        Some("saw" | "heard" | "measured" | "recorded")
                    )
                });
                let all_known_secondhand = !supporting_perceptions.is_empty()
                    && !has_firsthand
                    && supporting_perceptions.iter().all(|p| {
                        matches!(
                            p.as_deref(),
                            Some("told_by_person" | "read_in_source" | "inferred_or_characterized")
                        )
                    });

                let flags = ProofElementFlags {
                    no_mapped_support: !has_supporting_prop,
                    sole_reporting_lineage: supporting_citation_count >= 2
                        && elem_count.reporting_lineages <= 1,
                    secondhand_only: all_known_secondhand,
                    unverified_supporting_locators,
                };

                elements.push(ProofElementSection {
                    element_id,
                    ordinal,
                    text: elem_text,
                    propositions,
                    supporting_citation_count,
                    supporting_original_files: elem_count.original_files,
                    supporting_independent_lineages: elem_count.reporting_lineages,
                    flags,
                });
            }

            let section = ProofChargeSection {
                charge_id,
                label,
                citation,
                grade,
                posture: posture.clone(),
                disposition,
                elements,
            };
            if posture == "dismissed" {
                dismissed_charges.push(section);
            } else {
                active_charges.push(section);
            }
        }

        Ok(ProofOutline {
            case_id: case_id.0.clone(),
            case_name,
            audience: audience.as_str().to_owned(),
            active_charges,
            dismissed_charges,
            disclosure_warnings: self.disclosure_warnings(case_id)?,
        })
    }
}
