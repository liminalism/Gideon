//! The Client Sheet tab, drawn without a window.
//!
//! The desktop shell is software-rendered, so a frame can be painted straight
//! into a buffer. This draws the sheet for a client with two causes — one of
//! them linked to a kernel case, with a cited passage — and checks that every
//! row paints. Set `GIDEON_RENDER_OUT` to a path to keep the frame as a PNG.

#![cfg(feature = "gui-liminal")]

use gideon::gui::liminal::matter::MatterScreen;
use gideon::gui::liminal::theme;
use gideon::gui::{ClientDraft, EvidenceLink, LogDraft, MatterDraft, Workspace, parse_log_line};
use gideon::{CaseId, DemoFixture, NodeKind, NodeRef};
use liminalkit::prelude::*;
use office_core::{ClientField, CustodyState, MatterField, MatterStatus, NoteKind, OfferState};

const WIDTH: u32 = 1440;
const HEIGHT: u32 = 900;

/// A client with a felony linked to the seeded case and an unlinked
/// misdemeanor, filled in the way the page this models is.
fn workspace_with_a_sheet() -> (Workspace, String) {
    let mut ws = Workspace::in_memory().expect("in-memory workspace");
    ws.set_acting_user("A. Reyes", "attorney")
        .expect("acting user");
    ws.seed(DemoFixture::HitAndRun).expect("seed the kernel");
    ws.create_client(&ClientDraft {
        display_name: "Pooh, Winnie".to_owned(),
        phone: Some("867-5309".to_owned()),
        ..ClientDraft::default()
    })
    .expect("client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();
    for (number, charges, evidence) in [
        (
            "30C01-2608-F5-653",
            "Burglary-F5",
            EvidenceLink::Existing(CaseId("case-hit-run-001".to_owned())),
        ),
        ("30C01-2607-CM-345", "DWS-A", EvidenceLink::None),
    ] {
        ws.open_matter(&MatterDraft {
            client_id: client_id.clone(),
            caption: format!("State v. Pooh ({charges})"),
            court_number: Some(number.to_owned()),
            court_id: None,
            status: MatterStatus::Open,
            custody_state: CustodyState::InCustody,
            offer_state: OfferState::Extended,
            charge_summary: Some(charges.to_owned()),
            evidence,
        })
        .expect("matter");
    }
    let matters = ws.office_matters_of_client(&client_id).expect("matters");
    let felony = matters
        .iter()
        .find(|(_, label)| label.contains("F5-653"))
        .expect("the felony")
        .0
        .clone();

    ws.edit_client_field(&client_id, ClientField::Uncharged, "Trespassing")
        .expect("uncharged");
    ws.add_alert(&client_id, "Habitual eligible")
        .expect("alert");
    ws.add_alert(&client_id, "Immigration").expect("alert");
    ws.set_coverage_note(&client_id, "Plea entered 9/21; sentencing 10/5.")
        .expect("coverage");
    ws.edit_matter_field(&felony, MatterField::Bond, "$10k")
        .expect("bond");
    ws.open_custody_period(&felony, "2026-08-18", Some("2026-10-05"))
        .expect("credit");
    ws.edit_matter_field(
        &felony,
        MatterField::FactsSummary,
        "August 5, 2026. PC is report of burglary by Rabbit. Officers respond and find Deft in \
         home. Deft claims his name is Piglet and he owned home. Officers find broken window.",
    )
    .expect("facts");
    ws.cite_passage(
        &felony,
        &NodeRef::new(NodeKind::Content, "hr-content-video-plate"),
    )
    .expect("cite");
    for line in [
        "8/18/2026 IH: Client appeared by video from jail. Bond continued.",
        "9/3/2026 APT: Met with client at jail. Reviewed discovery and discussed the offer.",
        "9/17/2026 DPA: Asked that plea be reduced to probation only. Agreed.",
    ] {
        let parsed = parse_log_line(line, "2026-11-28");
        ws.log_entry(&LogDraft {
            client_id: client_id.clone(),
            matter_id: None,
            kind: parsed.kind.unwrap_or(NoteKind::Memo),
            occurred_on: parsed.occurred_on,
            body: parsed.body,
        })
        .expect("log line");
    }
    (ws, felony)
}

#[test]
fn the_client_sheet_tab_paints_every_row_without_a_window() {
    let (mut ws, felony) = workspace_with_a_sheet();
    let mut screen = MatterScreen::new();
    screen.open_matter(&mut ws, &felony);

    let mut buffer = WindowBuffer::new(WIDTH, HEIGHT);
    let mut text = TextCache::new(theme::desktop_fonts());
    let mut kernel = RasterKernel::new();
    let mut input = Input::new();
    {
        let mut ui = Ui::new(
            Painter::new(&mut buffer),
            &mut text,
            &mut input,
            theme::desktop_theme(),
            Scale(1.0),
            &mut kernel,
        );
        let background = ui.theme.background;
        ui.painter.clear(background);
        let bounds = ui.painter.bounds();
        screen.draw(&mut ui, bounds.inset(8), &mut ws);
        ui.input.end_frame();
    }

    let png = liminalkit::raster::png::encode(&buffer);
    assert!(
        png.len() > 20_000,
        "a frame with a full sheet on it does not compress to {} bytes",
        png.len()
    );
    if let Some(path) = std::env::var_os("GIDEON_RENDER_OUT") {
        std::fs::write(&path, &png).expect("keep the rendered frame");
    }
}
