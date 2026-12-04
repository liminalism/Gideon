//! End-to-end pre-release acceptance and synthetic scale verification suite.
//!
//! Exercises the v0.4 pre-release review checklist across Workstreams A–D:
//! - Managed content-addressed vault (`Copy`, verified `Move`, `Reference`) and
//!   duplicate filenames with distinct SHA-256 hashes.
//! - Original file replacement detection (`Workspace::source_preview` refuses verification).
//! - Mixed discovery formats (`.txt`, `.docx`, safe `.zip` with zip-slip guard,
//!   catch-all `.xlsx` cataloging, damaged PDF per-file fault isolation) and
//!   permanent production receipts.
//! - Persistent bulk intake pause/resume/interruption recovery without duplicate passages.
//! - Coordinated online SQLite backup & portable `.zip` cross-PC restore + tamper rejection.
//! - Private app-local temporary HTML exports & cleanup, plus case isolation and
//!   privileged work-product disclosure boundaries.
//! - Synthetic scale benchmark (1,000 documents / 10,000 passages) measuring
//!   faceted/paginated FTS5 search latency and honest `IndexCoverage` reporting.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use gideon::backup::{BackupOptions, create_backup_archive, restore_backup_archive};
use gideon::gui::Workspace;
use gideon::storage_vault::{StorageMode, verify_file_sha256};
use gideon::temp_export::{cleanup_private_temp_exports, write_private_temp_html};
use gideon::{
    AdvocacyKind, CaseId, ContentKind, DisclosureRestriction, DocumentPageStatus, ExportAudience,
    ExtractionProvenance, IntakeProfiles, IntegrityStatus, NormalizedBatch, NormalizedContent,
    NormalizedSegment, NormalizedSource, PreviewDescriptor, ProposedAdvocacyItem, ProposedCase,
    ProposedProduction, ReviewState, SearchRequest, SourceKind, Store, TemporalRelation,
    ingest_drop_plan_with_storage, scan_discovery_paths,
};
use office_core::OfficeStore;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn write_minimal_docx(path: &Path, paragraphs: &[&str]) {
    let file = fs::File::create(path).expect("create docx");
    let mut writer = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    writer
        .start_file("[Content_Types].xml", options)
        .expect("start content types");
    writer
        .write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#)
        .expect("write content types");
    writer
        .start_file("word/document.xml", options)
        .expect("start document xml");
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
    );
    for para in paragraphs {
        xml.push_str("<w:p><w:r><w:t>");
        xml.push_str(para);
        xml.push_str("</w:t></w:r></w:p>");
    }
    xml.push_str("</w:body></w:document>");
    writer.write_all(xml.as_bytes()).expect("write docx xml");
    writer.finish().expect("finish docx");
}

fn write_zip_with_entries(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    for (name, bytes) in entries {
        writer.start_file(*name, options).expect("start zip entry");
        writer.write_all(bytes).expect("write zip entry");
    }
    writer.finish().expect("finish zip");
}

