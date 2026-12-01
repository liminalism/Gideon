//! Context-aware inline top-bar search input and dropdown popover.
//!
//! - When a matter or evidence case is open, defaults to **Current Case** mode:
//!   zero-query displays a quick-jump index (discovery files, people/entities,
//!   open deadlines, privileged issues), and typing searches all text-based
//!   case content (discovery passages, files, people, client sheet/log notes,
//!   deadlines, charges, timeline, propositions, and issues).
//! - When no case is open (Today, caseload browser, Deadlines), defaults to
//!   **All Cases & Names** mode: zero-query pins Today's Docket at the top
//!   followed by all matters, unlinked standalone cases, and clients; typing
//!   matches matters, clients, standalone cases, and conservative cross-case
//!   person/entity mentions (omitting office notes and preserving case isolation).
//! - Press `Tab` (or click the scope toggle) while in a case to switch between
//!   **This Case** and **All Cases & Names** at any time.

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;

use crate::CaseId;
use crate::gui::{CaseSearchItemKind, CaseSearchView, GlobalSearchView, Workspace};

use super::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Identifies the currently opened case/matter for context-aware search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCaseContext {
    /// Active office matter id when an office matter is open.
    pub matter_id: Option<String>,
    /// Active evidence case id (linked to the matter or standalone).
    pub case_id: Option<CaseId>,
    /// Short human label for placeholders and the scope pill.
    pub label: String,
}

/// Active search scope inside the dropdown popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScope {
    /// Scoped to the currently opened matter/case.
    CurrentCase,
    /// Scoped to all cases, matters, clients, and cross-case person mentions.
    AllCases,
}

/// Navigation action emitted when a user picks a search result.
#[derive(Debug, Clone)]
pub enum SearchBarAction {
    /// No navigation triggered.
    None,
    /// Open an office matter in the workspace.
    OpenMatter(String),
    /// Open a client's sheet (or first matter).
    OpenClient(String),
    /// Open a standalone evidence case in Discovery & Viewer.
    OpenEvidenceCase(CaseId),
    /// Open a case's Discovery & Viewer pre-searched for a person's name
    /// (from a conservative cross-case mention / conflict hint).
    OpenCaseWithPersonSearch {
        /// Evidence case identifier.
        case_id: CaseId,
        /// Person/entity name to search within that case's discovery.
        person_name: String,
    },
    /// Jump to one discovery source in the currently opened case.
    JumpToSource {
        /// Immutable source identifier.
        source_id: String,
    },
    /// Jump to one full-text discovery passage in the currently opened case.
    JumpToPassage {
        /// Matching content identifier.
        content_id: String,
        /// Owning source display name.
        source_name: String,
        /// Query string to sync into Discovery's local hit list.
        query: String,
    },
    /// Jump to Discovery & Viewer pre-searched for a person/entity in this case.
    JumpToCasePerson {
        /// Person/entity display name.
        display_name: String,
    },
    /// Jump to the Client Sheet tab of the currently opened matter.
    JumpToClientSheet,
    /// Jump to a specific Case Analysis subtab (`0`=Standing, `1`=Timeline,
    /// `2`=Charges & Packets, `3`=Privileged Issues).
    JumpToAnalysis {
        /// Zero-based analysis subtab index.
        subtab: usize,
    },
}

enum PopoverRow {
    Header(String),
    Item {
        badge: String,
        tone: BadgeTone,
        title: String,
        subtitle: String,
        action: SearchBarAction,
    },
}

