//! The client sheet: one person's whole file on one page.
//!
//! A working defender keeps a page per client — flags at the top, a block per
//! cause number, one dated log underneath — and this is that page as a read
//! model. Most of it is the office's own: [`office_core`] holds the flags, the
//! bond and credit, the facts as the defender wrote them, and the log.
//!
//! Three things on it come from the evidence kernel, and each crosses the
//! boundary in its own way:
//!
//! - **The discovery line** is counted: productions, originals, what is still
//!   unreviewed, what is referenced but was never produced. Rule 35 governs it
//!   as it governs every posture — counts and names, never a verdict.
//! - **Citations** are pointers the office stores as bare identifiers and this
//!   module resolves. One the kernel does not hold is reported as broken; it is
//!   never dropped, because a facts summary resting on a passage that is gone
//!   is something a person has to see.
//! - **Issue flags** are privileged kernel work product, displayed here and
//!   stored nowhere new.
//!
//! That last point is why the sheet is its own read model and not a wider
//! docket row. **The sheet is work product.** It may show the title of a
//! suppression issue; a docket row and a [`MatterView`](crate::MatterView) may
//! not, and nothing here is ever written back into the office database.

use serde::Serialize;

use office_core::{ClientProfile, LogEntry, MatterProfile, NoteEntry};

use crate::error::{Error, Result};
use crate::model::{CaseId, NodeKind, NodeRef};
use crate::office::OfficeDesk;
use crate::store::Store;

/// How much of a cited passage the sheet quotes.
const EXCERPT_CHARS: usize = 160;

/// One person's file: flags, every matter, and one log across all of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientSheet {
    /// The person, with their alerts, contacts, location and history.
    pub client: ClientProfile,
    /// The standing instruction for whoever covers a hearing, when written.
    pub coverage: Option<NoteEntry>,
    /// Every matter the person has, open ones first.
    pub matters: Vec<SheetMatter>,
    /// The case log, newest first.
    pub log: Vec<LogEntry>,
}

/// One cause number's block on the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SheetMatter {
    /// Everything the office holds about the matter.
    pub matter: MatterProfile,
    /// Credit as one line; absent when no custody period was recorded.
    pub credit: Option<String>,
    /// Where the matter stands with the evidence kernel.
    pub evidence: SheetEvidence,
    /// Passages cited under the facts, each resolved or reported broken.
    pub citations: Vec<SheetCitation>,
}

/// A matter's link to its discovery, in the three states it can be in.
///
/// Never collapsed: no case linked is ordinary, a case linked and held is
/// counted, and a case linked that the kernel does not hold is a broken link
/// somebody has to fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SheetEvidence {
    /// The matter names no evidence case.
    NotLinked,
    /// The matter names a case the evidence database does not hold.
    CaseNotFound {
        /// The identifier the matter carries.
        evidence_case_id: String,
    },
    /// The matter's case, counted.
    Linked {
        /// The kernel case.
        evidence_case_id: String,
        /// What has arrived and what has not.
        discovery: DiscoveryLine,
        /// Open legal and motion issues a person has flagged on the case.
        issues: Vec<IssueFlag>,
    },
}

/// What discovery a case holds, as counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscoveryLine {
    /// Productions received.
    pub productions: u32,
    /// When the latest dated production arrived.
    pub last_received: Option<String>,
    /// Originals held.
    pub originals: u32,
    /// Originals no person has reviewed.
    pub unreviewed_originals: u32,
    /// Evidence the discovery refers to that no original in the case answers.
    pub referenced_but_missing: u32,
}

impl DiscoveryLine {
    /// The counts as one line for the sheet.
    pub fn line(&self) -> String {
        if self.productions == 0 && self.originals == 0 {
            return "nothing received".to_owned();
        }
        let mut parts = vec![match &self.last_received {
            Some(date) => format!("{} (last {date})", plural(self.productions, "production")),
            None => plural(self.productions, "production"),
        }];
        parts.push(plural(self.originals, "original"));
        if self.unreviewed_originals > 0 {
            parts.push(format!("{} unreviewed", self.unreviewed_originals));
        }
        if self.referenced_but_missing > 0 {
            parts.push(format!(
                "{} referenced, not produced",
                self.referenced_but_missing
            ));
        }
        parts.join(", ")
    }
}

/// A legal or motion issue a person flagged on the case. Privileged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueFlag {
    /// The kernel's identifier for the issue.
    pub id: String,
    /// The issue as its author titled it.
    pub title: String,
    /// Its workflow state.
    pub status: String,
}

/// One citation on the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SheetCitation {
    /// The office's identifier for the citation, for removing it.
    pub id: String,
    /// The kernel case it points into.
    pub evidence_case_id: String,
    /// `content` or `source`.
    pub node_kind: String,
    /// The kernel's identifier for what is cited.
    pub node_id: String,
    /// Who cited it.
    pub cited_by: String,
    /// What the pointer resolves to.
    pub state: SheetCitationState,
}