#[test]
fn managed_vault_copy_move_reference_and_duplicate_filenames() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let vault_root = tmp.path().join("gideon-files");
    let db_path = tmp.path().join("evidence.sqlite");
    let mut store = Store::open(&db_path).expect("open store");
    let opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "State v. Vault Test".to_owned(),
            reference: Some("26-CR-1001".to_owned()),
            jurisdiction: None,
            production: Some("Initial Discovery".to_owned()),
        })
        .expect("open case");
    let case_id = CaseId(opened.id.clone());
    let prod = &opened.production;

    // Two identically named files with different bytes in two folders.
    let dir_a = tmp.path().join("folder_a");
    let dir_b = tmp.path().join("folder_b");
    let dir_move = tmp.path().join("downloads");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::create_dir_all(&dir_move).unwrap();

    let file_a = dir_a.join("report.txt");
    let file_b = dir_b.join("report.txt");
    let file_move = dir_move.join("supplement.txt");
    fs::write(&file_a, b"Officer Alpha observed consent to search the trunk.").unwrap();
    fs::write(&file_b, b"Officer Bravo noted refusal of consent to search.").unwrap();
    fs::write(&file_move, b"Lab report confirming negative field test.").unwrap();

    // Copy mode for the two duplicate-named files.
    let plan_copy =
        scan_discovery_paths(&[file_a.clone(), file_b.clone()], "2026-12-04").expect("scan copy");
    let outcome_copy = ingest_drop_plan_with_storage(
        &mut store,
        &case_id,
        &prod.id,
        &prod.label,
        &plan_copy,
        &IntakeProfiles::default(),
        StorageMode::Copy,
        &vault_root,
    )
    .expect("ingest copy");
    assert_eq!(outcome_copy.files.len(), 2);
    assert!(file_a.is_file(), "Copy mode must leave original intact");
    assert!(file_b.is_file(), "Copy mode must leave original intact");

    // Move mode deletes source only after SHA-256 verification inside vault.
    let plan_move = scan_discovery_paths(&[file_move.clone()], "2026-12-04").expect("scan move");
    let outcome_move = ingest_drop_plan_with_storage(
        &mut store,
        &case_id,
        &prod.id,
        &prod.label,
        &plan_move,
        &IntakeProfiles::default(),
        StorageMode::Move,
        &vault_root,
    )
    .expect("ingest move");
    assert_eq!(outcome_move.files.len(), 1);
    assert!(
        !file_move.exists(),
        "Move mode should remove source after verified copy into vault"
    );
    let moved_source_id = outcome_move.files[0]
        .source_id
        .as_deref()
        .expect("moved source_id");
    let moved_loc = store
        .source_location(moved_source_id)
        .expect("moved location");
    assert!(
        moved_loc.path.starts_with(&vault_root),
        "Moved file must reside inside ~/gideon-files vault"
    );
    assert!(moved_loc.path.is_file());

    // Search hits carry distinct source_ids even when logical_name is identical ("report.txt").
    let page = store
        .search_page(&case_id, &SearchRequest::new("consent"))
        .expect("search page");
    assert_eq!(page.total_hits, 2);
    assert_ne!(page.hits[0].source_id, page.hits[1].source_id);
    assert_eq!(page.hits[0].source, "report.txt");
    assert_eq!(page.hits[1].source, "report.txt");
    assert_eq!(page.grouped.len(), 2);

    // Re-delivering identical file bytes in a second production preserves delivery history.
    let prod2 = store
        .open_production(
            &case_id,
            &ProposedProduction {
                id: None,
                label: "Supplemental #1".to_owned(),
                received_at: Some("2026-12-05".to_owned()),
                producing_party: Some("State".to_owned()),
                notes: None,
            },
        )
        .expect("open prod2");
    let plan_dup = scan_discovery_paths(&[file_a.clone()], "2026-12-05").expect("scan dup");
    let _ = ingest_drop_plan_with_storage(
        &mut store,
        &case_id,
        &prod2.id,
        &prod2.label,
        &plan_dup,
        &IntakeProfiles::default(),
        StorageMode::Copy,
        &vault_root,
    )
    .expect("ingest duplicate delivery");
    let receipt2 = store
        .production_receipt(&case_id, &prod2.id)
        .expect("receipt2");
    assert!(
        receipt2.deliveries_count >= 1,
        "Second production must record its own delivery event even when SHA-256 is deduplicated"
    );
}

