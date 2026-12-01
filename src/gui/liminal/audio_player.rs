//! Embedded pure-Rust audio player (`rodio` + Symphonia) with exact
//! millisecond seeking for 911 calls, jail calls, and recorded interviews.
//!
//! Lazily initializes the audio output stream on first playback so startup
//! touches no audio device and headless machines never fail. Supports
//! Play/Pause, Stop, interactive scrubbing, `-5s` / `+5s` jumps, and bounded
//! segment playback (`[start_ms..end_ms]`) synced to any transcript passage.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::theme::DesktopLabels as _;
use liminalkit::prelude::*;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};

/// Embedded audio playback deck owned by the screen.
pub struct EmbeddedAudioPlayer {
    stream: Option<MixerDeviceSink>,
    sink: Option<Player>,
    path: Option<PathBuf>,
    duration_ms: Option<u64>,
    position_ms: u64,
    segment_start_ms: u64,
    segment_end_ms: Option<u64>,
    playing: bool,
    stop_at_segment_end: bool,
    last_tick: Option<Instant>,
    error: Option<String>,
}

/// Action requested by the audio deck during a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPlayerAction {
    /// No external action needed.
    None,
    /// Open the original audio file in the system's external player.
    OpenExternal,
}

impl EmbeddedAudioPlayer {
    /// Creates an idle audio player without opening an OS audio stream yet.
    pub fn new() -> Self {
        Self {
            stream: None,
            sink: None,
            path: None,
            duration_ms: None,
            position_ms: 0,
            segment_start_ms: 0,
            segment_end_ms: None,
            playing: false,
            stop_at_segment_end: false,
            last_tick: None,
            error: None,
        }
    }

    /// Loads an audio file and highlights `[start_ms..end_ms]` without
    /// auto-playing until the defender presses Play or Play Segment.
    pub fn select(&mut self, path: &Path, start_ms: u64, end_ms: Option<u64>) {
        let same_file = self.path.as_deref() == Some(path);
        if !same_file {
            self.stop();
            self.path = Some(path.to_path_buf());
            self.duration_ms = probe_duration_ms(path);
        }
        self.segment_start_ms = start_ms;
        self.segment_end_ms = end_ms.filter(|end| *end > start_ms);
        if !self.playing {
            self.position_ms = start_ms;
        }
        self.error = None;
    }

    /// Clears the loaded file and stops playback.
    pub fn clear(&mut self) {
        self.stop();
        self.path = None;
        self.duration_ms = None;
        self.segment_start_ms = 0;
        self.segment_end_ms = None;
        self.error = None;
    }

    /// Currently loaded audio path, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Whether audio is actively playing (used to request periodic scrub ticks).
    pub const fn is_playing(&self) -> bool {
        self.playing
    }