/// What a citation resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SheetCitationState {
    /// The kernel holds it.
    Resolved {
        /// Original source name.
        source: String,
        /// Exact locator in the original; absent when the original is cited whole.
        locator: Option<String>,
        /// The start of the passage's text.
        excerpt: Option<String>,
        /// Where human review of the record stands.
        review_state: String,
        /// Privileged notes a person has attached to it.
        privileged_notes: u32,
    },
    /// The kernel does not hold it. Shown, never dropped.
    Broken,
}

impl SheetCitation {
    /// The citation as one line: where to look, or that it cannot be found.
    pub fn line(&self) -> String {
        match &self.state {
            SheetCitationState::Resolved {
                source,
                locator: Some(locator),
                ..
            } => format!("{source} @ {locator}"),
            SheetCitationState::Resolved { source, .. } => source.clone(),
            SheetCitationState::Broken => {
                format!("{} `{}` is not in the case", self.node_kind, self.node_id)
            }
        }
    }
}

impl OfficeDesk {
    /// One client's sheet, with each matter's discovery counted and each
    /// citation resolved against the evidence kernel.
    pub fn client_sheet(&self, evidence: &Store, client_id: &str) -> Result<ClientSheet> {
        let office = self.store();
        let client = office.client_profile(client_id)?;
        let mut matters = Vec::with_capacity(client.matters.len());
        for summary in &client.matters {
            let matter = office.matter_profile(&summary.id)?;
            matters.push(SheetMatter {
                credit: matter.credit_line(),
                evidence: sheet_evidence(evidence, matter.evidence_case_id.as_deref())?,
                citations: sheet_citations(evidence, &matter)?,
                matter,
            });
        }
        Ok(ClientSheet {
            coverage: office.coverage_note(client_id)?,
            log: office.client_log(client_id)?,
            client,
            matters,
        })
    }
}

fn sheet_evidence(evidence: &Store, case_id: Option<&str>) -> Result<SheetEvidence> {
    let Some(case_id) = case_id else {
        return Ok(SheetEvidence::NotLinked);
    };
    let case = CaseId(case_id.to_owned());
    let overview = match evidence.overview(&case) {
        Ok(overview) => overview,
        Err(Error::NotFound { .. }) => {
            return Ok(SheetEvidence::CaseNotFound {
                evidence_case_id: case_id.to_owned(),
            });
        }
        Err(other) => return Err(other),
    };
    let last_received = evidence
        .productions(&case)?
        .into_iter()
        .filter_map(|production| production.received_at)
        .max()
        // The day it arrived; a production's time of day is not sheet material.
        .map(|received| received.chars().take(10).collect());
    let issues = evidence
        .issue_workspaces(&case)?
        .into_iter()
        .filter(|issue| !matches!(issue.status.as_str(), "complete" | "closed"))
        .map(|issue| IssueFlag {
            id: issue.id,
            title: issue.title,
            status: issue.status,
        })
        .collect();
    Ok(SheetEvidence::Linked {
        evidence_case_id: case_id.to_owned(),
        discovery: DiscoveryLine {
            productions: overview.productions,
            last_received,
            originals: overview.sources,
            unreviewed_originals: overview.unreviewed_sources,
            referenced_but_missing: overview.missing_references,
        },
        issues,
    })
}

fn sheet_citations(evidence: &Store, matter: &MatterProfile) -> Result<Vec<SheetCitation>> {
    matter
        .citations
        .iter()
        .map(|citation| {
            Ok(SheetCitation {
                id: citation.id.clone(),
                evidence_case_id: citation.evidence_case_id.clone(),
                node_kind: citation.node_kind.clone(),
                node_id: citation.node_id.clone(),
                cited_by: citation.cited_by.clone(),
                state: resolve(
                    evidence,
                    &citation.evidence_case_id,
                    &citation.node_kind,
                    &citation.node_id,
                )?,
            })
        })
        .collect()
}

/// Resolves one stored pointer, or reports it broken.
///
/// Broken covers every way the kernel can fail to hold it: the case is gone,
/// the record is gone, or the pointer names a kind that has no one place.
fn resolve(
    evidence: &Store,
    case_id: &str,
    node_kind: &str,
    node_id: &str,
) -> Result<SheetCitationState> {
    let kind = match node_kind {
        "content" => NodeKind::Content,
        "source" => NodeKind::Source,
        _ => return Ok(SheetCitationState::Broken),
    };
    let case = CaseId(case_id.to_owned());
    let node = NodeRef::new(kind, node_id);
    let located = match evidence.located(&case, &node) {
        Ok(Some(located)) => located,
        Ok(None) | Err(Error::NotFound { .. }) => return Ok(SheetCitationState::Broken),
        Err(other) => return Err(other),
    };
    let privileged_notes =
        u32::try_from(evidence.annotations(&case, &node)?.len()).unwrap_or(u32::MAX);
    Ok(SheetCitationState::Resolved {
        source: located.source,
        locator: located.locator,
        excerpt: located.text.as_deref().map(excerpt),
        review_state: located.review_state,
        privileged_notes,
    })
}

/// The start of a passage, on one line.
fn excerpt(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= EXCERPT_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(EXCERPT_CHARS).collect();
    format!("{}…", cut.trim_end())
}

fn plural(count: u32, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}