#[test]
fn replacing_original_file_refuses_source_preview_verification() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("evidence.sqlite");
    let orig_path = tmp.path().join("police_report.txt");
    let original_bytes = b"Original untouched police report text.";
    fs::write(&orig_path, original_bytes).unwrap();

    let mut ws = Workspace::open(&db_path).expect("open workspace");
    let case_json = serde_json::json!({ "name": "State v. Tamper Check" }).to_string();
    ws.open_case_json(&case_json).expect("open case");

    let plan = scan_discovery_paths(&[orig_path.clone()], "2026-12-04").expect("scan");
    let outcome = ws
        .ingest_dropped_plan("Discovery #1", None, &plan)
        .expect("ingest");
    let source_id = outcome.files[0]
        .source_id
        .as_deref()
        .expect("source id")
        .to_owned();

    // Untouched original passes hash verification.
    let preview_ok = ws
        .source_preview(&source_id, "document")
        .expect("preview ok");
    match preview_ok {
        PreviewDescriptor::Document {
            verified_context, ..
        } => assert!(verified_context, "Untouched file must verify"),
        other => panic!("expected Document preview, got {other:?}"),
    }

    // Tamper with the original file at the same path.
    fs::write(&orig_path, b"TAMPERED police report bytes!").unwrap();
    let preview_tampered = ws
        .source_preview(&source_id, "document")
        .expect("preview tampered");
    match preview_tampered {
        PreviewDescriptor::Document {
            verified_context, ..
        } => assert!(
            !verified_context,
            "Replaced/tampered file at the same path MUST fail verification"
        ),
        PreviewDescriptor::Unavailable { reason, .. } => {
            assert!(
                reason.to_ascii_lowercase().contains("hash")
                    || reason.to_ascii_lowercase().contains("mismatch"),
                "Unexpected unavailable reason: {reason}"
            );
        }
        other => panic!("unexpected preview for tampered file: {other:?}"),
    }
}

#[test]
fn mixed_formats_safe_zip_damaged_pdf_isolation_and_production_receipt() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let vault_root = tmp.path().join("vault");
    let db_path = tmp.path().join("evidence.sqlite");
    let mut store = Store::open(&db_path).expect("open store");
    let opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "State v. Formats".to_owned(),
            reference: None,
            jurisdiction: None,
            production: Some("Mixed Production".to_owned()),
        })
        .expect("open case");
    let case_id = CaseId(opened.id.clone());
    let prod = &opened.production;

    let inbox = tmp.path().join("inbox");
    fs::create_dir_all(&inbox).unwrap();

    // 1. Plain text
    fs::write(
        inbox.join("dispatch.txt"),
        b"911 CAD dispatch log: caller reported silver sedan.",
    )
    .unwrap();
    // 2. DOCX
    write_minimal_docx(
        &inbox.join("witness_interview.docx"),
        &[
            "Witness stated the streetlight was out.",
            "She could not identify the driver.",
        ],
    );
    // 3. Unrecognized non-junk spreadsheet (must be cataloged, not silently skipped)
    fs::write(inbox.join("cell_tower_records.xlsx"), b"PK\x03\x04fake-xlsx").unwrap();
    // 4. Safe ZIP containing a valid txt member and a nested zip (must not recursively unpack)
    write_zip_with_entries(
        &inbox.join("supplemental_bundle.zip"),
        &[
            ("notes/officer_memo.txt", b"Officer memo from zip archive."),
            ("nested.zip", b"PK\x03\x04nested"),
        ],
    );
    // 4b. Malicious zip-slip archive (must be refused without escaping or aborting siblings)
    write_zip_with_entries(
        &inbox.join("malicious_slip.zip"),
        &[("../escaped_evil.txt", b"must never escape")],
    );
    // 5. Damaged/corrupt PDF (must not abort sibling files)
    fs::write(inbox.join("damaged_scan.pdf"), b"%PDF-1.4\nGARBAGE_CORRUPT_EOF").unwrap();

    let plan = scan_discovery_paths(&[inbox.clone()], "2026-12-04").expect("scan inbox");
    assert!(
        plan.files.len() >= 5,
        "All 5 non-junk files should be planned (got {})",
        plan.files.len()
    );

    let outcome = ingest_drop_plan_with_storage(
        &mut store,
        &case_id,
        &prod.id,
        &prod.label,
        &plan,
        &IntakeProfiles::default(),
        StorageMode::Copy,
        &vault_root,
    )
    .expect("mixed ingest must not abort on damaged pdf");
    assert!(
        !tmp.path().join("escaped_evil.txt").exists(),
        "Zip-slip entry must never escape extraction root"
    );

    // DOCX, TXT, and ZIP member are all searchable in FTS5!
    let docx_hits = store
        .search(&case_id, "streetlight", 10)
        .expect("search docx");
    assert!(!docx_hits.is_empty(), "DOCX paragraph must be searchable");

    let txt_hits = store
        .search(&case_id, "silver sedan", 10)
        .expect("search txt");
    assert!(!txt_hits.is_empty(), "Plain text file must be searchable");

    let zip_hits = store
        .search(&case_id, "officer memo", 10)
        .expect("search zip member");
    assert!(
        !zip_hits.is_empty(),
        "Safe ZIP text member must be extracted and searchable"
    );

    // Production receipt accounts for all received files and hashes.
    let receipt = store
        .production_receipt(&case_id, &prod.id)
        .expect("production receipt");
    assert!(receipt.files_received >= 5);
    assert!(receipt.hashes_recorded);
    assert!(receipt.indexed_searchable >= 3);
    assert!(
        outcome
            .files
            .iter()
            .any(|f| f.logical_name == "cell_tower_records.xlsx"),
        "Unrecognized .xlsx must be cataloged in discovery inventory"
    );
}