impl PopoverRow {
    const fn is_selectable(&self) -> bool {
        matches!(self, Self::Item { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTransition {
    Idle,
    /// Focus the inline search field on the next `draw_field`.
    FocusField,
    /// Dismissed this frame: paint unfocused once, and report `reset_focus = true`
    /// at the end of the frame so `liminalkit`'s `Focus` releases the input.
    Dismissed {
        skip_field_once: bool,
    },
}

/// Persistent state for the inline top-bar search input and dropdown popover.
pub struct SearchBar {
    query: TextFieldState,
    open: bool,
    scope: SearchScope,
    /// Cached query + scope + context signature used to avoid rebuilding every frame.
    cached_key: Option<(String, SearchScope, Option<String>, Option<String>)>,
    rows: Vec<PopoverRow>,
    selected_row: Option<usize>,
    scroll: ScrollState,
    /// Last drawn device-pixel rect of the inline search field in the top bar.
    last_field_rect: Rect,
    /// Last drawn device-pixel rect of the dropdown popover (used by `before_frame`).
    last_popover_rect: Rect,
    /// Pending focus / dismissal transition for the inline search input.
    focus_transition: FocusTransition,
    /// Text-editing keys stashed by `before_frame` for `draw_field`.
    pending_text_keys: Vec<KeyInput>,
    /// Navigation key intents stashed by `before_frame`.
    pending_nav: Vec<NavKey>,
    /// Click position inside the popover stashed by `before_frame`.
    pending_popover_click: Option<(i32, i32)>,
    /// Vertical scroll wheel delta (sample sign) stashed by `before_frame`.
    pending_scroll_dy: f32,
}

#[derive(Debug, Clone, Copy)]
enum NavKey {
    Up,
    Down,
    Enter,
    Tab,
}

impl Default for SearchBar {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchBar {
    /// Creates a closed, empty search bar.
    pub fn new() -> Self {
        Self {
            query: TextFieldState::new(),
            open: false,
            scope: SearchScope::AllCases,
            cached_key: None,
            rows: Vec::new(),
            selected_row: None,
            scroll: ScrollState::default(),
            last_field_rect: Rect::new(0, 0, 0, 0),
            last_popover_rect: Rect::new(0, 0, 0, 0),
            focus_transition: FocusTransition::Idle,
            pending_text_keys: Vec::new(),
            pending_nav: Vec::new(),
            pending_popover_click: None,
            pending_scroll_dy: 0.0,
        }
    }

    /// Whether the results dropdown popover is currently open.
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Returns `true` once if the screen should set `ctx.reset_focus = true`
    /// at the end of this frame to release keyboard focus from the search bar.
    pub const fn take_reset_focus(&mut self) -> bool {
        if matches!(self.focus_transition, FocusTransition::Dismissed { .. }) {
            self.focus_transition = FocusTransition::Idle;
            true
        } else {
            false
        }
    }

    /// Closes the dropdown popover without clearing typed text.
    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.focus_transition = FocusTransition::Dismissed {
                skip_field_once: true,
            };
        } else if self.focus_transition == FocusTransition::FocusField {
            self.focus_transition = FocusTransition::Idle;
        }
        self.last_popover_rect = Rect::new(0, 0, 0, 0);
        self.pending_text_keys.clear();
        self.pending_nav.clear();
        self.pending_popover_click = None;
        self.pending_scroll_dy = 0.0;
    }

    /// Clears the query text and closes the dropdown popover.
    fn clear_and_close(&mut self) {
        self.query.set_text("");
        self.cached_key = None;
        self.open = false;
        self.focus_transition = FocusTransition::Dismissed {
            skip_field_once: true,
        };
        self.last_popover_rect = Rect::new(0, 0, 0, 0);
        self.pending_text_keys.clear();
        self.pending_nav.clear();
        self.pending_popover_click = None;
        self.pending_scroll_dy = 0.0;
    }

    /// Invalidates cached results (e.g. after mutations or switching cases).
    pub fn invalidate(&mut self) {
        self.cached_key = None;
    }

    /// Toggles or focuses the inline search bar from `Ctrl+K`.
    pub fn toggle_from_shortcut(&mut self, open_case: Option<&OpenCaseContext>) {
        if self.open {
            self.close();
        } else {
            self.open_for_context(open_case);
            self.focus_transition = FocusTransition::FocusField;
        }
    }

    fn open_for_context(&mut self, open_case: Option<&OpenCaseContext>) {
        self.open = true;
        self.scope = if open_case.is_some() {
            SearchScope::CurrentCase
        } else {
            SearchScope::AllCases
        };
        self.cached_key = None;
        self.scroll = ScrollState::default();
    }

    fn popover_rect(&self, bounds: Rect, scale: Scale) -> Rect {
        let min_w = scale.px(560);
        let pad = scale.px(10);
        let max_w = (bounds.w - pad * 2).max(scale.px(240));
        let w = self.last_field_rect.w.max(min_w).min(max_w);
        let x = self
            .last_field_rect
            .x
            .min(bounds.right() - w - pad)
            .max(bounds.x + pad);
        let y = self.last_field_rect.bottom() + scale.px(4);
        let avail_h = (bounds.bottom() - y - scale.px(26)).max(scale.px(160));
        let h = scale.px(470).min(avail_h);
        Rect::new(x, y, w, h)
    }

    /// Claims keyboard, click, and wheel input before background screens draw
    /// whenever the dropdown popover is open.
    pub fn before_frame(&mut self, input: &mut Input, bounds: Rect, scale: Scale) {
        self.pending_text_keys.clear();
        self.pending_nav.clear();
        self.pending_popover_click = None;
        self.pending_scroll_dy = 0.0;

        if !self.open {
            return;
        }

        let pop = if self.last_popover_rect.w > 0 {
            self.last_popover_rect
        } else {
            self.popover_rect(bounds, scale)
        };

        // Claim every key so background views never react while searching.
        let mut saw_escape = false;
        for key in input.take_keys() {
            match key {
                KeyInput::Up => self.pending_nav.push(NavKey::Up),
                KeyInput::Down => self.pending_nav.push(NavKey::Down),
                KeyInput::Enter => self.pending_nav.push(NavKey::Enter),
                KeyInput::Tab => self.pending_nav.push(NavKey::Tab),
                KeyInput::Escape => saw_escape = true,
                other => self.pending_text_keys.push(other),
            }
        }
        if saw_escape {
            self.clear_and_close();
            input.clear_focus_request();
            return;
        }

        // Handle clicks: inside popover -> stash for draw_popover;
        // inside field -> leave for draw_field; outside both -> dismiss & preserve text.
        if let Some(pos) = input.press_position() {
            if pop.contains(pos.0, pos.1) {
                let _ = input.take_click(pop);
                self.pending_popover_click = Some(pos);
            } else if !self.last_field_rect.contains(pos.0, pos.1) {
                let _ = input.take_click(bounds);
                self.close();
                input.clear_focus_request();
                return;
            }
        }
        let _ = input.take_context_click(pop);

        // Claim scroll wheel over the popover so background panes do not scroll.
        let (_, dy) = input.take_scroll(pop);
        self.pending_scroll_dy = dy;
    }

    /// Draws the inline search input (plus `x` clear button when non-empty)
    /// inside the top bar. Call before the main screen draws.
    pub fn draw_field(&mut self, ui: &mut Ui<'_>, area: Rect, open_case: Option<&OpenCaseContext>) {
        self.last_field_rect = area;

        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();

        let has_text = !self.query.text().is_empty();
        let (field_rect, clear_rect) = if has_text {
            let parts = hstack(area, ui.px(3), &[Length::FILL, Length::Px(ui.px(24))]);
            (parts[0], Some(parts[1]))
        } else {
            (area, None)
        };

        if let Some(crect) = clear_rect
            && theme::btn(ui, crect, "x", mono, neutral)
        {
            self.query.set_text("");
            self.cached_key = None;
            self.scroll = ScrollState::default();
            if self.open {
                self.focus_transition = FocusTransition::FocusField;
            }
        }

        let placeholder = match open_case {
            Some(ctx) => format!(
                "Search in {}... (Ctrl+K)",
                theme::truncate_chars(&ctx.label, 28)
            ),
            None => "Search cases & names... (Ctrl+K)".to_owned(),
        };

        // If dismissed this frame (Esc, click-outside, or Ctrl+K toggle-off),
        // paint unfocused and skip focus acquisition so the dropdown stays closed
        // while `ctx.reset_focus = true` clears widget focus at frame end.
        if let FocusTransition::Dismissed {
            skip_field_once: true,
        } = self.focus_transition
        {
            self.focus_transition = FocusTransition::Dismissed {
                skip_field_once: false,
            };
            ui.paint_text_field(&mut self.query, field_rect, &placeholder, false, false);
            return;
        }

        let clicked_field = ui
            .input
            .press_position()
            .is_some_and(|(x, y)| field_rect.contains(x, y));

        if self.focus_transition == FocusTransition::FocusField {
            ui.input.focus_at(field_rect.x + 2, field_rect.y + 2);
            self.focus_transition = FocusTransition::Idle;
        }

        // Hand back only text-editing keys to the field, then strip leftovers
        // while open so background views stay quiet.
        if !self.pending_text_keys.is_empty() {
            ui.input
                .restore_keys(std::mem::take(&mut self.pending_text_keys));
        }

        let (changed, focused) = ui.text_field_input(&mut self.query, field_rect, false, false);
        if self.open {
            let _ = ui.input.take_keys();
        }

        if (clicked_field || changed) && !self.open {
            self.open_for_context(open_case);
        }

        // If the user navigated away from an open case while scope was CurrentCase,
        // fall back cleanly to AllCases.
        if open_case.is_none() && self.scope == SearchScope::CurrentCase {
            self.scope = SearchScope::AllCases;
            self.cached_key = None;
        }

        ui.paint_text_field(
            &mut self.query,
            field_rect,
            &placeholder,
            focused && self.open,
            false,
        );
    }

    /// Draws the floating results dropdown popover last (above the main screen)
    /// and returns any navigation action chosen by click or `Enter`.
    pub fn draw_popover(
        &mut self,
        ui: &mut Ui<'_>,
        bounds: Rect,
        workspace: &Workspace,
        open_case: Option<&OpenCaseContext>,
    ) -> SearchBarAction {
        if !self.open {
            self.last_popover_rect = Rect::new(0, 0, 0, 0);
            return SearchBarAction::None;
        }

        // Handle Tab / Up / Down / Enter before rebuilding so results reflect the new scope immediately.
        let nav = std::mem::take(&mut self.pending_nav);
        let mut enter_pressed = false;
        let mut move_steps: i32 = 0;
        for key in nav {
            match key {
                NavKey::Tab => {
                    if open_case.is_some() {
                        self.scope = match self.scope {
                            SearchScope::CurrentCase => SearchScope::AllCases,
                            SearchScope::AllCases => SearchScope::CurrentCase,
                        };
                        self.cached_key = None;
                        self.scroll = ScrollState::default();
                    }
                }
                NavKey::Up => move_steps -= 1,
                NavKey::Down => move_steps += 1,
                NavKey::Enter => enter_pressed = true,
            }
        }

        let pop = self.popover_rect(bounds, ui.scale);
        self.last_popover_rect = pop;

        let click = self.pending_popover_click.take();
        let scroll_dy = std::mem::take(&mut self.pending_scroll_dy);

        // Paint elevated popover surface.
        ui.painter.push_clip(bounds);
        let radius = ui.px(ui.theme.corner_radius);
        ui.painter
            .shadow_rect(pop, ui.px(3), ui.px(6), 0x0010_1010, 50);
        ui.rounded(
            pop,
            radius,
            ui.px(ui.theme.border_width),
            palette::PANEL,
            palette::EDGE,
        );

        let inner = pop.inset(ui.px(8));
        let gap = ui.px(6);
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let layout = vstack(inner, gap, &[Length::Px(ui.px(26)), Length::FILL]);
        let (header_rect, list_rect) = (layout[0], layout[1]);

        // --- Scope Toggle Header ---
        if let Some(ctx) = open_case {
            let hcols = hstack(
                header_rect,
                ui.px(6),
                &[Length::Px(ui.px(210)), Length::Px(ui.px(160)), Length::FILL],
            );
            let case_label = format!("This Case: {}", theme::truncate_chars(&ctx.label, 18));
            let case_style = if self.scope == SearchScope::CurrentCase {
                primary
            } else {
                neutral
            };
            let all_style = if self.scope == SearchScope::AllCases {
                primary
            } else {
                neutral
            };
            let _ = theme::btn(ui, hcols[0], &case_label, body, case_style);
            let _ = theme::btn(ui, hcols[1], "All Cases & Names", body, all_style);
            if let Some((cx, cy)) = click {
                if hcols[0].contains(cx, cy) && self.scope != SearchScope::CurrentCase {
                    self.scope = SearchScope::CurrentCase;
                    self.cached_key = None;
                    self.scroll = ScrollState::default();
                } else if hcols[1].contains(cx, cy) && self.scope != SearchScope::AllCases {
                    self.scope = SearchScope::AllCases;
                    self.cached_key = None;
                    self.scroll = ScrollState::default();
                }
            }
            ui.label_styled(
                hcols[2],
                "Tab: scope  Esc: close",
                mono,
                palette::MUTED,
                Align::Right,
            );
        } else {
            let hcols = hstack(
                header_rect,
                ui.px(6),
                &[Length::FILL, Length::Px(ui.px(190))],
            );
            ui.label_styled(
                hcols[0],
                "ALL CASES & NAMES",
                mono,
                palette::MUTED,
                Align::Left,
            );
            ui.label_styled(
                hcols[1],
                "Up/Down  Enter  Esc",
                mono,
                palette::MUTED,
                Align::Right,
            );
        }

        // Refresh rows if query, scope, or active case context changed.
        self.ensure_rows(workspace, open_case);

        // Apply Up/Down keyboard navigation across selectable rows only.
        if move_steps != 0 {
            self.move_selection(move_steps);
        }

        // Compute row heights and total content height for scrolling & reveal.
        let header_h = ui.px(22);
        let item_h = ui.px(38);
        let heights: Vec<i32> = self
            .rows
            .iter()
            .map(|r| match r {
                PopoverRow::Header(_) => header_h,
                PopoverRow::Item { .. } => item_h,
            })
            .collect();
        let total_content_h: i32 = heights.iter().copied().sum();

        if scroll_dy.abs() > f32::EPSILON {
            let delta = (-scroll_dy).round() as i32;
            self.scroll.scroll_by(delta, list_rect.h, total_content_h);
        }
        if move_steps != 0
            && let Some(sel) = self.selected_row
        {
            let top: i32 = heights.iter().take(sel).copied().sum();
            let h = heights.get(sel).copied().unwrap_or(item_h);
            self.scroll.reveal(top, h, list_rect.h, total_content_h);
        }

        let mut picked: Option<usize> = None;

        if self.rows.is_empty() {
            let empty_msg = match self.scope {
                SearchScope::CurrentCase => {
                    if self.query.text().trim().is_empty() {
                        "No discovery files, entities, deadlines, or issues in this case yet. Press Tab for All Cases & Names."
                    } else {
                        "No matches in this case. Press Tab to search All Cases & Names."
                    }
                }
                SearchScope::AllCases => {
                    if self.query.text().trim().is_empty() {
                        "No cases or clients yet."
                    } else {
                        "No matching cases or names."
                    }
                }
            };
            ui.desktop_label(
                list_rect.inset(ui.px(10)),
                empty_msg,
                palette::MUTED,
                Align::Left,
            );
        } else {
            let selected = self.selected_row;
            ui.scroll_list(
                &mut self.scroll,
                list_rect,
                &heights,
                |ui, idx, rect| match &self.rows[idx] {
                    PopoverRow::Header(label) => {
                        ui.label_styled(
                            rect.inset(ui.px(3)),
                            label,
                            mono,
                            palette::MUTED,
                            Align::Left,
                        );
                    }
                    PopoverRow::Item {
                        badge,
                        tone,
                        title,
                        subtitle,
                        ..
                    } => {
                        let is_selected = selected == Some(idx);
                        let hovered = ui.input.hovering(rect);
                        if is_selected {
                            ui.painter.fill_rect(rect, palette::SELECTION);
                        } else if hovered {
                            ui.painter.fill_rect(rect, palette::HOVER);
                        }
                        if let Some((cx, cy)) = click
                            && rect.contains(cx, cy)
                        {
                            picked = Some(idx);
                        }

                        let cols = hstack(
                            rect.inset(ui.px(3)),
                            ui.px(8),
                            &[Length::Px(ui.px(106)), Length::FILL],
                        );
                        let badge_box = Rect::new(
                            cols[0].x,
                            cols[0].y + ui.px(4),
                            cols[0].w,
                            (cols[0].h - ui.px(8)).max(ui.px(18)),
                        );
                        theme::status_badge(ui, badge_box, badge, *tone);

                        let title_color = if *tone == BadgeTone::Warn {
                            palette::WARN_TEXT
                        } else {
                            palette::INK
                        };

                        if subtitle.is_empty() {
                            ui.desktop_label(
                                cols[1],
                                &theme::truncate_chars(title, 76),
                                title_color,
                                Align::Left,
                            );
                        } else {
                            let lines =
                                vstack(cols[1], ui.px(1), &[Length::Px(ui.px(17)), Length::FILL]);
                            ui.desktop_label(
                                lines[0],
                                &theme::truncate_chars(title, 76),
                                title_color,
                                Align::Left,
                            );
                            ui.label_styled(
                                lines[1],
                                &theme::truncate_chars(subtitle, 88),
                                mono,
                                palette::MUTED,
                                Align::Left,
                            );
                        }
                    }
                },
            );
        }

        ui.painter.pop_clip();

        if picked.is_none() && enter_pressed {
            picked = self.selected_row;
        }

        if let Some(idx) = picked
            && let Some(PopoverRow::Item { action, .. }) = self.rows.get(idx)
        {
            let chosen = action.clone();
            // Clear text and close on pick so the bar cleanly returns to its context placeholder.
            self.clear_and_close();
            return chosen;
        }

        SearchBarAction::None
    }

    fn move_selection(&mut self, steps: i32) {
        let selectable: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.is_selectable().then_some(i))
            .collect();
        if selectable.is_empty() {
            self.selected_row = None;
            return;
        }
        let cur_pos = self
            .selected_row
            .and_then(|sel| selectable.iter().position(|&idx| idx == sel))
            .unwrap_or(0);
        let len = selectable.len() as isize;
        let next_pos = ((cur_pos as isize + steps as isize).rem_euclid(len)) as usize;
        self.selected_row = Some(selectable[next_pos]);
    }

    fn ensure_rows(&mut self, workspace: &Workspace, open_case: Option<&OpenCaseContext>) {
        let query_text = self.query.text().to_owned();
        let matter_key = open_case.and_then(|c| c.matter_id.clone());
        let case_key = open_case.and_then(|c| c.case_id.as_ref().map(|id| id.0.clone()));
        let key = (query_text.clone(), self.scope, matter_key, case_key);
        if self.cached_key.as_ref() == Some(&key) {
            return;
        }

        self.rows = match self.scope {
            SearchScope::CurrentCase => {
                if let Some(ctx) = open_case {
                    let view = workspace.case_search_view(
                        ctx.matter_id.as_deref(),
                        ctx.case_id.as_ref(),
                        &query_text,
                        25,
                    );
                    build_case_rows(view)
                } else {
                    let view = workspace.global_search_view(&query_text, 25);
                    build_global_rows(view)
                }
            }
            SearchScope::AllCases => {
                let view = workspace.global_search_view(&query_text, 25);
                build_global_rows(view)
            }
        };

        self.selected_row = self.rows.iter().position(PopoverRow::is_selectable);
        self.scroll = ScrollState::default();
        self.cached_key = Some(key);
    }
}

fn build_case_rows(view: CaseSearchView) -> Vec<PopoverRow> {
    let mut rows = Vec::new();
    let query = view.query.clone();

    if !view.passages.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "DISCOVERY PASSAGES ({})",
            view.passages.len()
        )));
        for item in view.passages {
            if let CaseSearchItemKind::Passage {
                content_id,
                source_name,
                ..
            } = item.kind
            {
                rows.push(PopoverRow::Item {
                    badge: "PASSAGE".to_owned(),
                    tone: BadgeTone::Ok,
                    title: item.title,
                    subtitle: item.subtitle,
                    action: SearchBarAction::JumpToPassage {
                        content_id,
                        source_name,
                        query: query.clone(),
                    },
                });
            }
        }
    }

    if !view.sources.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "DISCOVERY FILES ({})",
            view.sources.len()
        )));
        for item in view.sources {
            if let CaseSearchItemKind::Source {
                source_id,
                modality,
                ..
            } = item.kind
            {
                rows.push(PopoverRow::Item {
                    badge: theme::pretty_enum(&modality),
                    tone: BadgeTone::Neutral,
                    title: item.title,
                    subtitle: item.subtitle,
                    action: SearchBarAction::JumpToSource { source_id },
                });
            }
        }
    }

    if !view.entities.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "PEOPLE & ENTITIES ({})",
            view.entities.len()
        )));
        for item in view.entities {
            if let CaseSearchItemKind::Entity {
                kind, display_name, ..
            } = item.kind
            {
                rows.push(PopoverRow::Item {
                    badge: theme::pretty_enum(&kind),
                    tone: BadgeTone::Neutral,
                    title: item.title,
                    subtitle: item.subtitle,
                    action: SearchBarAction::JumpToCasePerson { display_name },
                });
            }
        }
    }

    if !view.sheet_items.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "CLIENT SHEET & CASE LOG ({})",
            view.sheet_items.len()
        )));
        for item in view.sheet_items {
            if let CaseSearchItemKind::SheetNote { label } = item.kind {
                let tone = if label.eq_ignore_ascii_case("alert") {
                    BadgeTone::Warn
                } else {
                    BadgeTone::Neutral
                };
                rows.push(PopoverRow::Item {
                    badge: label,
                    tone,
                    title: item.title,
                    subtitle: item.subtitle,
                    action: SearchBarAction::JumpToClientSheet,
                });
            }
        }
    }

    if !view.deadlines.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "DEADLINES ({})",
            view.deadlines.len()
        )));
        for item in view.deadlines {
            if let CaseSearchItemKind::Deadline { overdue, .. } = item.kind {
                rows.push(PopoverRow::Item {
                    badge: if overdue { "OVERDUE" } else { "DEADLINE" }.to_owned(),
                    tone: if overdue {
                        BadgeTone::Danger
                    } else {
                        BadgeTone::Warn
                    },
                    title: item.title,
                    subtitle: item.subtitle,
                    action: SearchBarAction::JumpToClientSheet,
                });
            }
        }
    }

    if !view.analysis.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "CASE ANALYSIS ({})",
            view.analysis.len()
        )));
        for item in view.analysis {
            let (badge, tone, subtab) = match item.kind {
                CaseSearchItemKind::Charge => ("CHARGE", BadgeTone::Neutral, 0),
                CaseSearchItemKind::TimelineEvent => ("TIMELINE", BadgeTone::Neutral, 1),
                CaseSearchItemKind::Proposition => ("PACKET", BadgeTone::Ok, 2),
                CaseSearchItemKind::PrivilegedIssue => ("ISSUE", BadgeTone::Warn, 3),
                _ => continue,
            };
            rows.push(PopoverRow::Item {
                badge: badge.to_owned(),
                tone,
                title: item.title,
                subtitle: item.subtitle,
                action: SearchBarAction::JumpToAnalysis { subtab },
            });
        }
    }

    rows
}

