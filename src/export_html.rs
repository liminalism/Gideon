//! Standalone, zero-JavaScript, print-ready HTML exports.
//!
//! Canonical machine exports remain JSON (`Store::export_case`). Working
//! defenders also need something they can print, save to PDF via browser print,
//! or carry into court. These renderers consume [`CaseExport`] (and optionally
//! [`CaseDigest`]) without querying SQLite directly, so the structural
//! privilege boundary of [`Store::export_case`] is preserved end to end.

use std::fmt::Write as _;

use crate::{
    CaseDigest, CaseExport, ClientSheet, Error, ImpeachmentContrast, MotionTimelineExport,
    ProofOutline, Result, SheetEvidence, SheetMatter, WitnessCrossPlan, WitnessImpeachmentSheet,
};

/// Renders a print-ready HTML document for a **disclosable** export.
///
/// Refuses any [`CaseExport`] whose `includes_privileged` header is true, so a
/// caller can never accidentally emit defense work product through this path.
pub fn render_disclosable_html(export: &CaseExport) -> Result<String> {
    if export.includes_privileged || !export.privileged.is_empty() {
        return Err(Error::InvalidAuthoring(
            "disclosable HTML export refused a privileged work-file export".to_owned(),
        ));
    }
    Ok(render_export_document(
        export,
        None,
        "Disclosable Source-Linked Case File",
        false,
    ))
}

/// Renders a print-ready HTML document for the defense team's complete
/// **privileged work file**, optionally including the deterministic layered
/// [`CaseDigest`].
pub fn render_work_file_html(export: &CaseExport, digest: Option<&CaseDigest>) -> String {
    render_export_document(
        export,
        digest,
        "PRIVILEGED DEFENSE WORK FILE — DO NOT DISCLOSE",
        true,
    )
}

fn render_export_document(
    export: &CaseExport,
    digest: Option<&CaseDigest>,
    banner: &str,
    privileged_mode: bool,
) -> String {
    let mut out = String::with_capacity(8192);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head>");
    let _ = writeln!(out, "<meta charset=\"utf-8\">");
    let _ = writeln!(
        out,
        "<title>{} — {}</title>",
        escape_html(&export.case_name),
        escape_html(banner)
    );
    let _ = writeln!(out, "<style>{PRINT_STYLES}</style>");
    let _ = writeln!(out, "</head>");
    let _ = writeln!(out, "<body>");

    let banner_class = if privileged_mode {
        "banner privileged"
    } else {
        "banner disclosable"
    };
    let _ = writeln!(
        out,
        "<div class=\"{banner_class}\">{}</div>",
        escape_html(banner)
    );
    if !export.disclosure_warnings.is_empty() {
        let _ = writeln!(
            out,
            "<div class=\"banner privileged\"><strong>PROTECTIVE ORDER / REDACTION WARNING:</strong> {} source(s) in this case carry disclosure restrictions. Review and redact or withhold before client copy or external disclosure:<ul>",
            export.disclosure_warnings.len()
        );
        for warning in &export.disclosure_warnings {
            let label = crate::DisclosureRestriction::from_db(&warning.restriction)
                .map_or(warning.restriction.as_str(), |r| r.label());
            let _ = writeln!(
                out,
                "<li><strong>{}</strong> ({}) — <strong>{}</strong></li>",
                escape_html(&warning.source),
                escape_html(&warning.production),
                escape_html(label)
            );
        }
        let _ = writeln!(out, "</ul></div>");
    }
    let _ = writeln!(out, "<h1>{}</h1>", escape_html(&export.case_name));
    let _ = writeln!(
        out,
        "<p class=\"meta\">Case ID: <code>{}</code> · Audience: <strong>{}</strong> · Unreviewed items included: <strong>{}</strong> · Rejected items omitted: <strong>{}</strong></p>",
        escape_html(&export.case_id),
        escape_html(&export.audience),
        export.unreviewed_evidence_included,
        export.rejected_evidence_omitted
    );

    // Discovery productions table
    let _ = writeln!(out, "<h2>Discovery Productions &amp; Sources</h2>");
    if export.productions.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"muted\">No discovery productions recorded.</p>"
        );
    } else {
        let _ = writeln!(
            out,
            "<table><thead><tr><th>Production</th><th>Received</th><th>Source</th><th>Kind</th><th>Status</th><th>Restriction</th><th>Review</th></tr></thead><tbody>"
        );
        for item in &export.productions {
            let restriction_label =
                crate::DisclosureRestriction::from_db(&item.disclosure_restriction)
                    .map_or(item.disclosure_restriction.as_str(), |r| r.label());
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&item.production),
                escape_html(item.received_at.as_deref().unwrap_or("—")),
                escape_html(&item.source),
                escape_html(&item.source_kind),
                escape_html(&item.integrity_status),
                escape_html(restriction_label),
                escape_html(&item.review_state),
            );
        }
        let _ = writeln!(out, "</tbody></table>");
    }

    // Contested propositions with source-linked citations
    let _ = writeln!(
        out,
        "<h2>Contested Propositions &amp; Source-Linked Evidence</h2>"
    );
    if export.propositions.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"muted\">No source-grounded propositions exported.</p>"
        );
    } else {
        for prop in &export.propositions {
            let _ = writeln!(out, "<section class=\"card\">");
            let _ = writeln!(
                out,
                "<h3>{} <span class=\"pill\">{}</span> <span class=\"pill\">{}</span></h3>",
                escape_html(&prop.text),
                escape_html(&prop.status),
                escape_html(&prop.review_state),
            );
            if prop.evidence.is_empty() {
                let _ = writeln!(out, "<p class=\"muted\">No linked evidence.</p>");
            } else {
                let _ = writeln!(out, "<ul class=\"evidence-list\">");
                for ev in &prop.evidence {
                    let _ = writeln!(
                        out,
                        "<li><strong>{}</strong> · <code>{}</code> — {}<br><span class=\"muted\">Source: {} · Content state: {} · Link state: {} · Rationale: {}</span></li>",
                        escape_html(&ev.relation),
                        escape_html(&ev.locator),
                        escape_html(&ev.text),
                        escape_html(&ev.source),
                        escape_html(&ev.review_state),
                        escape_html(&ev.relation_review_state),
                        escape_html(ev.rationale.as_deref().unwrap_or("none recorded")),
                    );
                }
                let _ = writeln!(out, "</ul>");
            }
            let _ = writeln!(out, "</section>");
        }
    }

    // Unsupported propositions
    if !export.unsupported.is_empty() {
        let _ = writeln!(out, "<h2>Unsupported Propositions</h2>");
        let _ = writeln!(out, "<ul>");
        for item in &export.unsupported {
            let _ = writeln!(
                out,
                "<li><strong>{}</strong> — {}</li>",
                escape_html(&item.text),
                escape_html(&item.reason)
            );
        }
        let _ = writeln!(out, "</ul>");
    }

    // Optional layered digest (work-file only)
    if privileged_mode && let Some(digest) = digest {
        let _ = writeln!(out, "<h2>Layered Source-Linked Case Digest</h2>");
        if digest.omitted_sentences > 0 {
            let _ = writeln!(
                out,
                "<p class=\"muted\">{} digest template(s) omitted due to incomplete reviewed fields.</p>",
                digest.omitted_sentences
            );
        }
        for section in &digest.sections {
            let _ = writeln!(out, "<h3>{}</h3>", escape_html(&section.title));
            if section.sentences.is_empty() {
                let _ = writeln!(out, "<p class=\"muted\">No reviewed entries.</p>");
            } else {
                let _ = writeln!(out, "<ul>");
                for sentence in &section.sentences {
                    let locators = sentence
                        .locators
                        .iter()
                        .map(|loc| format!("{} [{}]", loc.original, loc.locator))
                        .collect::<Vec<_>>()
                        .join("; ");
                    let _ = writeln!(
                        out,
                        "<li>{} <span class=\"citation\">({})</span></li>",
                        escape_html(&sentence.text),
                        escape_html(&locators)
                    );
                }
                let _ = writeln!(out, "</ul>");
            }
        }
    }

    // Privileged work product (strictly work-file mode only)
    if privileged_mode {
        let _ = writeln!(
            out,
            "<h2 class=\"privileged-heading\">Privileged Defense Work Product</h2>"
        );
        if export.privileged.is_empty() {
            let _ = writeln!(
                out,
                "<p class=\"muted\">No privileged work-product items recorded.</p>"
            );
        } else {
            for item in &export.privileged {
                let _ = writeln!(out, "<section class=\"card privileged-card\">");
                let _ = writeln!(
                    out,
                    "<h3>{} <span class=\"pill\">{}</span> <span class=\"pill\">v{}</span></h3>",
                    escape_html(&item.title),
                    escape_html(&item.kind),
                    item.version,
                );
                let _ = writeln!(out, "<p>{}</p>", escape_html(&item.body));
                let _ = writeln!(
                    out,
                    "<p class=\"muted\">Author: {}</p>",
                    escape_html(&item.author)
                );
                let _ = writeln!(out, "</section>");
            }
        }
    }

    let _ = writeln!(out, "</body></html>");
    out
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