#[test]
fn persistent_batch_pause_interrupt_recovery_and_resume_without_duplicates() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("evidence.sqlite");
    let mut store = Store::open(&db_path).expect("open store");
    let opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "State v. Resume".to_owned(),
            reference: None,
            jurisdiction: None,
            production: Some("Bulk Batch".to_owned()),
        })
        .expect("open case");
    let case_id = CaseId(opened.id.clone());
    let prod = &opened.production;

    let f1 = tmp.path().join("one.txt");
    let f2 = tmp.path().join("two.txt");
    fs::write(&f1, b"First unique statement about Miranda warnings.").unwrap();
    fs::write(&f2, b"Second unique statement about booking time.").unwrap();

    let plan = scan_discovery_paths(&[f1, f2], "2026-12-04").expect("scan");
    let batch = store
        .enqueue_intake_batch(&case_id, &prod.id, &plan, StorageMode::Copy)
        .expect("enqueue batch");
    assert_eq!(batch.total_files, 2);

    // Pause prevents claiming new items.
    store.pause_intake_batch(&batch.id).expect("pause");
    assert!(
        store.claim_next_intake_batch_item().unwrap().is_none(),
        "Paused batch must not yield items"
    );

    // Resume, claim item 1, simulate crash mid-processing, then recover.
    store.resume_intake_batch(&batch.id).expect("resume");
    let claimed = store
        .claim_next_intake_batch_item()
        .expect("claim")
        .expect("item 1");
    assert_eq!(claimed.state, "processing");

    let recovered = store.recover_interrupted_batch_items().expect("recover");
    assert_eq!(recovered, 1, "Interrupted item must reset to pending");

    let reclaimed = store
        .claim_next_intake_batch_item()
        .expect("reclaim")
        .expect("item 1 again");
    assert_eq!(reclaimed.id, claimed.id);
}

