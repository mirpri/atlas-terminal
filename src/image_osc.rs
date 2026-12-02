//! iTerm2 OSC 1337 File= protocol streaming interceptor and image decoder.
//!
//! Intercepts inline image sequences before the bytes reach alacritty_terminal's
//! VTE parser, decodes base64 payload into GPU-ready BGRA `gpui::RenderImage` textures,
//! and passes all other terminal bytes through in exact order.

use std::io::Read;
use std::sync::Arc;
use base64::prelude::*;
use flate2::read::ZlibDecoder;

/// Max base64 payload size capped at 32 MB to prevent memory exhaustion attacks.
pub const MAX_PAYLOAD_BYTES: usize = 32 * 1024 * 1024;

/// Parsed parameters for OSC 1337 File=...
#[derive(Debug, Clone, PartialEq)]
pub struct ImageParams {
    pub name: Option<String>,
    pub size: Option<usize>,
    pub inline: bool,
    pub width: Option<LengthSpec>,
    pub height: Option<LengthSpec>,
    pub preserve_aspect_ratio: bool,
    pub do_not_move_cursor: bool,
}

impl Default for ImageParams {
    fn default() -> Self {
        Self {
            name: None,
            size: None,
            inline: false,
            width: None,
            height: None,
            preserve_aspect_ratio: true,
            do_not_move_cursor: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LengthSpec {
    Auto,
    Cells(usize),
    Pixels(f32),
    Percent(f32),
}

/// An image decoded and ready to be placed on the grid.
#[derive(Clone)]
pub struct DecodedImage {
    pub params: ImageParams,
    pub render_image: Arc<gpui::RenderImage>,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

/// Decoded Kitty image ready for placement.
#[derive(Clone)]
pub struct KittyImageData {
    pub render_image: Arc<gpui::RenderImage>,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

/// Parsed Kitty Graphics Protocol parameters (`\x1b_G...`).
#[derive(Debug, Clone, Default)]
pub struct KittyParams {
    pub action: Option<char>,
    pub quiet: u8,
    pub image_id: u32,
    pub image_number: u32,
    pub placement_id: u32,
    pub format: u32,
    pub medium: char,
    pub compression: Option<char>,
    pub src_width: u32,
    pub src_height: u32,
    pub cols: Option<usize>,
    pub rows: Option<usize>,
    pub x: u32,
    pub y: u32,
    pub more: bool,
    pub delete: char,
    pub do_not_move_cursor: bool,
}

#[derive(Clone)]
pub enum KittyAction {
    Query { id: u32, number: u32, quiet: u8 },
    Transmit { params: KittyParams, image: KittyImageData },
    TransmitAndDisplay { params: KittyParams, image: KittyImageData },
    Put { params: KittyParams },
    Delete { params: KittyParams },
}

/// Chronologically ordered event yielded by the streaming scanner.
#[derive(Clone)]
pub enum OscScannerEvent {
    Bytes(Vec<u8>),
    Image(DecodedImage),
    Kitty(KittyAction),
    CellSizeRequest,
    SideBySideCompensation,
    HudNotification(String),
    CwdChanged(std::path::PathBuf),
    DesktopNotification(String),
    ShellMarker(ShellMarker),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellMarker {
    Prompt,
    RightPrompt,
    PromptEnd,
    CommandStarted,
    CommandFinished(Option<i32>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextOsc {
    Hud,
    Cwd,
    Osc9,
    Shell,
}

const MAX_TEXT_OSC_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScannerState {
    Ground,
    Escape,
    Csi,
    Osc,
    Params,
    Payload,
    PayloadEscape,
    PostImage,
    DropUntilEnd,
    TextPayload(TextOsc),
    TextEscape(TextOsc),
    Apc,
    KittyParams,
    KittyPayload,
    KittyEscape,
}

#[derive(Debug, PartialEq, Eq)]
enum MatchResult {
    Prefix,
    Matched,
    Mismatch,
}

fn check_post_image_sequence(buf: &[u8]) -> MatchResult {
    if buf.is_empty() {
        return MatchResult::Prefix;
    }
    let mut i = 0;
    // Allow up to 4 leading whitespace / newline bytes (\r, \n, space)
    while i < buf.len() && (buf[i] == b'\r' || buf[i] == b'\n' || buf[i] == b' ') {
        if i >= 4 {
            return MatchResult::Mismatch;
        }
        i += 1;
    }
    if i == buf.len() {
        return MatchResult::Prefix;
    }
    // Must start escape sequence with 0x1B
    if buf[i] != 0x1B {
        return MatchResult::Mismatch;
    }
    i += 1;
    if i == buf.len() {
        return MatchResult::Prefix;
    }
    // Must be CSI '['
    if buf[i] != b'[' {
        return MatchResult::Mismatch;
    }
    i += 1;
    if i == buf.len() {
        return MatchResult::Prefix;
    }
    // Must have at least one ASCII digit
    let digit_start = i;
    while i < buf.len() && buf[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return MatchResult::Mismatch;
    }
    if i == buf.len() {
        return MatchResult::Prefix;
    }
    // Final byte must be 'A' (CUU: Cursor Up)
    if buf[i] == b'A' && i == buf.len() - 1 {
        MatchResult::Matched
    } else {
        MatchResult::Mismatch
    }
}

/// Stateful scanner that intercepts `ESC ] 1337 ; File = ... : <base64> (BEL | ESC \)`
/// across arbitrary chunk boundaries, emitting clean bytes and decoded images
/// in exact chronological stream order.
pub struct Osc1337Scanner {
    state: ScannerState,
    header_buf: Vec<u8>,
    params_buf: Vec<u8>,
    payload_buf: Vec<u8>,
    post_image_buf: Vec<u8>,
    kitty_chunk: Option<(KittyParams, Vec<u8>)>,
}

impl Default for Osc1337Scanner {
    fn default() -> Self {
        Self::new()
    }
}

impl Osc1337Scanner {
    pub fn new() -> Self {
        Self {
            state: ScannerState::Ground,
            header_buf: Vec::with_capacity(16),
            params_buf: Vec::with_capacity(256),
            payload_buf: Vec::with_capacity(8192),
            post_image_buf: Vec::with_capacity(32),
            kitty_chunk: None,
        }
    }

    /// Process a chunk of incoming PTY bytes.
    ///
    /// Yields `OscScannerEvent` items in exact chronological order:
    /// - `OscScannerEvent::Bytes`: terminal bytes with OSC 1337 stripped.
    /// - `OscScannerEvent::Image`: decoded inline images right where they occur in the stream.
    pub fn process(&mut self, input: &[u8]) -> Vec<OscScannerEvent> {
        let mut events = Vec::new();
        let mut clean_bytes = Vec::with_capacity(input.len());

        for &byte in input {
            match self.state {
                ScannerState::Ground | ScannerState::Escape | ScannerState::Csi => {
                    self.scan_prefix(byte, &mut clean_bytes, &mut events);
                }
                ScannerState::Osc => {
                    self.header_buf.push(byte);
                    const PREFIX_IMG: &[u8] = b"1337;File=";
                    const TEXT_PREFIXES: &[(&[u8], TextOsc)] = &[
                        (b"1338;hud;", TextOsc::Hud),
                        (b"7;", TextOsc::Cwd),
                        (b"9;", TextOsc::Osc9),
                        (b"133;", TextOsc::Shell),
                    ];
                    let header = self.header_buf.as_slice();
                    let next = if header == PREFIX_IMG {
                        self.params_buf.clear();
                        Some(ScannerState::Params)
                    } else {
                        TEXT_PREFIXES.iter().find_map(|&(prefix, kind)| {
                            (header == prefix).then_some(ScannerState::TextPayload(kind))
                        })
                    };
                    if let Some(next) = next {
                        if !clean_bytes.is_empty() {
                            events.push(OscScannerEvent::Bytes(std::mem::take(&mut clean_bytes)));
                        }
                        self.header_buf.clear();
                        self.payload_buf.clear();
                        self.state = next;
                    } else if !PREFIX_IMG.starts_with(header)
                        && !TEXT_PREFIXES.iter().any(|(prefix, _)| prefix.starts_with(header))
                    {
                        clean_bytes.extend_from_slice(b"\x1b]");
                        clean_bytes.extend_from_slice(&self.header_buf);
                        self.header_buf.clear();
                        self.state = ScannerState::Ground;
                    }
                }
                ScannerState::TextPayload(kind) => match byte {
                    0x07 => self.finish_text_osc(kind, &mut events),
                    0x1B => self.state = ScannerState::TextEscape(kind),
                    0x18 | 0x1A => {
                        self.payload_buf.clear();
                        self.state = ScannerState::Ground;
                    }
                    _ if self.payload_buf.len() <= MAX_TEXT_OSC_BYTES => self.payload_buf.push(byte),
                    _ => {}
                },
                ScannerState::TextEscape(kind) => {
                    if byte == b'\\' {
                        self.finish_text_osc(kind, &mut events);
                    } else {
                        self.payload_buf.clear();
                        self.state = ScannerState::Escape;
                        self.scan_prefix(byte, &mut clean_bytes, &mut events);
                    }
                }
                ScannerState::Params => {
                    if byte == b':' {
                        self.payload_buf.clear();
                        self.state = ScannerState::Payload;
                    } else if byte == 0x07 || byte == 0x1B || self.params_buf.len() >= 4096 {
                        // Premature BEL, ESC, or malformed oversized params header
                        self.state = ScannerState::Ground;
                    } else {
                        self.params_buf.push(byte);
                    }
                }
                ScannerState::Payload => {
                    if byte == 0x07 {
                        // Terminated with BEL
                        if let Some(img) = self.decode_current() {
                            events.push(OscScannerEvent::Image(img));
                            self.post_image_buf.clear();
                            self.state = ScannerState::PostImage;
                        } else {
                            self.state = ScannerState::Ground;
                        }
                    } else if byte == 0x1B {
                        self.state = ScannerState::PayloadEscape;
                    } else if self.payload_buf.len() >= MAX_PAYLOAD_BYTES {
                        // Exceeded cap: drop sequence cleanly
                        self.payload_buf.clear();
                        self.state = ScannerState::DropUntilEnd;
                    } else if !byte.is_ascii_whitespace() {
                        self.payload_buf.push(byte);
                    }
                }
                ScannerState::PayloadEscape => {
                    if byte == b'\\' || byte == 0x07 {
                        // Terminated with ST (`\x1b\\`) or fallback BEL
                        if let Some(img) = self.decode_current() {
                            events.push(OscScannerEvent::Image(img));
                            self.post_image_buf.clear();
                            self.state = ScannerState::PostImage;
                        } else {
                            self.state = ScannerState::Ground;
                        }
                    } else {
                        // Malformed escape sequence in payload
                        self.params_buf.clear();
                        self.payload_buf.clear();
                        self.state = ScannerState::Ground;
                    }
                }
                ScannerState::PostImage => {
                    self.post_image_buf.push(byte);
                    match check_post_image_sequence(&self.post_image_buf) {
                        MatchResult::Matched => {
                            // Fastfetch side-by-side cursor compensation sequence matched (e.g. \n\x1b[20A).
                            // Absorbed completely so cursor stays anchored on the image line.
                            events.push(OscScannerEvent::SideBySideCompensation);
                            self.post_image_buf.clear();
                            self.state = ScannerState::Ground;
                        }
                        MatchResult::Prefix => {
                            if self.post_image_buf.len() > 16 {
                                let buffered = std::mem::take(&mut self.post_image_buf);
                                self.state = ScannerState::Ground;
                                clean_bytes.extend_from_slice(&buffered);
                            }
                        }
                        MatchResult::Mismatch => {
                            let buffered = std::mem::take(&mut self.post_image_buf);
                            self.state = ScannerState::Ground;
                            for byte in buffered {
                                self.scan_prefix(byte, &mut clean_bytes, &mut events);
                            }
                        }
                    }
                }
                ScannerState::Apc => {
                    if byte == b'G' {
                        if !clean_bytes.is_empty() {
                            events.push(OscScannerEvent::Bytes(std::mem::take(&mut clean_bytes)));
                        }
                        self.params_buf.clear();
                        self.payload_buf.clear();
                        self.state = ScannerState::KittyParams;
                    } else {
                        clean_bytes.push(0x1B);
                        clean_bytes.push(b'_');
                        if byte == 0x1B {
                            self.state = ScannerState::Escape;
                        } else {
                            clean_bytes.push(byte);
                            self.state = ScannerState::Ground;
                        }
                    }
                }
                ScannerState::KittyParams => {
                    if byte == b';' {
                        self.payload_buf.clear();
                        self.state = ScannerState::KittyPayload;
                    } else if byte == 0x1B {
                        self.state = ScannerState::KittyEscape;
                    } else if byte == 0x07 {
                        self.finalize_kitty(&mut events);
                        self.state = ScannerState::Ground;
                    } else if self.params_buf.len() >= 4096 {
                        self.params_buf.clear();
                        self.state = ScannerState::Ground;
                    } else {
                        self.params_buf.push(byte);
                    }
                }
                ScannerState::KittyPayload => {
                    if byte == 0x07 {
                        self.finalize_kitty(&mut events);
                        self.state = ScannerState::Ground;
                    } else if byte == 0x1B {
                        self.state = ScannerState::KittyEscape;
                    } else if self.payload_buf.len() >= MAX_PAYLOAD_BYTES {
                        self.params_buf.clear();
                        self.payload_buf.clear();
                        self.kitty_chunk = None;
                        self.state = ScannerState::DropUntilEnd;
                    } else if !byte.is_ascii_whitespace() {
                        self.payload_buf.push(byte);
                    }
                }
                ScannerState::KittyEscape => {
                    if byte == b'\\' {
                        self.finalize_kitty(&mut events);
                        self.state = ScannerState::Ground;
                    } else {
                        self.params_buf.clear();
                        self.payload_buf.clear();
                        self.state = ScannerState::Ground;
                    }
                }
                ScannerState::DropUntilEnd => {
                    if byte == 0x07 {
                        self.state = ScannerState::Ground;
                    } else if byte == 0x1B {
                        self.state = ScannerState::PayloadEscape;
                    }
                }
            }
        }

        if !clean_bytes.is_empty() {
            events.push(OscScannerEvent::Bytes(clean_bytes));
        }

        events
    }

    fn finish_text_osc(&mut self, kind: TextOsc, events: &mut Vec<OscScannerEvent>) {
        let payload = self.payload_buf.as_slice();
        if payload.len() <= MAX_TEXT_OSC_BYTES {
            let event = match kind {
                TextOsc::Hud => Some(OscScannerEvent::HudNotification(String::from_utf8_lossy(payload).into_owned())),
                TextOsc::Cwd => parse_osc_cwd(true, payload).map(OscScannerEvent::CwdChanged),
                TextOsc::Osc9 => parse_osc9(payload),
                TextOsc::Shell => parse_shell_marker(payload).map(OscScannerEvent::ShellMarker),
            };
            events.extend(event);
        }
        self.payload_buf.clear();
        self.state = ScannerState::Ground;
    }

    fn scan_prefix(&mut self, byte: u8, clean: &mut Vec<u8>, events: &mut Vec<OscScannerEvent>) {
        match self.state {
            ScannerState::Ground if byte == 0x1b => self.state = ScannerState::Escape,
            ScannerState::Escape => match byte {
                b']' | b'[' => {
                    self.header_buf.clear();
                    self.state = if byte == b']' { ScannerState::Osc } else { ScannerState::Csi };
                }
                b'_' => self.state = ScannerState::Apc,
                0x1b => clean.push(0x1b),
                _ => {
                    clean.extend_from_slice(&[0x1b, byte]);
                    self.state = ScannerState::Ground;
                }
            },
            ScannerState::Csi => {
                // Alacritty handles the rest of CSI, including other window queries.
                const REQUEST: &[u8] = b"16t";
                let index = self.header_buf.len();
                if byte == REQUEST[index] {
                    self.header_buf.push(byte);
                    if self.header_buf.len() == REQUEST.len() {
                        if !clean.is_empty() {
                            events.push(OscScannerEvent::Bytes(std::mem::take(clean)));
                        }
                        events.push(OscScannerEvent::CellSizeRequest);
                        self.state = ScannerState::Ground;
                    }
                } else {
                    clean.extend_from_slice(b"\x1b[");
                    clean.extend_from_slice(&self.header_buf);
                    self.state = ScannerState::Ground;
                    self.scan_prefix(byte, clean, events);
                }
            }
            _ => clean.push(byte),
        }
    }

    fn decode_current(&mut self) -> Option<DecodedImage> {
        let Ok(params_str) = std::str::from_utf8(&self.params_buf) else {
            self.params_buf.clear();
            self.payload_buf.clear();
            return None;
        };

        let params = parse_params(params_str);
        if !params.inline {
            self.params_buf.clear();
            self.payload_buf.clear();
            return None;
        }

        let mut decoded = None;
        if let Ok(raw_bytes) = BASE64_STANDARD.decode(&self.payload_buf) {
            if let Ok(dynamic_image) = image::load_from_memory(&raw_bytes) {
                let width = dynamic_image.width();
                let height = dynamic_image.height();
                if width > 0 && height > 0 {
                    let mut rgba = dynamic_image.to_rgba8();
                    // GPUI RenderImage expects BGRA format
                    for pixel in rgba.pixels_mut() {
                        pixel.0.swap(0, 2);
                    }
                    let frame = image::Frame::new(rgba);
                    let render_image = Arc::new(gpui::RenderImage::new(vec![frame]));
                    decoded = Some(DecodedImage {
                        params,
                        render_image,
                        pixel_width: width,
                        pixel_height: height,
                    });
                }
            }
        }

        self.params_buf.clear();
        self.payload_buf.clear();
        decoded
    }

    fn finalize_kitty(&mut self, events: &mut Vec<OscScannerEvent>) {
        let params_str = String::from_utf8_lossy(&self.params_buf);
        let mut params = parse_kitty_params(&params_str);
        let mut payload = std::mem::take(&mut self.payload_buf);
        self.params_buf.clear();

        if let Some((first_params, mut acc)) = self.kitty_chunk.take() {
            if acc.len() + payload.len() <= MAX_PAYLOAD_BYTES {
                acc.extend_from_slice(&payload);
            }
            if params.more {
                self.kitty_chunk = Some((first_params, acc));
                return;
            }
            params = first_params;
            payload = acc;
        } else if params.more {
            self.kitty_chunk = Some((params, payload));
            return;
        }

        let action = params.action.unwrap_or('T');
        match action {
            'q' => {
                events.push(OscScannerEvent::Kitty(KittyAction::Query {
                    id: params.image_id,
                    number: params.image_number,
                    quiet: params.quiet,
                }));
            }
            'd' => {
                events.push(OscScannerEvent::Kitty(KittyAction::Delete { params }));
            }
            'p' => {
                events.push(OscScannerEvent::Kitty(KittyAction::Put { params }));
            }
            't' | 'T' => {
                if let Some(image) = decode_kitty_image(&params, &payload) {
                    let ev = if action == 't' {
                        KittyAction::Transmit { params, image }
                    } else {
                        KittyAction::TransmitAndDisplay { params, image }
                    };
                    events.push(OscScannerEvent::Kitty(ev));
                }
            }
            _ => {}
        }
    }
}

fn parse_kitty_params(s: &str) -> KittyParams {
    let mut p = KittyParams {
        format: 32,
        medium: 'd',
        delete: 'a',
        ..Default::default()
    };
    for pair in s.split(',') {
        let pair = pair.trim();
        if pair.is_empty() {
            continue;
        }
        let mut parts = pair.splitn(2, '=');
        let key = parts.next().unwrap_or("").trim();
        let val = parts.next().unwrap_or("").trim();
        match key {
            "a" => p.action = val.chars().next(),
            "q" => p.quiet = val.parse().unwrap_or(0),
            "i" => p.image_id = val.parse().unwrap_or(0),
            "I" => p.image_number = val.parse().unwrap_or(0),
            "p" => p.placement_id = val.parse().unwrap_or(0),
            "f" => p.format = val.parse().unwrap_or(32),
            "t" => p.medium = val.chars().next().unwrap_or('d'),
            "o" => p.compression = val.chars().next(),
            "s" => p.src_width = val.parse().unwrap_or(0),
            "v" => p.src_height = val.parse().unwrap_or(0),
            "c" => p.cols = val.parse().ok(),
            "r" => p.rows = val.parse().ok(),
            "x" => p.x = val.parse().unwrap_or(0),
            "y" => p.y = val.parse().unwrap_or(0),
            "m" => p.more = val == "1",
            "d" => p.delete = val.chars().next().unwrap_or('a'),
            "C" => p.do_not_move_cursor = val == "1",
            _ => {}
        }
    }
    p
}

fn decode_kitty_image(params: &KittyParams, b64_payload: &[u8]) -> Option<KittyImageData> {
    let raw_bytes = match params.medium {
        'd' => BASE64_STANDARD.decode(b64_payload).ok()?,
        'f' | 't' => {
            let path_bytes = BASE64_STANDARD.decode(b64_payload).ok()?;
            let path_str = String::from_utf8(path_bytes).ok()?;
            let data = std::fs::read(&path_str).ok()?;
            if params.medium == 't' {
                let _ = std::fs::remove_file(&path_str);
            }
            data
        }
        _ => return None,
    };

    let bytes = if params.compression == Some('z') {
        let mut decoder = ZlibDecoder::new(&raw_bytes[..]);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).ok()?;
        out
    } else {
        raw_bytes
    };

    match params.format {
        100 => {
            let dyn_img = image::load_from_memory(&bytes).ok()?;
            let width = dyn_img.width();
            let height = dyn_img.height();
            if width == 0 || height == 0 {
                return None;
            }
            let mut rgba = dyn_img.to_rgba8();
            for pixel in rgba.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            let frame = image::Frame::new(rgba);
            Some(KittyImageData {
                render_image: Arc::new(gpui::RenderImage::new(vec![frame])),
                pixel_width: width,
                pixel_height: height,
            })
        }
        32 => {
            let (w, h) = (params.src_width, params.src_height);
            let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
            if w == 0 || h == 0 || bytes.len() < expected {
                return None;
            }
            let mut bgra = bytes[..expected].to_vec();
            for px in bgra.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            let img_buf = image::RgbaImage::from_raw(w, h, bgra)?;
            let frame = image::Frame::new(img_buf);
            Some(KittyImageData {
                render_image: Arc::new(gpui::RenderImage::new(vec![frame])),
                pixel_width: w,
                pixel_height: h,
            })
        }
        24 => {
            let (w, h) = (params.src_width, params.src_height);
            let expected = (w as usize).checked_mul(h as usize)?.checked_mul(3)?;
            if w == 0 || h == 0 || bytes.len() < expected {
                return None;
            }
            let mut bgra = Vec::with_capacity((w as usize) * (h as usize) * 4);
            for px in bytes[..expected].chunks_exact(3) {
                bgra.push(px[2]);
                bgra.push(px[1]);
                bgra.push(px[0]);
                bgra.push(255);
            }
            let img_buf = image::RgbaImage::from_raw(w, h, bgra)?;
            let frame = image::Frame::new(img_buf);
            Some(KittyImageData {
                render_image: Arc::new(gpui::RenderImage::new(vec![frame])),
                pixel_width: w,
                pixel_height: h,
            })
        }
        _ => None,
    }
}

pub fn compute_kitty_grid_size(
    img_pixel_w: u32,
    img_pixel_h: u32,
    cols_req: Option<usize>,
    rows_req: Option<usize>,
    cell_w: f32,
    cell_h: f32,
    grid_cols: usize,
    grid_rows: usize,
) -> (usize, usize) {
    let cell_w = cell_w.max(1.0);
    let cell_h = cell_h.max(1.0);
    let img_w = img_pixel_w.max(1) as f32;
    let img_h = img_pixel_h.max(1) as f32;
    let aspect = img_w / img_h;
    let (c, r) = match (cols_req, rows_req) {
        (Some(c), Some(r)) => (c.max(1), r.max(1)),
        (Some(c), None) => {
            let c = c.max(1);
            let r = ((c as f32 * cell_w) / aspect / cell_h).ceil().max(1.0) as usize;
            (c, r)
        }
        (None, Some(r)) => {
            let r = r.max(1);
            let c = ((r as f32 * cell_h) * aspect / cell_w).ceil().max(1.0) as usize;
            (c, r)
        }
        (None, None) => (
            (img_w / cell_w).ceil().max(1.0) as usize,
            (img_h / cell_h).ceil().max(1.0) as usize,
        ),
    };
    (c.min(grid_cols.max(1)), r.min(grid_rows.max(1)))
}

fn parse_osc9(payload: &[u8]) -> Option<OscScannerEvent> {
    if let Some(cwd) = payload.strip_prefix(b"9;") {
        return parse_osc_cwd(false, cwd).map(OscScannerEvent::CwdChanged);
    }
    let text = String::from_utf8_lossy(payload);
    // OSC 9 also carries numeric ConEmu extensions such as taskbar progress.
    if matches!(text.as_ref(), "5" | "10" | "12")
        || text.split_once(';').is_some_and(|(code, _)| matches!(code.parse::<u8>(), Ok(1..=12)))
    {
        return None;
    }
    let message: String = text.chars().filter(|c| !c.is_control()).collect();
    let message = message.trim();
    (!message.is_empty()).then(|| OscScannerEvent::DesktopNotification(message.to_owned()))
}

fn parse_shell_marker(payload: &[u8]) -> Option<ShellMarker> {
    let mut fields = std::str::from_utf8(payload).ok()?.split(';');
    match fields.next()? {
        "A" => Some(ShellMarker::Prompt),
        "P" if fields.any(|field| field == "k=r") => Some(ShellMarker::RightPrompt),
        "B" => Some(ShellMarker::PromptEnd),
        "C" => Some(ShellMarker::CommandStarted),
        "D" => {
            let exit_code = match fields.next() {
                None | Some("") => None,
                Some(code) => Some(code.parse().ok()?),
            };
            Some(ShellMarker::CommandFinished(exit_code))
        }
        _ => None,
    }
}

fn parse_osc_cwd(is_osc7: bool, payload: &[u8]) -> Option<std::path::PathBuf> {
    let raw = std::str::from_utf8(payload).ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    if !is_osc7 {
        let p = std::path::PathBuf::from(raw);
        return p.is_dir().then_some(p);
    }
    let rest = raw.strip_prefix("file://").unwrap_or(raw);
    let path_part = if rest.starts_with('/') {
        rest
    } else if let Some(idx) = rest.find('/') {
        &rest[idx..]
    } else {
        rest
    };
    let decoded = percent_decode(path_part);
    #[cfg(windows)]
    let normalized = {
        let s = if decoded.starts_with('/') && decoded.as_bytes().get(2) == Some(&b':') {
            &decoded[1..]
        } else {
            &decoded
        };
        s.replace('/', "\\")
    };
    #[cfg(not(windows))]
    let normalized = decoded;
    if normalized.is_empty() {
        return None;
    }
    let p = std::path::PathBuf::from(normalized);
    p.is_dir().then_some(p)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse parameter key=value list from OSC 1337 File=...
pub fn parse_params(params_str: &str) -> ImageParams {
    let mut params = ImageParams::default();

    for pair in params_str.split(';') {
        let pair = pair.trim();
        if pair.is_empty() {
            continue;
        }
        let mut parts = pair.splitn(2, '=');
        let key = parts.next().unwrap_or("").trim();
        let val = parts.next().unwrap_or("").trim();
        match key {
            "inline" => {
                params.inline = val == "1";
            }
            "width" => {
                params.width = parse_length_spec(val);
            }
            "height" => {
                params.height = parse_length_spec(val);
            }
            "preserveAspectRatio" => {
                params.preserve_aspect_ratio = val != "0";
            }
            "doNotMoveCursor" => {
                params.do_not_move_cursor = val == "1" || val.eq_ignore_ascii_case("true");
            }
            "size" => {
                params.size = val.parse().ok();
            }
            "name" => {
                params.name = Some(val.to_string());
            }
            _ => {}
        }
    }

    params
}

fn parse_length_spec(val: &str) -> Option<LengthSpec> {
    let s = val.trim();
    if s.eq_ignore_ascii_case("auto") {
        return Some(LengthSpec::Auto);
    }
    if let Some(num) = s.strip_suffix('%') {
        if let Ok(pct) = num.parse::<f32>() {
            return Some(LengthSpec::Percent(pct));
        }
    }
    if let Some(num) = s.strip_suffix("px") {
        if let Ok(px) = num.parse::<f32>() {
            return Some(LengthSpec::Pixels(px));
        }
    }
    let num_str = s.strip_suffix("cells").unwrap_or(s);
    if let Ok(cells) = num_str.parse::<usize>() {
        return Some(LengthSpec::Cells(cells));
    }
    None
}

/// Compute target (cols, rows) in terminal grid cells given image dimensions,
/// parsed parameters, and current cell metrics.
pub fn compute_image_grid_size(
    img_pixel_w: u32,
    img_pixel_h: u32,
    params: &ImageParams,
    cell_w: f32,
    cell_h: f32,
    grid_cols: usize,
    grid_rows: usize,
) -> (usize, usize) {
    let cell_w = cell_w.max(1.0);
    let cell_h = cell_h.max(1.0);
    let img_w = img_pixel_w.max(1) as f32;
    let img_h = img_pixel_h.max(1) as f32;
    let aspect = img_w / img_h;

    let target_cols = match params.width {
        Some(LengthSpec::Cells(c)) => Some(c as f32),
        Some(LengthSpec::Pixels(p)) => Some((p / cell_w).max(1.0)),
        Some(LengthSpec::Percent(pct)) => {
            Some(((grid_cols as f32 * pct / 100.0).round()).max(1.0))
        }
        Some(LengthSpec::Auto) | None => None,
    };

    let target_rows = match params.height {
        Some(LengthSpec::Cells(r)) => Some(r as f32),
        Some(LengthSpec::Pixels(p)) => Some((p / cell_h).max(1.0)),
        Some(LengthSpec::Percent(pct)) => {
            Some(((grid_rows as f32 * pct / 100.0).round()).max(1.0))
        }
        Some(LengthSpec::Auto) | None => None,
    };

    let (cols, rows) = match (target_cols, target_rows) {
        (Some(c), Some(r)) => {
            // Responsive layout: clamp target cols so side-by-side specs have space on zoom in
            let max_c = (grid_cols as f32 * 0.50).max(10.0).min(grid_cols.saturating_sub(10) as f32).max(1.0);
            let c = c.min(max_c);
            if params.preserve_aspect_ratio {
                let box_pixel_w = c * cell_w;
                let box_pixel_h = r * cell_h;
                let scale = (box_pixel_w / img_w).min(box_pixel_h / img_h);
                let final_pixel_w = img_w * scale;
                let final_pixel_h = img_h * scale;
                (
                    (final_pixel_w / cell_w).round().max(1.0) as usize,
                    (final_pixel_h / cell_h).round().max(1.0) as usize,
                )
            } else {
                (c.round().max(1.0) as usize, r.round().max(1.0) as usize)
            }
        }
        (Some(c), None) => {
            let cols = c.round().max(1.0) as usize;
            let rows = if params.preserve_aspect_ratio {
                let pixel_w = cols as f32 * cell_w;
                let pixel_h = pixel_w / aspect;
                (pixel_h / cell_h).round().max(1.0) as usize
            } else {
                (img_h / cell_h).round().max(1.0) as usize
            };
            (cols, rows)
        }
        (None, Some(r)) => {
            let rows = r.round().max(1.0) as usize;
            let cols = if params.preserve_aspect_ratio {
                let pixel_h = rows as f32 * cell_h;
                let pixel_w = pixel_h * aspect;
                (pixel_w / cell_w).round().max(1.0) as usize
            } else {
                (img_w / cell_w).round().max(1.0) as usize
            };
            (cols, rows)
        }
        (None, None) => {
            // When neither width nor height is specified:
            // Scale large images so they comfortably fit within the visible terminal window
            let max_w = (grid_cols as f32 * cell_w).max(cell_w);
            let max_h = (grid_rows as f32 * cell_h).max(cell_h);
            let scale = if img_w > max_w || img_h > max_h {
                (max_w / img_w).min(max_h / img_h)
            } else {
                1.0
            };
            let final_pixel_w = img_w * scale;
            let final_pixel_h = img_h * scale;
            (
                (final_pixel_w / cell_w).round().max(1.0) as usize,
                (final_pixel_h / cell_h).round().max(1.0) as usize,
            )
        }
    };

    let (clamped_cols, clamped_rows) = if cols > grid_cols && grid_cols > 0 {
        let scale = grid_cols as f32 / cols as f32;
        let c = grid_cols;
        let r = if params.preserve_aspect_ratio {
            ((rows as f32 * scale).round() as usize).max(1)
        } else {
            rows
        };
        (c, r)
    } else {
        (cols.max(1), rows.max(1))
    };

    (clamped_cols, clamped_rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A minimal 1x1 transparent PNG in base64
    const TINY_PNG_B64: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

    #[test]
    fn cell_size_request_preserves_surrounding_sequences_across_reads() {
        let mut scanner = Osc1337Scanner::new();
        let before = scanner.process(b"\x1b[14t\x1b[1");
        assert!(matches!(before.as_slice(), [OscScannerEvent::Bytes(bytes)] if bytes == b"\x1b[14t"));
        assert!(scanner.process(b"6").is_empty());
        let after = scanner.process(b"t\x1b[18t");
        assert!(matches!(after.as_slice(), [OscScannerEvent::CellSizeRequest, OscScannerEvent::Bytes(bytes)] if bytes == b"\x1b[18t"));
    }

    #[test]
    fn cell_size_request_immediately_after_inline_image() {
        let mut scanner = Osc1337Scanner::new();
        let sequence = format!("\x1b]1337;File=inline=1:{TINY_PNG_B64}\x07\x1b[16t");
        let events = scanner.process(sequence.as_bytes());
        assert!(matches!(events.as_slice(), [OscScannerEvent::Image(_), OscScannerEvent::CellSizeRequest]));
    }

    #[test]
    fn test_normal_text_passthrough() {
        let mut scanner = Osc1337Scanner::new();
        let input = b"Hello, World!\r\n\x1b[32mGreen\x1b[0m";
        let events = scanner.process(input);
        assert_eq!(events.len(), 1);
        match &events[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, input),
            _ => panic!("Expected Bytes"),
        }
    }

    #[test]
    fn test_other_osc_passthrough() {
        let mut scanner = Osc1337Scanner::new();
        let input = b"\x1b]0;Tab Title\x07\x1b]1337;CurrentDir=/home\x07";
        let events = scanner.process(input);
        assert_eq!(events.len(), 1);
        match &events[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, input),
            _ => panic!("Expected Bytes"),
        }
    }

    #[test]
    fn test_osc1337_bel_terminator() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("\x1b]1337;File=inline=1;width=10;height=5:{TINY_PNG_B64}\x07");
        let events = scanner.process(seq.as_bytes());
        assert_eq!(events.len(), 1);
        match &events[0] {
            OscScannerEvent::Image(img) => {
                assert_eq!(img.pixel_width, 1);
                assert_eq!(img.pixel_height, 1);
                assert_eq!(img.params.width, Some(LengthSpec::Cells(10)));
                assert_eq!(img.params.height, Some(LengthSpec::Cells(5)));
                assert!(img.params.inline);
            }
            _ => panic!("Expected Image"),
        }
    }

    #[test]
    fn test_osc1337_st_terminator() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("\x1b]1337;File=inline=1;width=20px;preserveAspectRatio=1:{TINY_PNG_B64}\x1b\\");
        let events = scanner.process(seq.as_bytes());
        assert_eq!(events.len(), 1);
        match &events[0] {
            OscScannerEvent::Image(img) => {
                assert_eq!(img.params.width, Some(LengthSpec::Pixels(20.0)));
                assert!(img.params.preserve_aspect_ratio);
            }
            _ => panic!("Expected Image"),
        }
    }

    #[test]
    fn test_split_chunks() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("Before\x1b]1337;File=inline=1:{TINY_PNG_B64}\x07After");
        let bytes = seq.as_bytes();

        let mut all_clean = Vec::new();
        let mut all_images = Vec::new();

        // Feed byte by byte
        for &b in bytes {
            for ev in scanner.process(&[b]) {
                match ev {
                    OscScannerEvent::Bytes(b) => all_clean.extend_from_slice(&b),
                    OscScannerEvent::Image(img) => all_images.push(img),
                    OscScannerEvent::SideBySideCompensation => {}
                    OscScannerEvent::HudNotification(_)
                    | OscScannerEvent::Kitty(_)
                    | OscScannerEvent::CellSizeRequest
                    | OscScannerEvent::CwdChanged(_)
                    | OscScannerEvent::DesktopNotification(_)
                    | OscScannerEvent::ShellMarker(_) => {}
                }
            }
        }

        assert_eq!(all_clean, b"BeforeAfter");
        assert_eq!(all_images.len(), 1);
    }

    #[test]
    fn test_fastfetch_byte_by_byte() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("\x1b[1C\x1b]1337;File=inline=1:{TINY_PNG_B64}\x07\n\x1b[20A\x1b[42CNeweye@PC");
        let bytes = seq.as_bytes();

        let mut all_clean = Vec::new();
        let mut images_count = 0;
        let mut compensation_count = 0;

        for &b in bytes {
            for ev in scanner.process(&[b]) {
                match ev {
                    OscScannerEvent::Bytes(b) => all_clean.extend_from_slice(&b),
                    OscScannerEvent::Image(_) => images_count += 1,
                    OscScannerEvent::SideBySideCompensation => compensation_count += 1,
                    OscScannerEvent::HudNotification(_)
                    | OscScannerEvent::Kitty(_)
                    | OscScannerEvent::CellSizeRequest
                    | OscScannerEvent::CwdChanged(_)
                    | OscScannerEvent::DesktopNotification(_)
                    | OscScannerEvent::ShellMarker(_) => {}
                }
            }
        }

        assert_eq!(images_count, 1);
        assert_eq!(compensation_count, 1);
        assert_eq!(all_clean, b"\x1b[1C\x1b[42CNeweye@PC");
    }

    #[test]
    fn test_stream_event_order() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("\x1b[2J\x1b[3J\x1b[1;1H\x1b]1337;File=inline=1:{TINY_PNG_B64}\x07\x1b[6n");
        let events = scanner.process(seq.as_bytes());
        assert_eq!(events.len(), 3);
        match &events[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[2J\x1b[3J\x1b[1;1H"),
            _ => panic!("Expected Bytes first"),
        }
        match &events[1] {
            OscScannerEvent::Image(_) => {}
            _ => panic!("Expected Image second"),
        }
        match &events[2] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[6n"),
            _ => panic!("Expected Bytes third"),
        }
    }

    #[test]
    fn test_whitespace_in_payload() {
        let mut scanner = Osc1337Scanner::new();
        let multiline_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\r\nYAAAAAYAAjCB0C8AAAAASUVORK5CYII=\n";
        let seq = format!("\x1b]1337;File=inline=1:{multiline_b64}\x07");
        let events = scanner.process(seq.as_bytes());
        assert_eq!(events.len(), 1);
        match &events[0] {
            OscScannerEvent::Image(_) => {}
            _ => panic!("Expected Image"),
        }
    }

    #[test]
    fn test_inline_zero_not_rendered() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("\x1b]1337;File=inline=0:{TINY_PNG_B64}\x07");
        let events = scanner.process(seq.as_bytes());
        assert!(events.is_empty());
    }

    #[test]
    fn test_oversized_payload_does_not_panic() {
        let mut scanner = Osc1337Scanner::new();
        let header = b"\x1b]1337;File=inline=1:";
        let ev1 = scanner.process(header);
        assert!(ev1.is_empty());

        // Feed dummy data > 32 MB
        let big_chunk = vec![b'A'; 1024 * 1024];
        for _ in 0..33 {
            let ev = scanner.process(&big_chunk);
            assert!(ev.is_empty());
        }

        let term = b"\x07Normal Text";
        let ev2 = scanner.process(term);
        assert_eq!(ev2.len(), 1);
        match &ev2[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"Normal Text"),
            _ => panic!("Expected Bytes"),
        }
    }

    #[test]
    fn test_malformed_garbage() {
        let mut scanner = Osc1337Scanner::new();
        let garbage = b"\x1b]1337;File=broken:NOT_BASE64!@#$\x07\x1b[31mDone";
        let events = scanner.process(garbage);
        assert_eq!(events.len(), 1);
        match &events[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[31mDone"),
            _ => panic!("Expected Bytes"),
        }
    }

    #[test]
    fn test_grid_size_calculation() {
        let params = ImageParams {
            inline: true,
            width: Some(LengthSpec::Cells(30)),
            height: None,
            preserve_aspect_ratio: true,
            ..Default::default()
        };
        // 100x50 image, cell 10x20
        let (cols, rows) = compute_image_grid_size(100, 50, &params, 10.0, 20.0, 80, 24);
        assert_eq!(cols, 30);
        // pixel width = 30 * 10 = 300px. Aspect 2:1 -> pixel height = 150px. rows = 150 / 20 = 7.5 -> 8
        assert_eq!(rows, 8);
    }

    #[test]
    fn test_do_not_move_cursor_param() {
        let params = parse_params("inline=1;doNotMoveCursor=1");
        assert!(params.inline);
        assert!(params.do_not_move_cursor);

        let params2 = parse_params("inline=1;doNotMoveCursor=0");
        assert!(params2.inline);
        assert!(!params2.do_not_move_cursor);
    }

    #[test]
    fn test_check_post_image_sequence() {
        assert_eq!(check_post_image_sequence(b"\n\x1b[20A"), MatchResult::Matched);
        assert_eq!(check_post_image_sequence(b"\r\n\x1b[19A"), MatchResult::Matched);
        assert_eq!(check_post_image_sequence(b"\x1b[25A"), MatchResult::Matched);
        assert_eq!(check_post_image_sequence(b"\n\x1b[42C"), MatchResult::Mismatch);
        assert_eq!(check_post_image_sequence(b"Hello"), MatchResult::Mismatch);
        assert_eq!(check_post_image_sequence(b"\n"), MatchResult::Prefix);
        assert_eq!(check_post_image_sequence(b"\n\x1b"), MatchResult::Prefix);
        assert_eq!(check_post_image_sequence(b"\n\x1b["), MatchResult::Prefix);
        assert_eq!(check_post_image_sequence(b"\n\x1b[20"), MatchResult::Prefix);
    }

    #[test]
    fn test_fastfetch_side_by_side_absorption() {
        let mut scanner = Osc1337Scanner::new();
        let seq = format!("\x1b[1C\x1b]1337;File=inline=1:{TINY_PNG_B64}\x07\n\x1b[20A\x1b[42CNeweye@PC");
        let events = scanner.process(seq.as_bytes());
        assert_eq!(events.len(), 4);
        match &events[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[1C"),
            _ => panic!("Expected Bytes for leading padding"),
        }
        match &events[1] {
            OscScannerEvent::Image(_) => {}
            _ => panic!("Expected Image"),
        }
        match &events[2] {
            OscScannerEvent::SideBySideCompensation => {}
            _ => panic!("Expected SideBySideCompensation"),
        }
        match &events[3] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[42CNeweye@PC"),
            _ => panic!("Expected Bytes for specs text"),
        }
    }

    #[test]
    fn test_fastfetch_split_chunks_absorption() {
        let mut scanner = Osc1337Scanner::new();
        let chunk1 = format!("\x1b[1C\x1b]1337;File=inline=1:{TINY_PNG_B64}\x07");
        let chunk2 = b"\n\x1b[20A\x1b[42CNeweye@PC";

        let ev1 = scanner.process(chunk1.as_bytes());
        assert_eq!(ev1.len(), 2);
        match &ev1[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[1C"),
            _ => panic!("Expected Bytes in chunk 1"),
        }
        match &ev1[1] {
            OscScannerEvent::Image(_) => {}
            _ => panic!("Expected Image in chunk 1"),
        }

        let ev2 = scanner.process(chunk2);
        assert_eq!(ev2.len(), 2);
        match &ev2[0] {
            OscScannerEvent::SideBySideCompensation => {}
            _ => panic!("Expected SideBySideCompensation in chunk 2"),
        }
        match &ev2[1] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"\x1b[42CNeweye@PC"),
            _ => panic!("Expected specs in chunk 2"),
        }
    }

    #[test]
    fn right_prompt_markers_preserve_paint_order_across_reads() {
        let input = b"left\x1b]133;P;k=r\x1b\\right\x1b]133;B\x07input";
        for split in 0..=input.len() {
            let mut scanner = Osc1337Scanner::new();
            let events = scanner.process(&input[..split]).into_iter()
                .chain(scanner.process(&input[split..]));
            let mut painted = [Vec::new(), Vec::new(), Vec::new()];
            let mut markers = Vec::new();
            for event in events {
                match event {
                    OscScannerEvent::Bytes(bytes) => painted[markers.len()].extend(bytes),
                    OscScannerEvent::ShellMarker(marker) => markers.push(marker),
                    _ => panic!("unexpected terminal event"),
                }
            }
            assert_eq!(markers, [ShellMarker::RightPrompt, ShellMarker::PromptEnd]);
            assert_eq!(painted, [b"left".to_vec(), b"right".to_vec(), b"input".to_vec()]);
        }
    }

    #[test]
    fn notification_signals_survive_pty_read_boundaries() {
        let input = b"before\x1b]133;C\x07\x1b]9;Turn complete\x1b\\\x1b]133;D;7\x07\x07after";
        for split in 0..=input.len() {
            let mut scanner = Osc1337Scanner::new();
            let events = scanner.process(&input[..split]).into_iter()
                .chain(scanner.process(&input[split..]));
            let mut markers = Vec::new();
            let mut alerts = Vec::new();
            let mut bytes = Vec::new();
            for event in events {
                match event {
                    OscScannerEvent::Bytes(data) => bytes.extend(data),
                    OscScannerEvent::ShellMarker(marker) => markers.push(marker),
                    OscScannerEvent::DesktopNotification(message) => alerts.push(message),
                    _ => panic!("unexpected terminal event"),
                }
            }
            assert_eq!(bytes, b"before\x07after", "split at byte {split}");
            assert_eq!(markers, [ShellMarker::CommandStarted, ShellMarker::CommandFinished(Some(7))]);
            assert_eq!(alerts, ["Turn complete"]);
        }
    }

    #[test]
    fn osc9_progress_and_working_directory_do_not_notify() {
        let cwd = std::env::current_dir().unwrap();
        let input = format!("\x1b]9;4;1;72\x07\x1b]9;9;{}\x1b\\", cwd.display());
        let events = Osc1337Scanner::new().process(input.as_bytes());
        assert!(matches!(events.as_slice(), [OscScannerEvent::CwdChanged(path)] if path == &cwd));
    }

    #[test]
    fn test_osc1338_hud_notification() {
        let mut scanner = Osc1337Scanner::new();
        let seq = b"prompt>\x1b]1338;hud;{\"action\":\"notify\",\"title\":\"Atlas\",\"message\":\"Hello!\"}\x07more text";
        let events = scanner.process(seq);
        assert_eq!(events.len(), 3);
        match &events[0] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"prompt>"),
            _ => panic!("Expected Bytes"),
        }
        match &events[1] {
            OscScannerEvent::HudNotification(json) => {
                assert!(json.contains("Hello!"));
            }
            _ => panic!("Expected HudNotification"),
        }
        match &events[2] {
            OscScannerEvent::Bytes(b) => assert_eq!(b, b"more text"),
            _ => panic!("Expected Bytes"),
        }
    }
}