fn build_global_rows(view: GlobalSearchView) -> Vec<PopoverRow> {
    let mut rows = Vec::new();

    if view.query.is_empty() {
        if !view.docket_today.is_empty() {
            rows.push(PopoverRow::Header(format!(
                "TODAY'S DOCKET ({})",
                view.docket_today.len()
            )));
            for item in view.docket_today {
                let action = match item.matter_id {
                    Some(mid) => SearchBarAction::OpenMatter(mid),
                    None => SearchBarAction::OpenClient(item.client_id),
                };
                rows.push(PopoverRow::Item {
                    badge: "TODAY".to_owned(),
                    tone: BadgeTone::Ok,
                    title: item.client_name,
                    subtitle: item.subtitle,
                    action,
                });
            }
        }

        let total_cases = view.matters.len() + view.standalone_cases.len();
        if total_cases > 0 {
            rows.push(PopoverRow::Header(format!("CASES ({total_cases})")));
            for m in view.matters {
                let title = match &m.court_number {
                    Some(num) => format!("{}  ({num})", m.client_name),
                    None => m.client_name,
                };
                let subtitle = match &m.charge_summary {
                    Some(ch) => format!("{} · {ch}", m.caption),
                    None => m.caption,
                };
                rows.push(PopoverRow::Item {
                    badge: "MATTER".to_owned(),
                    tone: BadgeTone::Neutral,
                    title,
                    subtitle,
                    action: SearchBarAction::OpenMatter(m.matter_id),
                });
            }
            for (cid, name) in view.standalone_cases {
                rows.push(PopoverRow::Item {
                    badge: "CASE".to_owned(),
                    tone: BadgeTone::Neutral,
                    title: name,
                    subtitle: "Standalone evidence case".to_owned(),
                    action: SearchBarAction::OpenEvidenceCase(cid),
                });
            }
        }

        if !view.clients.is_empty() {
            rows.push(PopoverRow::Header(format!(
                "CLIENTS ({})",
                view.clients.len()
            )));
            for c in view.clients {
                rows.push(PopoverRow::Item {
                    badge: "CLIENT".to_owned(),
                    tone: BadgeTone::Neutral,
                    title: c.display_name,
                    subtitle: String::new(),
                    action: SearchBarAction::OpenClient(c.client_id),
                });
            }
        }

        return rows;
    }

    // Typed query results: Cases (Matters + Standalone Cases), Clients, and
    // conservative cross-case People/Entity conflict hints.
    let mut matter_rows = Vec::new();
    let mut client_rows = Vec::new();
    for hit in view.office_hits {
        match hit.kind.as_str() {
            "matter" => {
                let title = match &hit.client {
                    Some(c) => format!("{c} — {}", hit.title),
                    None => hit.title,
                };
                matter_rows.push(PopoverRow::Item {
                    badge: "MATTER".to_owned(),
                    tone: BadgeTone::Ok,
                    title,
                    subtitle: hit.excerpt,
                    action: SearchBarAction::OpenMatter(hit.subject_id),
                });
            }
            "client" => {
                client_rows.push(PopoverRow::Item {
                    badge: "CLIENT".to_owned(),
                    tone: BadgeTone::Neutral,
                    title: hit.title,
                    subtitle: hit.excerpt,
                    action: SearchBarAction::OpenClient(hit.subject_id),
                });
            }
            _ => {}
        }
    }

    let case_count = matter_rows.len() + view.standalone_cases.len();
    if case_count > 0 {
        rows.push(PopoverRow::Header(format!("CASES ({case_count})")));
        rows.extend(matter_rows);
        for (cid, name) in view.standalone_cases {
            rows.push(PopoverRow::Item {
                badge: "CASE".to_owned(),
                tone: BadgeTone::Neutral,
                title: name,
                subtitle: "Standalone evidence case".to_owned(),
                action: SearchBarAction::OpenEvidenceCase(cid),
            });
        }
    }

    if !client_rows.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "CLIENTS ({})",
            client_rows.len()
        )));
        rows.extend(client_rows);
    }

    if !view.conflict_mentions.is_empty() {
        rows.push(PopoverRow::Header(format!(
            "PEOPLE ACROSS CASES / CONFLICT HINTS ({})",
            view.conflict_mentions.len()
        )));
        for hit in view.conflict_mentions {
            let role = if hit.is_client { "client" } else { &hit.kind };
            rows.push(PopoverRow::Item {
                badge: "CONFLICT HINT".to_owned(),
                tone: BadgeTone::Warn,
                title: format!("{} ({role})", hit.display_name),
                subtitle: format!("Mentioned in {}", hit.case_name),
                action: SearchBarAction::OpenCaseWithPersonSearch {
                    case_id: hit.case_id,
                    person_name: hit.display_name,
                },
            });
        }
    }

    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use liminalkit::prelude::MouseButton;

    #[test]
    fn escape_clears_query_closes_popover_and_requests_focus_reset() {
        let mut bar = SearchBar::new();
        let bounds = Rect::new(0, 0, 1280, 820);
        bar.last_field_rect = Rect::new(280, 10, 500, 34);
        bar.open_for_context(None);
        bar.query.set_text("Rivera");
        assert!(bar.is_open());

        let mut input = Input::new();
        input.key(KeyInput::Escape);
        bar.before_frame(&mut input, bounds, Scale::ONE);

        assert!(!bar.is_open(), "Escape must close the popover");
        assert!(bar.query.text().is_empty(), "Escape must clear typed text");
        assert_eq!(
            bar.focus_transition,
            FocusTransition::Dismissed {
                skip_field_once: true
            }
        );
        assert!(
            bar.take_reset_focus(),
            "Escape must request ctx.reset_focus so widget focus does not re-open it"
        );
    }

    #[test]
    fn click_outside_closes_popover_preserves_text_and_requests_focus_reset() {
        let mut bar = SearchBar::new();
        let bounds = Rect::new(0, 0, 1280, 820);
        bar.last_field_rect = Rect::new(280, 10, 500, 34);
        bar.open_for_context(None);
        bar.query.set_text("Rivera");

        // Click well outside both the top-bar field and the dropdown popover.
        let mut input = Input::new();
        input.cursor_moved(50.0, 600.0);
        input.mouse(MouseButton::Left, true);
        input.mouse(MouseButton::Left, false);
        bar.before_frame(&mut input, bounds, Scale::ONE);

        assert!(!bar.is_open(), "Clicking outside must close the popover");
        assert_eq!(
            bar.query.text(),
            "Rivera",
            "Clicking outside must preserve typed text"
        );
        assert_eq!(
            bar.focus_transition,
            FocusTransition::Dismissed {
                skip_field_once: true
            }
        );
        assert!(
            bar.take_reset_focus(),
            "Clicking outside must request ctx.reset_focus so widget focus does not re-open it"
        );
    }
}