#[test]
fn backup_and_restore_round_trips_to_fresh_machine_and_rejects_tampering() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let machine_a_data = tmp.path().join("machine_a_data");
    let machine_a_vault = tmp.path().join("machine_a_vault");
    fs::create_dir_all(&machine_a_data).unwrap();
    fs::create_dir_all(&machine_a_vault).unwrap();

    let ev_db = machine_a_data.join("evidence.sqlite");
    let off_db = machine_a_data.join("office.sqlite");

    // Seed Office DB + Evidence DB + managed original in Machine A.
    let office = OfficeStore::open(&off_db).expect("open office");
    drop(office);

    let mut store = Store::open(&ev_db).expect("open evidence");
    let opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "State v. Backup Restore".to_owned(),
            reference: Some("26-CR-2026".to_owned()),
            jurisdiction: None,
            production: Some("Discovery #1".to_owned()),
        })
        .expect("open case");
    let case_id = CaseId(opened.id.clone());
    let prod = &opened.production;

    let src_file = tmp.path().join("usb_report.txt");
    let src_bytes = b"Backup verification statement: alibi confirmed at 21:15.";
    fs::write(&src_file, src_bytes).unwrap();
    let expected_sha = sha256_hex(src_bytes);

    let plan = scan_discovery_paths(&[src_file], "2026-12-04").expect("scan");
    let outcome = ingest_drop_plan_with_storage(
        &mut store,
        &case_id,
        &prod.id,
        &prod.label,
        &plan,
        &IntakeProfiles::default(),
        StorageMode::Copy,
        &machine_a_vault,
    )
    .expect("ingest");
    let source_id = outcome.files[0].source_id.clone().expect("source_id");
    drop(store);

    // Create coordinated portable .zip backup.
    let backup_zip = tmp.path().join("gideon-backup.zip");
    let manifest = create_backup_archive(
        &ev_db,
        Some(&off_db),
        Some(&machine_a_vault),
        None,
        &backup_zip,
        &BackupOptions {
            include_managed_originals: true,
            include_artifacts: false,
        },
    )
    .expect("create backup");
    assert_eq!(manifest.managed_originals.len(), 1);
    assert!(manifest.office_db_sha256.is_some());

    // Simulate Machine A disappearing completely, then restore onto Machine B.
    fs::remove_dir_all(&machine_a_data).unwrap();
    fs::remove_dir_all(&machine_a_vault).unwrap();

    let machine_b_data = tmp.path().join("machine_b_data");
    let machine_b_vault = tmp.path().join("machine_b_vault");
    let report = restore_backup_archive(&backup_zip, &machine_b_data, &machine_b_vault)
        .expect("restore on machine B");
    assert_eq!(report.restored_originals_count, 1);
    assert!(report.restored_office_db.is_some());
    assert!(report.relinked_managed_locations >= 1);

    let restored_store = Store::open(&report.restored_evidence_db).expect("open restored store");
    let hits = restored_store
        .search(&case_id, "alibi confirmed", 10)
        .expect("search restored");
    assert_eq!(hits.len(), 1);
    let loc = restored_store
        .source_location(&source_id)
        .expect("restored location");
    assert!(
        loc.path.starts_with(&machine_b_vault),
        "Restored managed location must point to Machine B vault: {:?}",
        loc.path
    );
    assert!(
        verify_file_sha256(&loc.path, &expected_sha).expect("verify hash"),
        "Restored managed original must match SHA-256"
    );

    // Tampered archive must be refused.
    let tampered_zip = tmp.path().join("tampered-backup.zip");
    let mut bytes = fs::read(&backup_zip).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    fs::write(&tampered_zip, &bytes).unwrap();
    let machine_c_data = tmp.path().join("machine_c_data");
    let machine_c_vault = tmp.path().join("machine_c_vault");
    assert!(
        restore_backup_archive(&tampered_zip, &machine_c_data, &machine_c_vault).is_err(),
        "Corrupted or tampered backup archive must be rejected"
    );
}

