//! Defender-oriented evidence collation.
//!
//! The kernel preserves disagreement rather than calculating a single account
//! of events. Every evidentiary claim remains traceable to an immutable source
//! segment, and attorney work product occupies a distinct advocacy layer.

mod assembly;
mod authoring;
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
mod review;
pub mod runtime_setup;
mod store;
mod suggest;
mod views;

pub use assembly::{
    AuthoredOccurrence, CaseDigest, DigestLocator, DigestSection, DigestSentence, Lineage,
    OmittedDigestTemplate, PacketItem, PacketSection, ProposedOccurrence, PropositionPacket,
    StructuralCount,
};
pub use authoring::{
    AuthoredCharge, AuthoredElement, AuthoredElementMapping, AuthoredEntity, AuthoredLink,
    AuthoredProposition, BriefParagraphKind, OpenedCase, OpenedProduction, ProposedAdvocacyItem,
    ProposedAnnotation, ProposedBrief, ProposedBriefParagraph, ProposedCase, ProposedCharge,
    ProposedElement, ProposedElementMapping, ProposedEntity, ProposedLink, ProposedProduction,
    ProposedProposition, WorkProductVersion,
};
pub use coordinator::IntakeCoordinator;
pub use enrichment::{
    EnrichmentField, EnrichmentPassage, EnrichmentSession, EnrichmentSource, EnrichmentValue,
    EntityCandidate, PendingInput, PreviewDescriptor, TimeEntry,
};
pub use error::{Error, Result};
pub use export::{
    CaseExport, ExportAudience, ExportedProposition, ExportedWorkProduct, UnsupportedProposition,
};
pub use export_html::{render_disclosable_html, render_work_file_html};
pub use fixture::DemoFixture;
pub use ingest::{
    ExtractionProvenance, IndexedKeyframe, KeyframeIndex, NormalizedBatch, NormalizedContent,
    NormalizedEdge, NormalizedSegment, NormalizedSource,
};
pub use intake::{
    DiarizeCandidateRow, IntakeArtifact, IntakeJob, IntakeJobState, NewIntakeJob,
    SourceAlignmentSummary, SourceLocation, SyncCandidateRow, VisualIndexCandidate,
    VisualSearchHit,
};
pub use intake_drop::{
    CrossCaseEntityMatch, DiscoveryDropPlan, DropFileReport, DropIntakeOutcome, DropModality,
    ProductionArrivalSummary, ScannedDropFile, enqueue_audio_diarize_job,
    enqueue_source_processing, enqueue_video_embed_job, enqueue_video_sync_job, hash_original,
    ingest_drop_plan, ingest_drop_plan_with_ocr, ingest_drop_plan_with_profiles,
    scan_discovery_paths,
};
pub use interpretation::{
    ContentForm, ContentInterpretation, EffectiveInterpretation, InterpretationBatch,
    InterpretationTarget, Materiality, PerceptionBasis, ProposedContentGroup,
    ProposedInterpretation, ProposedSourceProfile, SourceProfile, SourceRole, TemporalStance,
};
pub use model::{
    AdvocacyKind, CaseId, ChargePosture, ContentKind, EdgeKind, ElementAssessment, EntityKind,
    NodeKind, NodeRef, ReviewState, SourceKind, TemporalRelation, TimelineLane,
};
pub use office::{CourtDocket, DocketRow, EvidencePosture, MatterView, OfficeDesk};
pub use review::{ReviewDecision, ReviewEvent, ReviewQueueItem, ReviewTarget};
pub use runtime_setup::{
    AudioIntakeProfile, BrokerSupervisor, DEFAULT_BROKER_ENDPOINT, DEFAULT_DIARIZATION_MODEL_ID,
    DEFAULT_EMBED_MODEL_ID, DEFAULT_OCR_MODEL_ID, DEFAULT_SPEECH_MODEL_ID,
    DIARIZATION_RUNTIME_LOCK_FILENAME, DiarizationIntakeProfile, DiarizationReadiness,
    DiarizationRuntimeFile, DiarizationRuntimeLock, DocumentOcrProfile, HardwareStatus,
    IntakeProfiles, NvidiaGpuInfo, OcrReadiness, OcrSetupRecord, RuntimeConfig, RuntimeLayout,
    SPEECH_RUNTIME_LOCK_FILENAME, SpeechReadiness, SpeechRuntimeFile, SpeechRuntimeLock,
    TENSORRT_RUNTIME_LOCK_FILENAME, TensorRtRuntimeFile, TensorRtRuntimeLock,
    TensorRtRuntimeSource, VISUAL_RUNTIME_LOCK_FILENAME, VideoIntakeProfile, VisualIntakeProfile,
    VisualReadiness, VisualRuntimeFile, VisualRuntimeLock, default_data_dir,
    default_desktop_database_path, ensure_databases_initialized, intake_artifacts_root,
    probe_nvidia_gpu, run_diarization_doctor, run_ocr_doctor, run_speech_doctor, run_visual_doctor,
};
pub use store::Store;
pub use suggest::{AnalyzerReport, Finding, SuggestionKind, SuggestionRun};
pub use views::{
    CaseStanding, CaseSummary, ChargeStanding, CollationEntry, CollationGroup, CollationIndex,
    DecisionBrief, DiscoveryItem, ElementCoverage, ElementRow, ElementStanding, IssueWorkspace,
    KeyframeHit, LiveDispute, LoadBearingSource, OffenseComparison, OpenGap, Overview,
    PlacementGap, PropositionEvidence, SearchHit, SourceAnchorCoverage, TimelineEntry,
    WitnessStatement,
};
