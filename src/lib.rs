//! Defender-oriented evidence collation.
//!
//! The kernel preserves disagreement rather than calculating a single account
//! of events. Every evidentiary claim remains traceable to an immutable source
//! segment, and attorney work product occupies a distinct advocacy layer.

mod assembly;
mod authoring;
pub mod backup;
mod coordinator;
mod enrichment;
mod error;
mod export;
mod export_html;
mod fixture;
pub mod gui;
mod ingest;
mod intake;
mod intake_drop;
mod interpretation;
mod model;
mod office;
mod reference_binder;
mod review;
pub mod runtime_setup;
mod sheet;
pub mod statute_link;
pub mod storage_vault;
mod store;
mod suggest;
pub mod temp_export;
mod views;

pub use assembly::{
    AuthoredOccurrence, CaseDigest, DigestLocator, DigestSection, DigestSentence, Lineage,
    OmittedDigestTemplate, PacketItem, PacketSection, ProposedOccurrence, PropositionPacket,
    StructuralCount,
};
pub use authoring::{
    AuthoredCharge, AuthoredElement, AuthoredElementMapping, AuthoredEntity, AuthoredLink,
    AuthoredProposition, BriefParagraphKind, ElementLinkRevision, OpenedCase, OpenedProduction,
    ProposedAdvocacyItem, ProposedAnnotation, ProposedBrief, ProposedBriefParagraph, ProposedCase,
    ProposedCharge, ProposedCrossChapter, ProposedCrossLine, ProposedElement,
    ProposedElementMapping, ProposedEntity, ProposedLink, ProposedProduction, ProposedProposition,
    RevisedElementMapping, WorkProductVersion,
};
pub use coordinator::{CoordinatorConcurrency, IntakeCoordinator};
pub use enrichment::{
    EnrichmentField, EnrichmentPassage, EnrichmentSession, EnrichmentSource, EnrichmentValue,
    EntityCandidate, PendingInput, PreviewDescriptor, TimeEntry,
};
pub use error::{Error, Result};
pub use export::{
    CaseExport, ContestedCrossChapter, CrossChapterView, CrossLineView, DisclosureWarning,
    ExportAudience, ExportedProposition, ExportedWorkProduct, ImpeachmentContrast, ImpeachmentRow,
    MotionTimelineExport, MotionTimelineRow, ProofAncillaryLink, ProofChargeSection,
    ProofElementFlags, ProofElementSection, ProofOutline, ProofPassageAnchor,
    ProofPropositionBranch, UnsupportedProposition, WitnessCrossPlan, WitnessImpeachmentSheet,
};
pub use export_html::{
    render_client_sheet_html, render_cross_plan_html, render_disclosable_html,
    render_motion_timeline_html, render_proof_outline_html, render_witness_impeachment_html,
    render_work_file_html,
};
pub use fixture::DemoFixture;
pub use ingest::{
    ExtractionProvenance, IndexedKeyframe, KeyframeIndex, NormalizedBatch, NormalizedContent,
    NormalizedEdge, NormalizedSegment, NormalizedSource, SourceExtractionAppend,
};
pub use intake::{
    AcousticEventCandidateRow, CaptionCandidateRow, DiarizeCandidateRow, ExistingSourceByHash,
    IntakeArtifact, IntakeJob, IntakeJobState, NewIntakeJob, SceneOcrCandidateRow,
    SourceAlignmentSummary, SourceLocation, SyncCandidateRow, VisualIndexCandidate,
    VisualSearchHit,
};
pub use intake_drop::{
    CrossCaseEntityMatch, DiscoveryDropPlan, DropFileReport, DropIntakeOutcome, DropModality,
    ProductionArrivalSummary, ScannedDropFile, detect_bates_stamp, enqueue_audio_diarize_job,
    enqueue_audio_events_job, enqueue_source_processing, enqueue_video_caption_job,
    enqueue_video_embed_job, enqueue_video_scene_ocr_job, enqueue_video_sync_job,
    existing_drop_production, extract_docx_text, extract_safe_zip_members, hash_original,
    ingest_drop_plan, ingest_drop_plan_with_ocr, ingest_drop_plan_with_profiles,
    ingest_drop_plan_with_storage, language_code_from_preferred, scan_discovery_paths,
};
pub use interpretation::{
    ContentForm, ContentInterpretation, EffectiveInterpretation, InterpretationBatch,
    InterpretationTarget, Materiality, PerceptionBasis, ProposedContentGroup,
    ProposedInterpretation, ProposedSourceProfile, SourceProfile, SourceRole, TemporalStance,
};
pub use model::{
    AdvocacyKind, CaseId, ChargePosture, ContentKind, DisclosureRestriction, EdgeKind,
    ElementAssessment, EntityKind, IntegrityStatus, NodeKind, NodeRef, ReviewState, SourceKind,
    TemporalRelation, TimelineLane,
};
pub use office::{CourtDocket, DocketRow, EvidencePosture, MatterView, OfficeDesk};
pub use reference_binder::{
    LocalDeskPrefs, ReferenceBinderEntry, list_reference_pdfs, load_local_prefs, prefs_path_beside,
    save_local_prefs,
};
pub use review::{ReviewDecision, ReviewEvent, ReviewQueueItem, ReviewTarget};
pub use runtime_setup::{
    ACOUSTIC_RUNTIME_LOCK_FILENAME, AcousticIntakeProfile, AcousticReadiness, AcousticRuntimeFile,
    AcousticRuntimeLock, AudioIntakeProfile, BrokerSupervisor, CAPTION_RUNTIME_LOCK_FILENAME,
    CaptionIntakeProfile, CaptionReadiness, CaptionRuntimeFile, CaptionRuntimeLock,
    DEFAULT_ACOUSTIC_MODEL_ID, DEFAULT_BROKER_ENDPOINT, DEFAULT_CAPTION_MODEL_ID,
    DEFAULT_DIARIZATION_MODEL_ID, DEFAULT_EMBED_MODEL_ID, DEFAULT_OCR_MODEL_ID,
    DEFAULT_SPEECH_MODEL_ID, DEV_BROKER_ENDPOINT, DEV_INSTALL_MARKER,
    DIARIZATION_RUNTIME_LOCK_FILENAME, DiarizationIntakeProfile, DiarizationReadiness,
    DiarizationRuntimeFile, DiarizationRuntimeLock, DocumentOcrProfile, HardwareStatus,
    IntakeProfiles, NvidiaGpuInfo, OcrReadiness, OcrSetupRecord, RuntimeConfig, RuntimeLayout,
    SPEECH_RUNTIME_LOCK_FILENAME, SceneOcrIntakeProfile, SpeechReadiness, SpeechRuntimeFile,
    SpeechRuntimeLock, TENSORRT_RUNTIME_LOCK_FILENAME, TensorRtRuntimeFile, TensorRtRuntimeLock,
    TensorRtRuntimeSource, VISUAL_RUNTIME_LOCK_FILENAME, VideoIntakeProfile, VisualIntakeProfile,
    VisualReadiness, VisualRuntimeFile, VisualRuntimeLock, default_broker_endpoint,
    default_data_dir, default_desktop_database_path, ensure_databases_initialized,
    intake_artifacts_root, is_dev_runtime, is_portable_runtime, portable_install_root,
    probe_nvidia_gpu, run_acoustic_doctor,
    run_caption_doctor, run_diarization_doctor, run_ocr_doctor, run_speech_doctor,
    run_visual_doctor,
};
pub use sheet::{
    ClientSheet, DiscoveryLine, IssueFlag, SheetCitation, SheetCitationState, SheetEvidence,
    SheetMatter,
};
pub use storage_vault::StorageMode;
pub use store::{
    IntakeBatchItemRecord, IntakeBatchSummary, ProductionDelivery, ProductionReceipt, Store,
};
pub use suggest::{AnalyzerReport, Finding, SuggestionKind, SuggestionRun};
pub use views::{
    CaseStanding, CaseSummary, ChargeStanding, CollationEntry, CollationGroup, CollationIndex,
    DecisionBrief, DiscoveryItem, DocumentHitGroup, DocumentPageStatus, ElementCoverage,
    ElementRow, ElementStanding, IndexCoverage, IssueWorkspace, KeyframeHit, LiveDispute,
    LoadBearingSource, LocatedRecord, OffenseComparison, OpenGap, Overview, PlacementGap,
    PropositionEvidence, SearchFacetCount, SearchHit, SearchPage, SearchRequest,
    SourceAnchorCoverage, TimelineEntry, WitnessStatement,
};