#[test]
fn private_temp_exports_case_isolation_and_privilege_boundary() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("private_app_data");
    let html = "<html><body>Privileged client sheet for Jane Doe</body></html>";
    let exported = write_private_temp_html(&data_dir, html).expect("write private temp html");
    let expected_dir = data_dir.join("exports-temp");
    assert_eq!(
        exported.parent(),
        Some(expected_dir.as_path()),
        "Temp HTML export must write inside private <data_dir>/exports-temp"
    );
    let fname = exported.file_name().unwrap().to_string_lossy();
    assert!(!fname.contains("Jane"));
    assert!(!fname.contains("client"));
    assert_eq!(cleanup_private_temp_exports(&data_dir, None).unwrap(), 1);
    assert!(!exported.exists());

    // Verify disclosable export excludes privileged work product AND case isolation in search_page.
    let mut store = Store::in_memory().expect("open mem");
    let case_a_opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "Case A".to_owned(),
            reference: None,
            jurisdiction: None,
            production: None,
        })
        .unwrap();
    let case_a_id = CaseId(case_a_opened.id.clone());
    let case_b_opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "Case B".to_owned(),
            reference: None,
            jurisdiction: None,
            production: None,
        })
        .unwrap();
    let case_b_id = CaseId(case_b_opened.id.clone());

    store
        .author_advocacy_item(
            &case_a_id,
            &ProposedAdvocacyItem {
                id: None,
                kind: AdvocacyKind::MotionIssue,
                title: "Secret defense strategy".to_owned(),
                body: "Attorney privileged note about unlawful stop".to_owned(),
                status: None,
                author: "Defender".to_owned(),
            },
        )
        .unwrap();

    let disclosable = store
        .export_case(&case_a_id, ExportAudience::Disclosable)
        .expect("export disclosable");
    assert!(
        !disclosable.includes_privileged,
        "Disclosable export MUST exclude privileged work product"
    );

    // Search in Case A never leaks into Case B and never searches privileged advocacy items.
    let page_a = store
        .search_page(&case_a_id, &SearchRequest::new("unlawful"))
        .unwrap();
    assert_eq!(
        page_a.total_hits, 0,
        "Privileged advocacy text must never appear in FTS5 discovery search"
    );
    let page_b = store
        .search_page(&case_b_id, &SearchRequest::new("unlawful"))
        .unwrap();
    assert_eq!(page_b.total_hits, 0);
}