const PRINT_STYLES: &str = r"
body { font-family: Georgia, 'Segoe UI', serif; color: #182027; max-width: 920px; margin: 24px auto; padding: 0 20px; line-height: 1.45; }
h1 { margin: 14px 0 4px; font-size: 24px; }
h2 { margin: 24px 0 8px; font-size: 17px; border-bottom: 1px solid #cbd2d9; padding-bottom: 4px; }
h3 { margin: 0 0 6px; font-size: 15px; }
.banner { padding: 8px 12px; font-family: 'Segoe UI', sans-serif; font-size: 12px; font-weight: 700; letter-spacing: 0.06em; text-transform: uppercase; border-radius: 3px; }
.banner.disclosable { background: #e8f1f8; color: #143d59; border: 1px solid #9ec2dd; }
.banner.privileged { background: #fdecea; color: #7f1d1d; border: 1px solid #e0918a; }
.meta { font-size: 13px; color: #4a5568; margin-top: 0; }
.muted { font-size: 12px; color: #5f6c7b; }
.citation { font-family: Consolas, monospace; font-size: 11px; color: #364152; }
.pill { display: inline-block; font-family: 'Segoe UI', sans-serif; font-size: 11px; font-weight: 600; background: #edf0f2; color: #2d3748; padding: 1px 6px; border-radius: 3px; margin-left: 6px; }
table { width: 100%; border-collapse: collapse; margin: 8px 0 16px; font-size: 13px; }
th, td { border: 1px solid #d7dce1; padding: 6px 8px; text-align: left; }
th { background: #f4f6f8; font-family: 'Segoe UI', sans-serif; font-size: 12px; }
.card { border: 1px solid #d7dce1; padding: 12px 14px; margin: 10px 0; border-radius: 4px; page-break-inside: avoid; }
.privileged-card { border-left: 4px solid #b91c1c; background: #fff9f9; }
.privileged-heading { color: #7f1d1d; }
code { font-family: Consolas, monospace; font-size: 12px; background: #f2f4f7; padding: 1px 4px; border-radius: 2px; }
@media print { body { margin: 0; max-width: none; } }
";

/// Renders one client's sheet as a single printable page.
///
/// Laid out the way a defender keeps the page by hand: the flags, the note for
/// whoever covers, a block per cause number, then the log oldest first so a
/// reader follows the case forward. It is stamped as work product because it
/// is: it carries the defender's account of the facts and the titles of the
/// issues they have flagged. There is no disclosable form of this page.
pub fn render_client_sheet_html(sheet: &ClientSheet, printed_on: &str) -> String {
    let client = &sheet.client;
    let numbers: Vec<&str> = sheet
        .matters
        .iter()
        .filter(|block| block.matter.status != "closed")
        .map(|block| {
            block
                .matter
                .court_number
                .as_deref()
                .unwrap_or(&block.matter.caption)
        })
        .collect();
    let title = if numbers.is_empty() {
        client.display_name.clone()
    } else {
        format!("{}: {}", client.display_name, numbers.join(", "))
    };

    let mut out = String::with_capacity(8192);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head>");
    let _ = writeln!(out, "<meta charset=\"utf-8\">");
    let _ = writeln!(out, "<title>{}</title>", escape_html(&title));
    let _ = writeln!(out, "<style>{PRINT_STYLES}{SHEET_STYLES}</style>");
    let _ = writeln!(out, "</head>");
    let _ = writeln!(out, "<body class=\"sheet\">");
    let _ = writeln!(out, "<h1>{}</h1>", escape_html(&title));
    let _ = writeln!(
        out,
        "<p class=\"meta\">Printed {}</p>",
        escape_html(printed_on)
    );

    // ----- flags -----
    let alerts: Vec<&str> = client
        .alerts
        .iter()
        .map(|alert| alert.text.as_str())
        .collect();
    let contacts: Vec<String> = client
        .contacts
        .iter()
        .map(|contact| contact.value.clone())
        .collect();
    let _ = writeln!(out, "<table class=\"flags\">");
    let _ = writeln!(
        out,
        "<tr><th>Attorney Work Product</th><th>Location: {}</th></tr>",
        escape_html(client.location.as_deref().unwrap_or(""))
    );
    let _ = writeln!(
        out,
        "<tr><td>Uncharged: {}</td><td>Alerts: {}</td></tr>",
        escape_html(client.uncharged.as_deref().unwrap_or("")),
        escape_html(&alerts.join("; "))
    );
    let _ = writeln!(
        out,
        "<tr><td>Contact: {}</td><td>History: {}</td></tr>",
        escape_html(&contacts.join("; ")),
        escape_html(client.history.as_deref().unwrap_or(""))
    );
    let _ = writeln!(out, "</table>");

    // ----- coverage -----
    let _ = writeln!(out, "<table class=\"coverage\">");
    let _ = writeln!(out, "<tr><th>Disposition / Coverage Notes</th></tr>");
    let _ = writeln!(
        out,
        "<tr><td>{}</td></tr>",
        sheet
            .coverage
            .as_ref()
            .map_or_else(|| "&nbsp;".to_owned(), |note| escape_html(&note.body))
    );
    let _ = writeln!(out, "</table>");

    // ----- one block per cause -----
    for block in &sheet.matters {
        render_sheet_matter(&mut out, block);
    }

    // ----- the log, oldest first -----
    let _ = writeln!(out, "<table class=\"log\">");
    let _ = writeln!(
        out,
        "<tr><th class=\"date\">Date</th><th>Case Log</th></tr>"
    );
    for entry in sheet.log.iter().rev() {
        let about = if entry.matters.is_empty() {
            String::new()
        } else {
            format!(
                " <span class=\"muted\">[{}]</span>",
                escape_html(&entry.matters.join(", "))
            )
        };
        let _ = writeln!(
            out,
            "<tr><td class=\"date\">{}</td><td><strong>{}:</strong> {}{about}</td></tr>",
            escape_html(&entry.date),
            escape_html(&entry.label),
            escape_html(&entry.body)
        );
    }
    if sheet.log.is_empty() {
        let _ = writeln!(
            out,
            "<tr><td class=\"date\">&nbsp;</td><td>&nbsp;</td></tr>"
        );
    }
    let _ = writeln!(out, "</table>");
    let _ = writeln!(out, "</body>");
    let _ = writeln!(out, "</html>");
    out
}

fn render_sheet_matter(out: &mut String, block: &SheetMatter) {
    let matter = &block.matter;
    let number = matter.court_number.as_deref().unwrap_or(&matter.caption);
    let charges = matter
        .charge_summary
        .as_deref()
        .map(|charges| format!(" ({charges})"))
        .unwrap_or_default();
    let closed = if matter.status == "open" {
        String::new()
    } else {
        format!(" — {}", matter.status.replace('_', " "))
    };
    let _ = writeln!(out, "<table class=\"case\">");
    let _ = writeln!(
        out,
        "<tr><th>Case: {}{}{}</th></tr>",
        escape_html(number),
        escape_html(&charges),
        escape_html(&closed)
    );
    let _ = writeln!(
        out,
        "<tr><td><strong>Bond:</strong> {} &nbsp;/&nbsp; <strong>Credit:</strong> {}</td></tr>",
        escape_html(matter.bond.as_deref().unwrap_or("")),
        escape_html(block.credit.as_deref().unwrap_or(""))
    );
    let _ = writeln!(
        out,
        "<tr><td>Notes: {}</td></tr>",
        escape_html(matter.facts_summary.as_deref().unwrap_or(""))
    );
    for citation in &block.citations {
        let _ = writeln!(
            out,
            "<tr><td class=\"citation\">Cited: {}</td></tr>",
            escape_html(&citation.line())
        );
    }
    let discovery = match &block.evidence {
        SheetEvidence::NotLinked => "no discovery case linked".to_owned(),
        SheetEvidence::CaseNotFound { evidence_case_id } => {
            format!("case {evidence_case_id} is linked but not found")
        }
        SheetEvidence::Linked { discovery, .. } => discovery.line(),
    };
    let _ = writeln!(
        out,
        "<tr><td>Discovery: {}</td></tr>",
        escape_html(&discovery)
    );
    if let SheetEvidence::Linked { issues, .. } = &block.evidence
        && !issues.is_empty()
    {
        let titles: Vec<&str> = issues.iter().map(|issue| issue.title.as_str()).collect();
        let _ = writeln!(
            out,
            "<tr><td>Issues: {}</td></tr>",
            escape_html(&titles.join("; "))
        );
    }
    if let Some(offer) = matter.offer_summary.as_deref() {
        let _ = writeln!(
            out,
            "<tr><td>Offer ({}): {}</td></tr>",
            escape_html(&matter.offer_state.replace('_', " ")),
            escape_html(offer)
        );
    }
    if matter.disposition.is_some() || matter.disposed_on.is_some() {
        let _ = writeln!(
            out,
            "<tr><td><strong>Disposition:</strong> {} {}</td></tr>",
            escape_html(matter.disposition.as_deref().unwrap_or("")),
            escape_html(matter.disposed_on.as_deref().unwrap_or(""))
        );
    }
    if let Some(judgment) = &matter.current_judgment {
        let mut sentence_parts: Vec<String> = Vec::new();
        if let Some(imp) = judgment.incarceration_imposed.as_deref() {
            sentence_parts.push(format!("Imposed: {imp}"));
        }
        if let Some(susp) = judgment.incarceration_suspended.as_deref() {
            sentence_parts.push(format!("Suspended: {susp}"));
        }
        if judgment.sentence_concurrency != "not_applicable" {
            sentence_parts.push(format!(
                "Structure: {}",
                judgment.sentence_concurrency.replace('_', " ")
            ));
        }
        if let Some(sup) = judgment.supervision_term.as_deref() {
            sentence_parts.push(format!("Supervision: {sup}"));
        }
        if let Some(fines) = judgment.fines_and_costs.as_deref() {
            sentence_parts.push(format!("Fines/Costs: {fines}"));
        }
        if let Some(rest) = judgment.restitution.as_deref() {
            sentence_parts.push(format!("Restitution: {rest}"));
        }
        if let Some(review) = judgment.diversion_review_on.as_deref() {
            sentence_parts.push(format!("Diversion review: {review}"));
        }
        if let Some(collat) = judgment.collateral_terms.as_deref() {
            sentence_parts.push(format!("Collateral: {collat}"));
        }
        let _ = writeln!(
            out,
            "<tr><td><strong>Judgment (v{}, {}):</strong> {}</td></tr>",
            judgment.version,
            escape_html(&judgment.entered_on),
            escape_html(if sentence_parts.is_empty() {
                judgment.summary.as_deref().unwrap_or("Recorded")
            } else {
                ""
            })
        );
        if !sentence_parts.is_empty() {
            let _ = writeln!(
                out,
                "<tr><td>{}</td></tr>",
                escape_html(&sentence_parts.join(" · "))
            );
        }
        if let Some(granted) = judgment.credit_granted_days {
            let delta_note = match matter.credit_comparison.delta_days {
                Some(0) => " (matches recorded custody periods)".to_owned(),
                Some(delta) if delta < 0 => format!(
                    " (DISCREPANCY: {} fewer days than {} actual recorded days)",
                    delta.abs(),
                    matter.credit_comparison.actual_days_recorded.unwrap_or(0)
                ),
                Some(delta) => format!(
                    " (+{delta} days vs {} actual recorded days)",
                    matter.credit_comparison.actual_days_recorded.unwrap_or(0)
                ),
                None => " (no custody periods recorded to compare)".to_owned(),
            };
            let _ = writeln!(
                out,
                "<tr><td><strong>Credit Granted on Judgment:</strong> {granted} days{}</td></tr>",
                escape_html(&delta_note)
            );
        }
        if judgment.appeal_rights_advised_on.is_some() || judgment.appeal_client_election.is_some()
        {
            let _ = writeln!(
                out,
                "<tr><td><strong>Appeal Rights Advice:</strong> {} · Election: {}{}</td></tr>",
                escape_html(judgment.appeal_rights_advised_on.as_deref().unwrap_or("—")),
                escape_html(
                    &judgment
                        .appeal_client_election
                        .as_deref()
                        .unwrap_or("unrecorded")
                        .replace('_', " ")
                ),
                judgment
                    .appeal_advice_notes
                    .as_deref()
                    .map(|n| format!(" ({})", escape_html(n)))
                    .unwrap_or_default()
            );
        }
        for count in &judgment.counts {
            let amended = count
                .amended_statute
                .as_deref()
                .map(|s| format!(" -> {s}"))
                .unwrap_or_default();
            let terms = count
                .sentence_terms
                .as_deref()
                .map(|t| format!(" | {t}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "<tr><td class=\"citation\">Ct {}: {}{} — {}{}</td></tr>",
                count.count_ordinal,
                escape_html(&count.count_label),
                escape_html(&amended),
                escape_html(&count.manner.replace('_', " ")),
                escape_html(&terms)
            );
        }
    }
    let _ = writeln!(out, "</table>");
}

/// Renders a print-ready HTML **Witness Cross-Examination / Impeachment Sheet**
/// ("Take It to the Podium").
///
/// Refuses to render privileged cross-examination points under a disclosable
/// banner, surfaces any protective-order/redaction warning banner, and prints
/// exact Bates/timestamp locators alongside verbatim statements and contrasts.
pub fn render_witness_impeachment_html(sheet: &WitnessImpeachmentSheet) -> String {
    let mut out = String::with_capacity(6144);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head><meta charset=\"utf-8\">");
    let _ = writeln!(
        out,
        "<title>Witness Cross / Impeachment — {}</title>",
        escape_html(&sheet.witness_name)
    );
    let _ = writeln!(
        out,
        "<style>{PRINT_STYLES}{PODIUM_STYLES}</style></head><body>"
    );

    let (banner_class, banner_text) = if sheet.includes_privileged {
        (
            "banner privileged",
            "PRIVILEGED WITNESS CROSS / IMPEACHMENT SHEET — DEFENSE WORK PRODUCT",
        )
    } else {
        (
            "banner disclosable",
            "Disclosable Source-Linked Witness Comparison Chart",
        )
    };
    let _ = writeln!(out, "<div class=\"{banner_class}\">{banner_text}</div>");
    write_disclosure_warning_banner(&mut out, &sheet.disclosure_warnings);

    let _ = writeln!(
        out,
        "<h1>Witness Cross / Impeachment: {}</h1>",
        escape_html(&sheet.witness_name)
    );
    let mut meta_notes = String::new();
    if let Some(notes) = &sheet.witness_notes {
        let _ = write!(meta_notes, " · ID Note: {}", escape_html(notes));
    }
    let _ = writeln!(
        out,
        "<p class=\"meta\">Case: <strong>{}</strong> · Audience: <strong>{}</strong> · Unreviewed items included: <strong>{}</strong> · Rejected links omitted: <strong>{}</strong>{meta_notes}</p>",
        escape_html(&sheet.case_name),
        escape_html(&sheet.audience),
        sheet.unreviewed_items_included,
        sheet.rejected_links_omitted
    );

    if sheet.unverified_citations > 0 {
        let _ = writeln!(
            out,
            "<div class=\"card privileged-card\"><strong>RULE 17 CHECK WARNING:</strong> {} cited passage(s) on this sheet are not yet marked <code>verified</code> against their original file. Check the exact page or timestamp before courtroom impeachment.</div>",
            sheet.unverified_citations
        );
    }

    // Section 1: Pozner & Dodd Contested Chapters (two-column podium layout)
    if !sheet.contested_chapters.is_empty() {
        let _ = writeln!(
            out,
            "<h2>Contested Chapters (Witness Commitment vs. Contrary Record)</h2>"
        );
        for chapter in &sheet.contested_chapters {
            let _ = writeln!(
                out,
                "<h3>Chapter: {}</h3>",
                escape_html(&chapter.proposition_text)
            );
            let _ = writeln!(
                out,
                "<table class=\"podium-grid\"><thead><tr><th class=\"col-commit\">Witness's Prior Commitment</th><th class=\"col-anchor\">Contrary / Impeaching Record Anchor</th></tr></thead><tbody><tr><td>"
            );
            for item in &chapter.witness_commitments {
                write_podium_contrast(&mut out, item);
            }
            let _ = writeln!(out, "</td><td>");
            if chapter.contrary_anchors.is_empty() {
                let _ = writeln!(
                    out,
                    "<span class=\"muted\">No contrary source linked on this proposition.</span>"
                );
            } else {
                for (idx, item) in chapter.contrary_anchors.iter().enumerate() {
                    if idx > 0 {
                        let _ = writeln!(out, "<div class=\"contrast-sep\"></div>");
                    }
                    write_podium_contrast(&mut out, item);
                }
            }
            let _ = writeln!(out, "</td></tr></tbody></table>");
        }
    }

    // Section 2: Complete Statement & Direct Impeachment Criss-Cross Chart
    let _ = writeln!(
        out,
        "<h2>All Prior Statements &amp; Direct Impeachment Pinpoints</h2>"
    );
    if sheet.rows.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"muted\">No recorded statements attributed to this witness.</p>"
        );
    } else {
        let _ = writeln!(
            out,
            "<table class=\"podium-grid\"><thead><tr><th>Topic / Proposition</th><th class=\"col-commit\">Witness Statement (Locator &amp; Verbatim)</th><th class=\"col-anchor\">Contrasting / Impeaching Record</th></tr></thead><tbody>"
        );
        for row in &sheet.rows {
            let topic_cell = if row.topics.is_empty() {
                "<span class=\"muted\">Unlinked statement</span>".to_owned()
            } else {
                row.topics
                    .iter()
                    .map(|t| escape_html(t))
                    .collect::<Vec<_>>()
                    .join("<br>")
            };
            let hearsay = row
                .reported_by
                .as_deref()
                .map(|r| format!(" · <em>Reported by {}</em>", escape_html(r)))
                .unwrap_or_default();
            let timing = match (&row.statement_time, &row.asserted_time) {
                (Some(made), Some(claimed)) => format!(
                    "<br><span class=\"muted\">Made: {} · Claims event: {}</span>",
                    escape_html(made),
                    escape_html(claimed)
                ),
                (Some(made), None) => {
                    format!(
                        "<br><span class=\"muted\">Made: {}</span>",
                        escape_html(made)
                    )
                }
                (None, Some(claimed)) => format!(
                    "<br><span class=\"muted\">Claims event: {}</span>",
                    escape_html(claimed)
                ),
                (None, None) => String::new(),
            };
            let contrast_cell = if row.contrasts.is_empty() {
                "<span class=\"muted\">No contrasting or corroborating record linked.</span>"
                    .to_owned()
            } else {
                let mut cell = String::from("<ul class=\"evidence-list\">");
                for c in &row.contrasts {
                    let scope_tag = if c.internal_inconsistency {
                        "<span class=\"pill\">INTERNAL</span> "
                    } else {
                        ""
                    };
                    let rationale = c
                        .rationale
                        .as_deref()
                        .map(|r| {
                            format!("<br><span class=\"muted\">Basis: {}</span>", escape_html(r))
                        })
                        .unwrap_or_default();
                    let _ = write!(
                        cell,
                        "<li>{scope_tag}<strong>{}</strong> · <span class=\"loc-badge\">{} @ {}</span> {}<br>&ldquo;{}&rdquo;<br><span class=\"muted\">Record: {} · Link: {}</span>{}</li>",
                        escape_html(&c.relation.replace('_', " ")),
                        escape_html(&c.source),
                        escape_html(&c.locator),
                        verification_badge(&c.review_state),
                        escape_html(&c.text),
                        escape_html(&c.review_state),
                        escape_html(&c.link_review_state),
                        rationale
                    );
                }
                cell.push_str("</ul>");
                cell
            };
            let _ = writeln!(
                out,
                "<tr><td>{topic_cell}</td><td><span class=\"loc-badge\">{} @ {}</span> {}<br><span class=\"muted\">{}</span>{hearsay}{timing}<p>&ldquo;{}&rdquo;</p></td><td>{contrast_cell}</td></tr>",
                escape_html(&row.source),
                escape_html(&row.locator),
                verification_badge(&row.review_state),
                escape_html(&row.role),
                escape_html(&row.text),
            );
        }
        let _ = writeln!(out, "</tbody></table>");
    }

    if sheet.includes_privileged && !sheet.cross_examination_points.is_empty() {
        let _ = writeln!(out, "<h2>Privileged Cross-Examination Points</h2>");
        for item in &sheet.cross_examination_points {
            let _ = writeln!(
                out,
                "<section class=\"card privileged-card\"><h3>{} <span class=\"pill\">v{}</span></h3><p>{}</p><p class=\"muted\">Author: {}</p></section>",
                escape_html(&item.title),
                item.version,
                escape_html(&item.body),
                escape_html(&item.author),
            );
        }
    }

    let _ = writeln!(out, "</body></html>");
    out
}

/// Renders a print-ready **Pozner & Dodd § 10.08 Prepared Cross-Examination Plan**
/// in two-column/three-column podium layout (`Leading Fact / Question` |
/// `Exact Source & Verbatim Anchor` | `Tactics`).
///
/// Always carries the red `PRIVILEGED DEFENSE WORK PRODUCT — DO NOT DISCLOSE` banner.
pub fn render_cross_plan_html(plan: &WitnessCrossPlan) -> String {
    let mut out = String::with_capacity(8192);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head><meta charset=\"utf-8\">");
    let _ = writeln!(
        out,
        "<title>CROSS PLAN — {} ({})</title>",
        escape_html(&plan.witness_name),
        escape_html(&plan.case_name)
    );
    let _ = writeln!(
        out,
        "<style>{PRINT_STYLES}{PODIUM_STYLES}</style></head><body>"
    );
    let _ = writeln!(
        out,
        "<div class=\"banner privileged\">PRIVILEGED DEFENSE WORK PRODUCT — PREPARED CROSS-EXAMINATION CHAPTERS — DO NOT DISCLOSE</div>"
    );
    write_disclosure_warning_banner(&mut out, &plan.disclosure_warnings);
    let _ = writeln!(
        out,
        "<h1>Cross-Examination Plan: {}</h1>",
        escape_html(&plan.witness_name)
    );
    let mut meta_notes = String::new();
    if let Some(notes) = &plan.witness_notes {
        let _ = write!(meta_notes, " · ID Note: {}", escape_html(notes));
    }
    let _ = writeln!(
        out,
        "<p class=\"meta\">Case: <strong>{}</strong> (<code>{}</code>) · Chapters: <strong>{}</strong>{meta_notes}</p>",
        escape_html(&plan.case_name),
        escape_html(&plan.case_id),
        plan.chapters.len(),
    );
    if plan.unverified_citations > 0 {
        let _ = writeln!(
            out,
            "<div class=\"card privileged-card\"><strong>RULE 17 CHECK WARNING:</strong> {} pinned source anchor(s) in this cross plan are not yet marked <code>verified</code> against their original file.</div>",
            plan.unverified_citations
        );
    }

    if plan.chapters.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"muted\">No prepared cross-examination chapters authored for this witness yet.</p>"
        );
    } else {
        for chapter in &plan.chapters {
            let _ = writeln!(
                out,
                "<h2>Chapter {}: {}</h2>",
                chapter.ordinal,
                escape_html(&chapter.title)
            );
            if let Some(goal) = &chapter.goal {
                let _ = writeln!(
                    out,
                    "<p class=\"meta\"><strong>Chapter Goal:</strong> {}</p>",
                    escape_html(goal)
                );
            }
            let _ = writeln!(
                out,
                "<table class=\"podium-grid\"><thead><tr><th class=\"col-commit\">Leading Fact / Question</th><th class=\"col-anchor\">Exact Source &amp; Verbatim Anchor</th></tr></thead><tbody>"
            );
            for line in &chapter.lines {
                let tactic = line
                    .tactic_note
                    .as_deref()
                    .map(|t| {
                        format!(
                            "<br><span class=\"muted\"><em>Tactic:</em> {}</span>",
                            escape_html(t)
                        )
                    })
                    .unwrap_or_default();
                let anchor_cell = if let (Some(src), Some(loc)) = (&line.source, &line.locator) {
                    let badge = line.review_state.as_deref().map_or("", verification_badge);
                    let quote = line
                        .verbatim_text
                        .as_deref()
                        .map(|q| format!("<p>&ldquo;{}&rdquo;</p>", escape_html(q)))
                        .unwrap_or_default();
                    format!(
                        "<span class=\"loc-badge\">{} @ {}</span> {badge}{quote}",
                        escape_html(src),
                        escape_html(loc)
                    )
                } else {
                    "<span class=\"muted\">Framing / setup question (no pinned source)</span>"
                        .to_owned()
                };
                let _ = writeln!(
                    out,
                    "<tr><td><strong>{}.</strong> {}{tactic}</td><td>{anchor_cell}</td></tr>",
                    line.ordinal,
                    escape_html(&line.leading_statement),
                );
            }
            let _ = writeln!(out, "</tbody></table>");
        }
    }

    let _ = writeln!(out, "</body></html>");
    out
}

/// Renders a print-ready **Courtroom Proof Outline** (`Charge -> Element ->
/// Proposition -> Source Passages`) with independent reporting-lineage counts,
/// hearsay/perception transparency, ancillary credibility links, and Rule 29
/// readiness flags (zero numeric scores).
pub fn render_proof_outline_html(outline: &ProofOutline) -> String {
    let mut out = String::with_capacity(8192);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head><meta charset=\"utf-8\">");
    let _ = writeln!(
        out,
        "<title>Proof Outline — {}</title>",
        escape_html(&outline.case_name)
    );
    let _ = writeln!(
        out,
        "<style>{PRINT_STYLES}{PODIUM_STYLES}</style></head><body>"
    );

    let (banner_class, banner_text) = if outline.audience == "work_file" {
        (
            "banner privileged",
            "PRIVILEGED DEFENSE WORK FILE — COURTROOM PROOF OUTLINE — DO NOT DISCLOSE",
        )
    } else {
        (
            "banner disclosable",
            "Disclosable Source-Linked Proof Outline (No Scores, No Privileged Notes)",
        )
    };
    let _ = writeln!(out, "<div class=\"{banner_class}\">{banner_text}</div>");
    write_disclosure_warning_banner(&mut out, &outline.disclosure_warnings);

    let _ = writeln!(
        out,
        "<h1>Proof Outline: {}</h1>",
        escape_html(&outline.case_name)
    );
    let _ = writeln!(
        out,
        "<p class=\"meta\">Case ID: <code>{}</code> · Active charges: <strong>{}</strong> · Dismissed/resolved charges: <strong>{}</strong></p>",
        escape_html(&outline.case_id),
        outline.active_charges.len(),
        outline.dismissed_charges.len(),
    );

    if outline.active_charges.is_empty() {
        let _ = writeln!(out, "<p class=\"muted\">No active charges recorded.</p>");
    } else {
        for charge in &outline.active_charges {
            write_proof_charge_html(&mut out, charge);
        }
    }

    if !outline.dismissed_charges.is_empty() {
        let _ = writeln!(
            out,
            "<h2>Dismissed / Disposed Charges (Collapsed from Active Trial Exposure)</h2>"
        );
        for charge in &outline.dismissed_charges {
            let disp = charge
                .disposition
                .as_deref()
                .map(|d| format!(" — {}", escape_html(d)))
                .unwrap_or_default();
            let cite = charge
                .citation
                .as_deref()
                .map(|c| format!(" ({})", escape_html(c)))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "<section class=\"card\"><strong>{}</strong>{cite} <span class=\"pill\">{}</span>{disp}</section>",
                escape_html(&charge.label),
                escape_html(&charge.posture),
            );
        }
    }

    let _ = writeln!(out, "</body></html>");
    out
}

fn write_proof_charge_html(out: &mut String, charge: &crate::ProofChargeSection) {
    let cite = charge
        .citation
        .as_deref()
        .map(|c| format!(" · <code>{}</code>", escape_html(c)))
        .unwrap_or_default();
    let grade = charge
        .grade
        .as_deref()
        .map(|g| format!(" · {}", escape_html(g)))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "<h2>{} <span class=\"pill\">{}</span>{cite}{grade}</h2>",
        escape_html(&charge.label),
        escape_html(&charge.posture.replace('_', " ")),
    );
    for elem in &charge.elements {
        let _ = writeln!(out, "<section class=\"card\">");
        let _ = writeln!(
            out,
            "<h3>Element {}: {}</h3>",
            elem.ordinal,
            escape_html(&elem.text)
        );
        let mut flags_html = Vec::new();
        if elem.flags.no_mapped_support {
            flags_html.push(
                "<span class=\"warn-unverified\">RULE 29: NO MAPPED PROSECUTION SUPPORT</span>"
                    .to_owned(),
            );
        }
        if elem.flags.sole_reporting_lineage {
            flags_html.push(format!(
                "<span class=\"warn-unverified\">SOLE LINEAGE: {} citations collapse to {} independent lineage</span>",
                elem.supporting_citation_count, elem.supporting_independent_lineages
            ));
        }
        if elem.flags.secondhand_only {
            flags_html.push("<span class=\"warn-unverified\">SECONDHAND / INFERRED ONLY (NO FIRSTHAND ANCHOR)</span>".to_owned());
        }
        if elem.flags.unverified_supporting_locators > 0 {
            flags_html.push(format!(
                "<span class=\"warn-unverified\">RULE 17: {} UNVERIFIED LOCATOR(S)</span>",
                elem.flags.unverified_supporting_locators
            ));
        }
        let lineage_summary = format!(
            "Supporting citations: <strong>{}</strong> across <strong>{}</strong> original file(s) &rarr; <strong>{}</strong> independent reporting lineage(s)",
            elem.supporting_citation_count,
            elem.supporting_original_files,
            elem.supporting_independent_lineages
        );
        let _ = writeln!(out, "<p class=\"meta\">{lineage_summary}</p>");
        if !flags_html.is_empty() {
            let _ = writeln!(out, "<p>{}</p>", flags_html.join(" "));
        }
        if elem.propositions.is_empty() {
            let _ = writeln!(
                out,
                "<p class=\"muted\">No propositions mapped to this element.</p>"
            );
        } else {
            for prop in &elem.propositions {
                let _ = writeln!(
                    out,
                    "<h4><span class=\"pill\">{}</span> {} <span class=\"muted\">({} file(s) &rarr; {} independent lineage(s))</span></h4>",
                    escape_html(&prop.assessment.to_uppercase()),
                    escape_html(&prop.text),
                    prop.original_files,
                    prop.independent_lineages,
                );
                if prop.passages.is_empty() {
                    let _ = writeln!(
                        out,
                        "<p class=\"muted\">No source passages linked to this proposition.</p>"
                    );
                } else {
                    let _ = writeln!(out, "<ul class=\"evidence-list\">");
                    for p in &prop.passages {
                        let perc = p
                            .perception_basis
                            .as_deref()
                            .map(|b| format!(" · Perception: <code>{}</code>", escape_html(b)))
                            .unwrap_or_default();
                        let depth = if p.lineage_depth > 1 {
                            format!(" · Reporting depth: <strong>{}</strong>", p.lineage_depth)
                        } else {
                            String::new()
                        };
                        let _ = writeln!(
                            out,
                            "<li><strong>{}</strong> · <span class=\"loc-badge\">{} @ {}</span> {}{perc}{depth}<br>&ldquo;{}&rdquo;",
                            escape_html(&p.relation.replace('_', " ")),
                            escape_html(&p.source),
                            escape_html(&p.locator),
                            verification_badge(&p.review_state),
                            escape_html(&p.text),
                        );
                        if !p.ancillary_links.is_empty() {
                            let _ = writeln!(out, "<ul>");
                            for anc in &p.ancillary_links {
                                let _ = writeln!(
                                    out,
                                    "<li><strong>[{}]</strong> <span class=\"loc-badge\">{} @ {}</span> {} — &ldquo;{}&rdquo;</li>",
                                    escape_html(&anc.relation),
                                    escape_html(&anc.source),
                                    escape_html(&anc.locator),
                                    verification_badge(&anc.review_state),
                                    escape_html(&anc.text),
                                );
                            }
                            let _ = writeln!(out, "</ul>");
                        }
                        let _ = writeln!(out, "</li>");
                    }
                    let _ = writeln!(out, "</ul>");
                }
            }
        }
        let _ = writeln!(out, "</section>");
    }
}

fn write_podium_contrast(out: &mut String, item: &ImpeachmentContrast) {
    let scope_tag = if item.internal_inconsistency {
        "<span class=\"pill\">INTERNAL</span> "
    } else {
        ""
    };
    let basis = item
        .rationale
        .as_deref()
        .map(|r| format!("<span class=\"muted\">Basis: {}</span>", escape_html(r)))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "<div>{scope_tag}<strong>[{}]</strong> <span class=\"loc-badge\">{} @ {}</span> {}<p>&ldquo;{}&rdquo;</p>{basis}</div>",
        escape_html(&item.relation.replace('_', " ")),
        escape_html(&item.source),
        escape_html(&item.locator),
        verification_badge(&item.review_state),
        escape_html(&item.text),
    );
}

fn verification_badge(state: &str) -> &'static str {
    if state == "verified" {
        "<span class=\"ok-verified\">VERIFIED</span>"
    } else {
        "<span class=\"warn-unverified\">UNVERIFIED — CHECK ORIGINAL</span>"
    }
}

/// Renders a print-ready HTML **Suppression / Motion Timeline Export**, keeping
/// competing timeline lanes visually distinct (Rule 11) and displaying exact
/// elapsed deltas between anchored events (Rules 34 & 35).
pub fn render_motion_timeline_html(timeline: &MotionTimelineExport) -> String {
    let mut out = String::with_capacity(6144);
    let _ = writeln!(out, "<!DOCTYPE html>");
    let _ = writeln!(out, "<html lang=\"en\">");
    let _ = writeln!(out, "<head><meta charset=\"utf-8\">");
    let _ = writeln!(
        out,
        "<title>Motion Timeline — {}</title>",
        escape_html(&timeline.case_name)
    );
    let _ = writeln!(
        out,
        "<style>{PRINT_STYLES}{PODIUM_STYLES}</style></head><body>"
    );

    let banner_class = if timeline.audience == "work_file" {
        "banner privileged"
    } else {
        "banner disclosable"
    };
    let _ = writeln!(
        out,
        "<div class=\"{banner_class}\">Multi-Lane Motion / Suppression Timeline (Lanes Kept Separate — No Tolerance Windows)</div>"
    );
    write_disclosure_warning_banner(&mut out, &timeline.disclosure_warnings);

    let _ = writeln!(
        out,
        "<h1>Motion Timeline: {}</h1>",
        escape_html(&timeline.case_name)
    );
    let _ = writeln!(
        out,
        "<p class=\"meta\">Audience: <strong>{}</strong> · Lanes included: <code>{}</code></p>",
        escape_html(&timeline.audience),
        escape_html(&timeline.lanes.join(", "))
    );

    if timeline.entries.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"muted\">No timeline events recorded in the selected lanes.</p>"
        );
    } else {
        let _ = writeln!(
            out,
            "<table><thead><tr><th>Anchored Time</th><th>Elapsed Delta</th><th>Lane</th><th>Event &amp; Raw Time</th><th>Exact Source Locators</th></tr></thead><tbody>"
        );
        for row in &timeline.entries {
            let locators = if row.locators.is_empty() {
                "<span class=\"muted\">No linked source locator</span>".to_owned()
            } else {
                row.locators
                    .iter()
                    .map(|l| format!("<code>{}</code>", escape_html(l)))
                    .collect::<Vec<_>>()
                    .join("<br>")
            };
            let raw_part = row
                .raw_time
                .as_deref()
                .map(|r| {
                    format!(
                        "<br><span class=\"muted\">Raw time: {}</span>",
                        escape_html(r)
                    )
                })
                .unwrap_or_default();
            let basis_part = row
                .time_basis
                .as_deref()
                .map(|b| format!("<br><span class=\"muted\">Basis: {}</span>", escape_html(b)))
                .unwrap_or_default();
            let loc_part = row
                .location
                .as_deref()
                .map(|l| {
                    format!(
                        "<br><span class=\"muted\">Location: {}</span>",
                        escape_html(l)
                    )
                })
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "<tr><td><code>{}</code></td><td><code>{}</code></td><td><span class=\"pill\">{}</span></td><td><strong>{}</strong>{raw_part}{basis_part}{loc_part}</td><td>{locators}</td></tr>",
                escape_html(row.normalized_start.as_deref().unwrap_or("unanchored")),
                escape_html(row.delta_from_previous_display.as_deref().unwrap_or("—")),
                escape_html(&row.lane.replace('_', " ")),
                escape_html(&row.label),
            );
        }
        let _ = writeln!(out, "</tbody></table>");
    }

    let _ = writeln!(out, "</body></html>");
    out
}

fn write_disclosure_warning_banner(out: &mut String, warnings: &[crate::DisclosureWarning]) {
    if warnings.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "<div class=\"banner privileged\"><strong>PROTECTIVE ORDER / REDACTION WARNING:</strong> {} source(s) in this case carry disclosure restrictions. Review and redact or withhold before client copy or external disclosure:<ul>",
        warnings.len()
    );
    for warning in warnings {
        let label = crate::DisclosureRestriction::from_db(&warning.restriction)
            .map_or(warning.restriction.as_str(), |r| r.label());
        let _ = writeln!(
            out,
            "<li><strong>{}</strong> ({}) — <strong>{}</strong></li>",
            escape_html(&warning.source),
            escape_html(&warning.production),
            escape_html(label)
        );
    }
    let _ = writeln!(out, "</ul></div>");
}

