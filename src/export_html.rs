//! Standalone, zero-JavaScript, print-ready HTML exports.
//!
//! Canonical machine exports remain JSON (`Store::export_case`). Working
//! defenders also need something they can print, save to PDF via browser print,
//! or carry into court. These renderers consume [`CaseExport`] (and optionally
//! [`CaseDigest`]) without querying SQLite directly, so the structural
//! privilege boundary of [`Store::export_case`] is preserved end to end.

use std::fmt::Write as _;

use crate::{CaseDigest, CaseExport, Error, Result};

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
            "<table><thead><tr><th>Production</th><th>Received</th><th>Source</th><th>Kind</th><th>Status</th><th>Review</th></tr></thead><tbody>"
        );
        for item in &export.productions {
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&item.production),
                escape_html(item.received_at.as_deref().unwrap_or("—")),
                escape_html(&item.source),
                escape_html(&item.source_kind),
                escape_html(&item.integrity_status),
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