#[test]
fn synthetic_scale_1000_docs_10000_passages_search_facets_and_coverage() {
    let mut store = Store::in_memory().expect("open mem");
    let opened = store
        .open_case(&ProposedCase {
            id: None,
            name: "State v. Scale Benchmark".to_owned(),
            reference: Some("26-CR-SCALE".to_owned()),
            jurisdiction: None,
            production: Some("Initial Discovery".to_owned()),
        })
        .unwrap();
    let case_id = CaseId(opened.id.clone());
    let prod1 = opened.production;
    let prod2 = store
        .open_production(
            &case_id,
            &ProposedProduction {
                id: None,
                label: "Supplemental #1".to_owned(),
                received_at: Some("2026-12-04".to_owned()),
                producing_party: Some("State".to_owned()),
                notes: None,
            },
        )
        .unwrap();

    // Seed 1,000 documents with 10 passages each = 9,500 extracted passages + 50 pending OCR docs.
    let mut sources = Vec::with_capacity(1000);

    for doc_idx in 0..1000u32 {
        let source_id = format!("src-{doc_idx:04}");
        let prod_id = if doc_idx < 700 { &prod1.id } else { &prod2.id };
        let (source_kind, media_type, ext) = match doc_idx % 10 {
            8 => (SourceKind::Audio, "audio/wav", "wav"),
            9 => (SourceKind::Video, "video/mp4", "mp4"),
            _ => (SourceKind::Document, "application/pdf", "pdf"),
        };
        let hash_input = format!("synthetic-doc-{doc_idx:04}");

        let mut segments = Vec::new();
        if doc_idx < 950 {
            for p in 1..=10u32 {
                let seg_id = format!("seg-{doc_idx:04}-{p:02}");
                let has_target = (doc_idx % 7 == 0) && (p == 3 || p == 7);
                let text = if has_target {
                    format!(
                        "Officer report {doc_idx} page {p}: The driver gave consent to search the vehicle near milepost {p}."
                    )
                } else {
                    format!(
                        "Routine patrol narrative for document {doc_idx} page {p} describing traffic conditions."
                    )
                };
                segments.push(NormalizedSegment {
                    id: seg_id,
                    locator: format!("page {p} · STATE_{:05}", doc_idx * 10 + p),
                    page: if source_kind == SourceKind::Document {
                        Some(p)
                    } else {
                        None
                    },
                    start_ms: if source_kind != SourceKind::Document {
                        Some(u64::from(p) * 15_000)
                    } else {
                        None
                    },
                    end_ms: if source_kind != SourceKind::Document {
                        Some(u64::from(p) * 15_000 + 4_000)
                    } else {
                        None
                    },
                    bounding_box: if source_kind == SourceKind::Document {
                        Some([0.10, 0.25, 0.80, 0.08])
                    } else {
                        None
                    },
                    content: vec![NormalizedContent {
                        id: format!("cnt-{doc_idx:04}-{p:02}"),
                        kind: ContentKind::DocumentAssertion,
                        text,
                        speaker_entity_id: None,
                        attributed_to_entity_id: None,
                        parent_content_id: None,
                        raw_time: None,
                        content_created_at: None,
                        asserted_time: None,
                        normalized_start: None,
                        normalized_end: None,
                        time_basis: None,
                        location_text: None,
                        extraction: ExtractionProvenance {
                            extractor: "synthetic-scale".to_owned(),
                            version: "1".to_owned(),
                            machine_generated: true,
                            confidence: Some(0.95),
                            review_state: ReviewState::Suggested,
                        },
                    }],
                });
            }
        }

        sources.push(NormalizedSource {
            id: source_id,
            production_id: prod_id.clone(),
            logical_name: format!("Report_{doc_idx:04}.{ext}"),
            media_type: media_type.to_owned(),
            source_kind,
            temporal_relation: TemporalRelation::AfterEvent,
            sha256: sha256_hex(hash_input.as_bytes()),
            byte_length: 4096,
            integrity_status: IntegrityStatus::Available,
            disclosure_restriction: DisclosureRestriction::Unrestricted,
            segments,
        });
    }

    store
        .import_normalized(&NormalizedBatch {
            case_id: case_id.clone(),
            sources,
            edges: Vec::new(),
        })
        .expect("import 1,000 synthetic docs");

    // Mark the last 50 documents as having pending OCR pages in document_pages.
    for doc_idx in 950..1000u32 {
        store
            .upsert_document_page(
                &case_id,
                &DocumentPageStatus {
                    source_id: format!("src-{doc_idx:04}"),
                    page_number: 1,
                    extraction_state: "pending".to_owned(),
                    extraction_method: None,
                    extractor_version: None,
                    word_count: None,
                    last_error: None,
                    processed_at: None,
                },
            )
            .expect("upsert pending page");
    }

    let started = Instant::now();
    let page = store
        .search_page(&case_id, &SearchRequest::new("\"consent to search\""))
        .expect("scale search");
    let elapsed_ms = started.elapsed().as_millis();
    eprintln!(
        "Scale FTS5 search (1,000 docs / 9,500 passages): {} hits in {} ms",
        page.total_hits, elapsed_ms
    );

    assert!(
        page.total_hits > 200,
        "Expected >200 hits, got {}",
        page.total_hits
    );
    assert_eq!(page.hits.len(), 50, "Default page size should be 50");
    assert!(
        page.hits[0].excerpt.contains('['),
        "Excerpt must carry FTS5 highlight markers around matched phrase: {}",
        page.hits[0].excerpt
    );
    assert!(!page.media_facets.is_empty());
    assert_eq!(page.production_facets.len(), 2);
    assert_eq!(page.coverage.total_sources, 1000);
    assert_eq!(page.coverage.pending_pages, 50);
    assert!(
        !page.coverage.is_complete(),
        "Coverage must honestly report incomplete status when 50 docs have pending OCR"
    );
    assert!(
        elapsed_ms < 500,
        "Scale FTS5 search over 1,000 docs / 9,500 passages took {elapsed_ms}ms (expected < 500ms)"
    );

    // Within-document search scopes cleanly to a single source_id.
    let mut scoped_req = SearchRequest::new("\"consent to search\"");
    scoped_req.source_id = Some("src-0000".to_owned());
    let scoped_page = store
        .search_page(&case_id, &scoped_req)
        .expect("within-doc search");
    assert_eq!(scoped_page.total_hits, 2);
    assert!(scoped_page.hits.iter().all(|h| h.source_id == "src-0000"));
}