const SHEET_STYLES: &str = r"
body.sheet { max-width: 780px; font-size: 13px; }
body.sheet table { margin: 0 0 8px; }
body.sheet th { font-variant: small-caps; letter-spacing: 0.04em; font-size: 13px; }
.flags th { background: #f8dcd4; color: #7f1d1d; width: 50%; }
.flags td { color: #7f1d1d; }
.coverage th { background: #dbe8f4; color: #143d59; }
.case th { background: #e6e0ee; color: #2b2540; }
.log th { background: #d9d9d9; }
.log .date { width: 92px; white-space: nowrap; vertical-align: top; }
.log td { vertical-align: top; }
@media print { body.sheet { font-size: 11px; } }
";

const PODIUM_STYLES: &str = r"
.podium-grid { width: 100%; border-collapse: collapse; margin: 0.75rem 0 1.4rem; }
.podium-grid th, .podium-grid td { border: 1px solid #222; padding: 0.45rem 0.6rem; vertical-align: top; }
.podium-grid th { background: #f3f4f6; text-transform: uppercase; font-size: 0.78rem; letter-spacing: 0.04em; }
.podium-grid tr { break-inside: avoid; page-break-inside: avoid; }
.col-commit { width: 46%; }
.col-anchor { width: 54%; }
.loc-badge { font-family: ui-monospace, monospace; font-weight: 700; background: #eef2ff; padding: 0.08rem 0.32rem; border: 1px solid #c7d2fe; }
.warn-unverified { display: inline-block; font-weight: 700; font-size: 0.74rem; color: #991b1b; background: #fee2e2; border: 1px solid #dc2626; padding: 0.05rem 0.32rem; }
.ok-verified { display: inline-block; font-size: 0.74rem; color: #166534; background: #dcfce7; border: 1px solid #16a34a; padding: 0.05rem 0.32rem; }
.contrast-sep { margin-top: 0.45rem; padding-top: 0.45rem; border-top: 1px dashed #9ca3af; }
";