    /// Stops playback and resets playhead to the active segment start.
    pub fn stop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        self.playing = false;
        self.stop_at_segment_end = false;
        self.last_tick = None;
        self.position_ms = self.segment_start_ms;
    }

    /// Starts or resumes playback from `start_ms`. When `bounded` is true,
    /// pauses automatically at `segment_end_ms`.
    pub fn play_from(&mut self, start_ms: u64, bounded: bool) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.stream.is_none() {
            match DeviceSinkBuilder::open_default_sink() {
                Ok(stream) => self.stream = Some(stream),
                Err(error) => {
                    self.error = Some(format!("Audio device unavailable: {error}"));
                    return;
                }
            }
        }
        let Some(stream) = self.stream.as_ref() else {
            return;
        };
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) => {
                self.error = Some(format!("Could not open audio file: {error}"));
                return;
            }
        };
        let byte_len = file.metadata().map_or(0, |meta| meta.len());
        let decoder = match Decoder::builder()
            .with_data(BufReader::new(file))
            .with_byte_len(byte_len)
            .with_seekable(true)
            .build()
        {
            Ok(decoder) => decoder,
            Err(error) => {
                self.error = Some(format!("Unsupported audio format: {error}"));
                return;
            }
        };
        if self.duration_ms.is_none() {
            self.duration_ms = decoder
                .total_duration()
                .map(|dur| u64::try_from(dur.as_millis()).unwrap_or(u64::MAX));
        }

        if let Some(previous) = self.sink.take() {
            previous.stop();
        }
        let sink = Player::connect_new(stream.mixer());
        sink.append(decoder);
        if start_ms > 0
            && let Err(error) = sink.try_seek(Duration::from_millis(start_ms))
        {
            self.error = Some(format!("Seek to {} failed: {error}", format_ms(start_ms)));
        } else {
            self.error = None;
        }
        sink.play();
        self.sink = Some(sink);
        self.position_ms = start_ms;
        self.playing = true;
        self.stop_at_segment_end = bounded;
        self.last_tick = Some(Instant::now());
    }

    /// Toggles pause/resume on the active sink, or begins playback from the
    /// current position when idle.
    pub fn toggle_play_pause(&mut self) {
        if let Some(sink) = self.sink.as_ref() {
            if self.playing {
                sink.pause();
                self.advance_clock();
                self.playing = false;
                self.last_tick = None;
            } else {
                sink.play();
                self.playing = true;
                self.last_tick = Some(Instant::now());
            }
        } else {
            self.play_from(self.position_ms, false);
        }
    }

    /// Seeks to `target_ms` (reopening cleanly if the sink finished).
    pub fn seek_ms(&mut self, target_ms: u64) {
        let clamped = match self.duration_ms {
            Some(total) => target_ms.min(total),
            None => target_ms,
        };
        if let Some(sink) = self.sink.as_ref()
            && sink.try_seek(Duration::from_millis(clamped)).is_ok()
        {
            self.position_ms = clamped;
            self.last_tick = self.playing.then(Instant::now);
            return;
        }
        let was_playing = self.playing;
        self.position_ms = clamped;
        if was_playing {
            self.play_from(clamped, self.stop_at_segment_end);
        }
    }

    fn advance_clock(&mut self) {
        if !self.playing {
            return;
        }
        if let Some(prev) = self.last_tick {
            let delta = u64::try_from(prev.elapsed().as_millis()).unwrap_or(0);
            self.position_ms = self.position_ms.saturating_add(delta);
            self.last_tick = Some(Instant::now());
        }
        if self.stop_at_segment_end
            && let Some(end_ms) = self.segment_end_ms
            && self.position_ms >= end_ms
        {
            if let Some(sink) = self.sink.as_ref() {
                sink.pause();
            }
            self.position_ms = end_ms;
            self.playing = false;
            self.last_tick = None;
            return;
        }
        if self.sink.as_ref().is_some_and(Player::empty) {
            self.playing = false;
            self.last_tick = None;
            if let Some(total) = self.duration_ms {
                self.position_ms = total;
            }
        }
    }

    /// Draws the compact audio player deck inside `area`.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect) -> AudioPlayerAction {
        self.advance_clock();
        let panel = ui.flat_panel(area, ui.theme.panel, ui.theme.panel_edge, true);
        let gap = ui.px(8);
        let rows = vstack(
            panel,
            gap,
            &[
                Length::Px(ui.px(22)),
                Length::Px(ui.px(24)),
                Length::Px(ui.px(30)),
                Length::FILL,
            ],
        );

        let file_name = self
            .path
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("No audio selected");
        let total_label = self
            .duration_ms
            .map_or_else(|| "--:--".to_owned(), format_ms);
        let header = format!(
            "{file_name}  |  {} / {}",
            format_ms(self.position_ms),
            total_label
        );
        ui.desktop_label(rows[0], &header, ui.theme.text, Align::Left);

        // Interactive scrub bar with highlighted transcript segment interval.
        let track = rows[1].inset(ui.px(3));
        ui.painter.fill_rounded_rect(track, ui.px(3), 0xe2e4e8);
        let total = self
            .duration_ms
            .unwrap_or_else(|| {
                self.segment_end_ms
                    .unwrap_or(60_000)
                    .max(self.position_ms + 1)
            })
            .max(1);
        if let Some(end_ms) = self.segment_end_ms {
            let sx = track.x
                + ((self.segment_start_ms as f64 / total as f64) * f64::from(track.w)) as i32;
            let ex =
                track.x + ((end_ms.min(total) as f64 / total as f64) * f64::from(track.w)) as i32;
            let seg_rect = Rect::new(sx, track.y, (ex - sx).max(ui.px(4)), track.h);
            ui.painter.fill_rect(seg_rect, 0xfde68a);
        }
        let frac = (self.position_ms as f64 / total as f64).clamp(0.0, 1.0);
        let fill_w = (frac * f64::from(track.w)).round() as i32;
        if fill_w > 0 {
            ui.painter.fill_rect(
                Rect::new(track.x, track.y, fill_w, track.h),
                super::theme::palette::ACCENT,
            );
        }
        if ui.input.take_click(track)
            && let Some((cx, _)) = ui.input.cursor()
        {
            let click_frac = (f64::from(cx - track.x) / f64::from(track.w.max(1))).clamp(0.0, 1.0);
            let target_ms = (click_frac * total as f64).round() as u64;
            self.seek_ms(target_ms);
        }

        // Transport controls
        let mut action = AudioPlayerAction::None;
        let controls = hstack(
            rows[2],
            ui.px(6),
            &[
                Length::Px(ui.px(108)),
                Length::Px(ui.px(74)),
                Length::Px(ui.px(56)),
                Length::Px(ui.px(44)),
                Length::Px(ui.px(44)),
                Length::FILL,
                Length::Px(ui.px(88)),
            ],
        );
        if ui.button(controls[0], "Play Segment") {
            self.play_from(self.segment_start_ms, self.segment_end_ms.is_some());
        }
        let play_label = if self.playing { "Pause" } else { "Play" };
        if ui.button(controls[1], play_label) {
            self.toggle_play_pause();
        }
        if ui.button(controls[2], "Stop") {
            self.stop();
        }
        if ui.button(controls[3], "-5s") {
            self.seek_ms(self.position_ms.saturating_sub(5_000));
        }
        if ui.button(controls[4], "+5s") {
            self.seek_ms(self.position_ms.saturating_add(5_000));
        }
        let seg_caption = match self.segment_end_ms {
            Some(end) => format!(
                "Segment {} - {}",
                format_ms(self.segment_start_ms),
                format_ms(end)
            ),
            None => format!("At {}", format_ms(self.segment_start_ms)),
        };
        ui.desktop_label(controls[5], &seg_caption, ui.theme.text_dim, Align::Centre);
        if ui.button(controls[6], "External") && self.path.is_some() {
            action = AudioPlayerAction::OpenExternal;
        }

        if let Some(error) = &self.error {
            ui.desktop_label(rows[3], error, 0x991b1b, Align::Left);
        }
        action
    }
}

impl Default for EmbeddedAudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

fn probe_duration_ms(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let byte_len = file.metadata().ok()?.len();
    let decoder = Decoder::builder()
        .with_data(BufReader::new(file))
        .with_byte_len(byte_len)
        .with_seekable(true)
        .build()
        .ok()?;
    decoder
        .total_duration()
        .map(|dur| u64::try_from(dur.as_millis()).unwrap_or(u64::MAX))
}

/// Formats milliseconds as `MM:SS` or `H:MM:SS`.
pub fn format_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}
