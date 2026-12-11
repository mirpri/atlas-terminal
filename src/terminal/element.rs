//! Terminal element: custom GPUI Element that walks the alacritty grid and
//! paints cell backgrounds, selection quads, text runs, procedural glyphs,
//! cursor, and the auto-hiding scrollbar on the GPU canvas.

use std::cell::RefCell;
use std::rc::Rc;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    App, Bounds, ContentMask, Corners, Element, ElementId, Font, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, LineLayout, PathBuilder, Pixels, Rgba, SharedString, StrikethroughStyle,
    Style, TextRun, UnderlineStyle, Window, fill, point, px, relative, rgba,
};

use crate::session::Session;
use crate::theme::Theme;
use crate::ui::fonts::icon_font;
use super::procedural::{CharClass, char_class, ProceduralDraw, render_procedural};

pub struct TerminalElement {
    pub session: Rc<RefCell<Session>>,
    pub theme: Theme,
    pub active_bg: Rgba,
    pub font: Font,
    pub font_size: f32,
    pub line_height: f32,
    pub cursor_on: bool,
    pub cursor_override: Option<CursorShape>,
    pub cursor_motion: crate::workspace::CursorMotionState,
    pub cursor_alpha: f32,
    pub scroll_fraction: f32,
    pub scrollbar_opacity: f32,
    pub scrollbar_dragging: bool,
    pub scrollbar_highlight: f32,
    pub scrollbar_mode: String,
    pub hovered_link: Option<crate::url::DetectedUrl>,
    pub search_matches: Vec<(alacritty_terminal::index::Point, alacritty_terminal::index::Point)>,
    pub active_search_match: Option<usize>,
    pub ghost_text: Option<String>,
    pub ime_marked_text: Option<String>,
    pub ascii_ink: crate::terminal::AsciiInkSnapshot,
    pub input_handler_target: Option<(gpui::FocusHandle, gpui::Entity<crate::view::AtlasView>)>,
}

#[derive(Clone, Copy, PartialEq)]
struct CellStyle {
    fg: Rgba,
    bg: Rgba,
    bold: bool,
    italic: bool,
    underline: bool,
    undercurl: bool,
    is_link: bool,
    underline_color: Option<Rgba>,
    strike: bool,
    class: CharClass,
}

struct Run {
    bytes: usize,
    cells: usize,
    source_cells: usize,
    style: CellStyle,
    ends_wide: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellStart {
    byte: usize,
    column: usize,
}

#[derive(Default)]
struct Row {
    text: String,
    cell_starts: Vec<CellStart>,
    runs: Vec<Run>,
    pending_wide_spacer: bool,
    has_letter_motion: bool,
}

impl Row {
    fn extend_wide_cell(&mut self) -> bool {
        if !std::mem::take(&mut self.pending_wide_spacer) {
            return false;
        }
        self.runs.last_mut().expect("completing a wide cell").cells += 1;
        true
    }

    fn push_cell(
        &mut self,
        column: usize,
        ch: char,
        zerowidth: &[char],
        is_wide: bool,
        style: CellStyle,
    ) {
        let start = self.text.len();
        let joins_previous = self.text.ends_with('\u{200d}');
        self.cell_starts.push(CellStart { byte: start, column });
        self.pending_wide_spacer = is_wide;
        self.text.push(ch);
        self.text.extend(zerowidth.iter().copied());
        let bytes = self.text.len() - start;

        // Keep ordinary wide cells independent. A joiner can carry a shaped
        // group across cells, so shape those cells together when styles match.
        if !self.has_letter_motion
            && !matches!(style.class, CharClass::Icon | CharClass::Block)
            && let Some(run) = self.runs.last_mut()
            && run.style == style
            && ((!is_wide && !run.ends_wide) || joins_previous)
        {
            run.bytes += bytes;
            run.cells += 1;
            run.source_cells += 1;
            run.ends_wide = is_wide;
        } else {
            self.runs.push(Run {
                bytes,
                cells: 1,
                source_cells: 1,
                style,
                ends_wide: is_wide,
            });
        }
    }
}

pub struct GridLayout {
    cell_width: f32,
    cell_height: f32,
    cols: usize,
    rows: usize,
    pad_x: f32,
    pad_y: f32,
    avail_w: f32,
    avail_h: f32,
    baseline_from_center: Pixels,
}

fn baseline_from_center(line: &LineLayout) -> Pixels {
    // GPUI adds (line height + ascent - descent) / 2 to the paint origin.
    (line.ascent - line.descent) / 2.0
}

fn align_text_baseline(row_top: f32, grid_baseline: Pixels, line: &LineLayout) -> Pixels {
    px(row_top) + (grid_baseline - baseline_from_center(line))
}

#[derive(Clone, Copy)]
struct GlyphCluster {
    origin: Pixels,
    columns: usize,
    shift: Pixels,
}

/// Reuses scratch space for the row's shaped runs.
#[derive(Default)]
struct GridAlignment {
    clusters: Vec<Option<GlyphCluster>>,
    visual_order: Vec<usize>,
}

impl GridAlignment {
    fn place_clusters(
        &mut self,
        cells: &[CellStart],
        end_column: usize,
        cell_width: Pixels,
        font_size: Pixels,
        glyphs: impl Iterator<Item = (usize, Pixels)>,
    ) {
        self.clusters.clear();
        self.clusters.resize(cells.len(), None);
        self.visual_order.clear();
        let Some(start) = cells.first() else {
            return;
        };
        let mut cell = 0;
        for (index, origin) in glyphs {
            cell = source_cell(cells, start.byte + index, cell);
            if self.clusters[cell].is_none() {
                self.clusters[cell] = Some(GlyphCluster {
                    origin,
                    columns: 0,
                    shift: px(0.0),
                });
                self.visual_order.push(cell);
            }
        }

        // A ligature may claim several cells, and several glyphs may share one
        // cell. Derive the span from adjacent source clusters before placing
        // them in the visual order returned by the text shaper.
        let mut next = end_column;
        for (cell, cluster) in self.clusters.iter_mut().enumerate().rev() {
            if let Some(cluster) = cluster {
                cluster.columns = next - cells[cell].column;
                next = cells[cell].column;
            }
        }
        let mut column = self.visual_order
            .first()
            .filter(|&&cell| cells[cell].column == next)
            .map_or(0, |_| next - start.column);
        for &cell in &self.visual_order {
            if let Some(cluster) = &mut self.clusters[cell] {
                let next_column = cells.get(cell + 1).map_or(end_column, |next| next.column);
                // Wide glyphs occupy a stable em-wide region regardless of the selected face.
                let inset = if next_column - cells[cell].column == 2 {
                    ((cell_width * cluster.columns - font_size) / 2.0).max(px(0.0))
                } else {
                    px(0.0)
                };
                cluster.shift = cell_width * column + inset - cluster.origin;
                column += cluster.columns;
            }
        }
    }

    fn fit(
        &mut self,
        line: &LineLayout,
        cells: &[CellStart],
        end_column: usize,
        cell_width: Pixels,
    ) -> Option<LineLayout> {
        let start = cells.first()?;
        let width = cell_width * (end_column - start.column);
        let glyphs = line.runs.iter().flat_map(|run| &run.glyphs);
        self.place_clusters(
            cells,
            end_column,
            cell_width,
            line.font_size,
            glyphs.map(|glyph| (glyph.index, glyph.position.x)),
        );

        let tolerance = px(0.01);
        if (line.width - width).abs() <= tolerance
            && self.clusters.iter().flatten().all(|cluster| cluster.shift.abs() <= tolerance)
        {
            return None;
        }

        let mut runs = line.runs.clone();
        let mut cell = 0;
        for glyph in runs.iter_mut().flat_map(|run| &mut run.glyphs) {
            cell = source_cell(cells, start.byte + glyph.index, cell);
            if let Some(cluster) = self.clusters[cell] {
                glyph.position.x += cluster.shift;
            }
        }
        Some(LineLayout {
            width,
            font_size: line.font_size,
            ascent: line.ascent,
            descent: line.descent,
            runs,
            len: line.len,
        })
    }
}

fn source_cell(starts: &[CellStart], index: usize, mut cell: usize) -> usize {
    if starts[cell].byte > index {
        return starts.partition_point(|start| start.byte <= index).saturating_sub(1);
    }
    while starts.get(cell + 1).is_some_and(|next| next.byte <= index) {
        cell += 1;
    }
    cell
}


#[cfg(test)]
mod tests {
    use super::*;

    fn cell_starts<const N: usize>(bytes: [usize; N]) -> [CellStart; N] {
        std::array::from_fn(|column| CellStart { byte: bytes[column], column })
    }

    #[test]
    fn fallback_text_uses_the_grid_font_baseline() {
        let grid = LineLayout {
            ascent: px(12.0),
            descent: px(4.0),
            ..Default::default()
        };
        let fallback = LineLayout {
            ascent: px(15.0),
            descent: px(5.0),
            ..Default::default()
        };
        let height = px(20.0);
        let baseline = |row_top: Pixels, line: &LineLayout| {
            row_top + (height - line.ascent - line.descent) / 2.0 + line.ascent
        };

        let grid_baseline = baseline_from_center(&grid);
        let grid_y = align_text_baseline(40.0, grid_baseline, &grid);
        let fallback_y = align_text_baseline(40.0, grid_baseline, &fallback);
        assert_eq!(grid_y, px(40.0));
        assert_eq!(baseline(fallback_y, &fallback), baseline(grid_y, &grid));
    }

    #[test]
    fn cell_spacing_keeps_combining_marks_and_ligatures_together() {
        // A combining mark has its own byte index but shares a cell with A.
        // The two glyphs at byte 4 are part of a ligature spanning columns 2 and 3.
        let mut grid = GridAlignment::default();
        let cells = cell_starts([10, 13, 14, 15, 16]);
        let glyphs = [(0, 0.0), (1, 3.0), (3, 10.0), (4, 20.0), (4, 26.0), (6, 40.0)];
        grid.place_clusters(&cells, 5, px(8.0), px(13.0), glyphs.into_iter().map(|(i, x)| (i, px(x))));
        let glyph_x = glyphs.map(|(i, x)| {
            px(x) + grid.clusters[source_cell(&cells, cells[0].byte + i, 0)].unwrap().shift
        });
        assert_eq!(glyph_x, [0.0, 3.0, 8.0, 16.0, 22.0, 32.0].map(px));
    }

    #[test]
    fn right_to_left_clusters_keep_visual_order_and_source_widths() {
        // The rightmost source cluster is drawn first and owns two cells.
        let mut grid = GridAlignment::default();
        let cells = cell_starts([0, 2, 4, 6]);
        let glyphs = [(4, 0.0), (4, 4.0), (2, 13.0), (0, 24.0)];
        grid.place_clusters(&cells, 4, px(8.0), px(13.0), glyphs.into_iter().map(|(i, x)| (i, px(x))));
        let glyph_x = glyphs.map(|(i, x)| px(x) + grid.clusters[source_cell(&cells, i, 0)].unwrap().shift);
        assert_eq!(glyph_x, [0.0, 4.0, 16.0, 24.0].map(px));
    }

    #[test]
    fn wide_glyph_inset_keeps_marks_with_the_base_glyph() {
        let mut grid = GridAlignment::default();
        grid.place_clusters(&cell_starts([7]), 2, px(8.0), px(13.0), [(0, px(0.0)), (3, px(6.0))].into_iter());
        assert_eq!(grid.clusters[0].unwrap().shift, px(1.5));
        assert_eq!(grid.clusters[0].unwrap().columns, 2);
    }

    #[test]
    fn wide_cells_keep_their_marks_and_leave_following_text_on_the_grid() {
        let text = CellStyle {
            fg: rgba(0xffffffff),
            bg: rgba(0x000000ff),
            bold: false,
            italic: false,
            underline: false,
            undercurl: false,
            is_link: false,
            underline_color: None,
            strike: false,
            class: CharClass::Text,
        };
        let wide = CellStyle {
            class: CharClass::Other,
            ..text
        };
        let mut row = Row::default();
        assert!(!row.extend_wide_cell());
        row.push_cell(0, 'A', &[], false, text);
        assert!(!row.extend_wide_cell());
        row.push_cell(1, '中', &['\u{fe00}'], true, wide);
        assert!(row.extend_wide_cell());
        assert!(!row.extend_wide_cell());
        row.push_cell(3, '文', &[], true, wide);
        assert!(row.extend_wide_cell());
        row.push_cell(5, '-', &[], false, text);
        row.push_cell(6, '>', &[], false, text);

        let mut byte = 0;
        let mut col = 0;
        let runs: Vec<_> = row
            .runs
            .iter()
            .map(|run| {
                let start_col = col;
                let start_byte = byte;
                byte += run.bytes;
                col += run.cells;
                (start_col, run.cells, &row.text[start_byte..byte])
            })
            .collect();
        assert_eq!(
            runs,
            [(0, 1, "A"), (1, 2, "中\u{fe00}"), (3, 2, "文"), (5, 2, "->")]
        );
        let starts: Vec<_> = row.cell_starts.iter().map(|cell| (cell.byte, cell.column)).collect();
        assert_eq!(starts, [(0, 0), (1, 1), (7, 3), (10, 5), (11, 6)]);

        use alacritty_terminal::{
            Term, event::VoidListener, term::Config, vte::ansi::Processor,
        };
        let mut term = Term::new(
            Config::default(),
            &crate::session::TermSize { cols: 20, rows: 4 },
            VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "👩\u{200d}💻".as_bytes());
        let content = term.renderable_content();
        let end_column = content.cursor.point.column.0;
        let mut joined = Row::default();
        for indexed in content.display_iter.take_while(|cell| cell.point.column.0 < end_column) {
            let cell = indexed.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) && joined.extend_wide_cell() {
                continue;
            }
            joined.push_cell(
                indexed.point.column.0,
                cell.c,
                cell.zerowidth().unwrap_or_default(),
                cell.flags.contains(Flags::WIDE_CHAR),
                wide,
            );
        }
        assert_eq!(joined.text, "👩\u{200d}💻");
        assert_eq!(joined.runs.len(), 1);
        assert_eq!(joined.runs[0].source_cells, 2);
        assert_eq!(joined.runs[0].cells, end_column);

        let mut grid = GridAlignment::default();
        grid.place_clusters(
            &joined.cell_starts, end_column, px(8.0), px(13.0), [(0, px(0.0))].into_iter(),
        );
        assert_eq!(grid.clusters[0].unwrap().columns, end_column);
    }
}

impl TerminalElement {
    pub const PAD_X: f32 = 0.0;
    pub const PAD_Y: f32 = 0.0;
}

impl IntoElement for TerminalElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = GridLayout;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        style.flex_grow = 1.0;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let text_system = window.text_system();
        let font_size = px(self.font_size);
        let test_run = TextRun {
            len: 10,
            font: self.font.clone(),
            color: rgba(0xFFFFFFFF).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let test_line = text_system.layout_line("0123456789", font_size, &[test_run], None);
        let measured_advance = f32::from(test_line.width) / 10.0;
        let cell_width = if measured_advance > 2.0 {
            measured_advance
        } else {
            text_system
                .em_advance(text_system.resolve_font(&self.font), font_size)
                .map(f32::from)
                .unwrap_or(7.8)
                .max(1.0)
        };
        let cell_height = (f32::from(font_size) * self.line_height).round().max(1.0);

        let is_tui = self.session.borrow().term.mode().contains(TermMode::ALT_SCREEN);
        let (pad_x, pad_y) = if is_tui {
            (0.0, 0.0)
        } else {
            (Self::PAD_X, Self::PAD_Y)
        };

        let avail_w = (f32::from(bounds.size.width) - pad_x * 2.0).max(cell_width);
        let avail_h = (f32::from(bounds.size.height) - pad_y * 2.0).max(cell_height);
        let (cols, rows, resize_retry) = {
            let mut session = self.session.borrow_mut();
            let cols = (avail_w / cell_width).floor().max(1.0) as usize;
            let rows = (avail_h / cell_height).floor().max(1.0) as usize;
            let resize_retry = session.resize(cols, rows, cell_width, cell_height);
            (session.cols, session.rows, resize_retry)
        };
        if let Some(deadline) = resize_retry {
            window
                .spawn(cx, async move |cx| {
                    smol::Timer::at(deadline).await;
                    let _ = cx.update(|window, _| window.refresh());
                })
                .detach();
        }
        GridLayout {
            cell_width,
            cell_height,
            cols,
            rows,
            pad_x,
            pad_y,
            avail_w,
            avail_h,
            baseline_from_center: baseline_from_center(&test_line),
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((ref focus, ref entity)) = self.input_handler_target {
            window.handle_input(
                focus,
                gpui::ElementInputHandler::new(bounds, entity.clone()),
                cx,
            );
        }
        let theme = self.theme.clone();
        // OSC overrides (OSC 4 palette writes, OSC 10/11/12 dynamic colors)
        // live in the terminal, not the theme: pull them once per paint so a
        // program's `\e]11;…` re-themes the cells like it would in xterm —
        // base sheet included.
        let over = *self.session.borrow().term.colors();
        let (default_bg, _default_fg, default_cursor) = theme.defaults(&over);

        let text_system = window.text_system().clone();
        let font_size = px(self.font_size);
        let GridLayout {
            cell_width,
            cell_height,
            cols,
            rows: max_rows,
            pad_x,
            pad_y,
            avail_w,
            avail_h,
            baseline_from_center: grid_baseline,
        } = *prepaint;
        {
            let viewport = window.viewport_size();
            if let Some(native) = crate::platform::NativeWindow::for_window(window) {
                native.set_grid_snap(
                    cell_width,
                    cell_height,
                    f32::from(viewport.width) - f32::from(bounds.size.width) + pad_x * 2.0,
                    f32::from(viewport.height) - f32::from(bounds.size.height) + pad_y * 2.0,
                );
            }
        }

        // Integer pixel snapping: rounded cell sizes + whole-pixel origin with padding
        let left = (f32::from(bounds.left()) + pad_x).round();
        let top = (f32::from(bounds.top()) + pad_y).round();

        // Store active grid dimensions for mouse selection hit testing
        self.session.borrow_mut().grid_bounds = Some((left, top, cell_width, cell_height));

        // Snapshot the grid into paint-ready rows (no borrows outlive this block).
        let (rows, cursor_cell, cursor_shape, selection_range, max_active_row, offset, placed_images, cur_history, is_alt_screen, is_target_wide, subpixel_y) = {
            let session = self.session.borrow();
            let is_alt_screen = session.term.mode().contains(TermMode::ALT_SCREEN);
            let show_cursor = session.term.mode().contains(TermMode::SHOW_CURSOR);
            let content = session.term.renderable_content();
            let offset = content.display_offset as i32;
            let subpixel_y = if offset > 0 { self.scroll_fraction * cell_height } else { 0.0 };
            let cursor_shape = self.cursor_override.unwrap_or(content.cursor.shape);
            let cursor_row = content.cursor.point.line.0 + offset;
            let cursor_col = content.cursor.point.column.0;
            // The cursor is logically linked to the input field / prompt line.
            // If the application hides the cursor (\x1b[?25l) or scrolls into history,
            // the hardware cursor must NOT be drawn over UI elements, tabs, or history text.
            let cursor_cell = if show_cursor && cursor_row >= 0 && (cursor_row as usize) < max_rows {
                Some((cursor_row as usize, cursor_col))
            } else {
                None
            };
            let cursor_inverts = matches!(
                cursor_shape,
                CursorShape::Block
            );
            let is_settled = self.cursor_motion.is_settled;

            let selection_range = session.term.selection.as_ref().and_then(|s| s.to_range(&session.term));
            let placed_images = session.placed_images.clone();
            let cur_history = session.term.history_size() as i32;
            let mut is_target_wide = false;
            let mut rows: Vec<Row> = Vec::new();
            // A negative paint offset reveals part of the row just below the grid viewport.
            let paint_rows = max_rows + usize::from(subpixel_y < 0.0);
            let cells = if subpixel_y < 0.0 {
                let grid = session.term.grid();
                grid.iter_from(Point::new(Line(-offset - 1), grid.last_column()))
            } else {
                content.display_iter
            };
            for indexed in cells {
                let point = indexed.point;
                let cell = indexed.cell;

                let virtual_row = point.line.0 + offset;
                if virtual_row >= paint_rows as i32 {
                    break;
                }
                if virtual_row < 0 {
                    continue;
                }
                let row_index = virtual_row as usize;
                if row_index >= 4096 {
                    continue;
                }
                let col = point.column.0;

                while rows.len() <= row_index {
                    rows.push(Row {
                        has_letter_motion: self.ascii_ink.has_letter_motion(rows.len()),
                        ..Row::default()
                    });
                }
                let row = &mut rows[row_index];
                let flags = cell.flags;
                if flags.contains(Flags::WIDE_CHAR_SPACER) && row.extend_wide_cell() {
                    continue;
                }
                let is_wide = flags.contains(Flags::WIDE_CHAR);
                if cursor_cell == Some((row_index, col)) && is_wide {
                    is_target_wide = true;
                }

                let mut fg = theme.resolve(cell.fg, flags.contains(Flags::DIM), &over);
                let mut bg = theme.resolve(cell.bg, false, &over);

                let mut is_search_active = false;
                let mut is_search_match = false;
                if !self.search_matches.is_empty() {
                    for (i, (start, end)) in self.search_matches.iter().enumerate() {
                        if point >= *start && point <= *end {
                            if self.active_search_match == Some(i) {
                                is_search_active = true;
                                break;
                            } else {
                                is_search_match = true;
                            }
                        }
                    }
                }
                if is_search_active {
                    bg = Rgba { a: 0.55, ..theme.accent };
                    fg = theme.elevated_bg;
                } else if is_search_match {
                    bg = Rgba { a: 0.25, ..theme.accent };
                }

                let is_link_hovered = self
                    .hovered_link
                    .as_ref()
                    .map_or(false, |hl| hl.contains(point));
                if is_link_hovered {
                    fg = theme.accent;
                }
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cursor_inverts && is_settled && self.cursor_on && cursor_cell == Some((row_index, col)) {
                    // Invert foreground ink only when settled so text remains crisp and legible
                    // on top of the kinetic cursor, without flashing or strobing while moving.
                    fg = default_bg;
                }

                let ch = if flags.intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER)
                    || (cell.c as u32) < 32
                    || cell.c == '\u{7f}'
                {
                    ' '
                } else {
                    cell.c
                };
                let class = char_class(ch);
                let is_icon = class == CharClass::Icon;
                // High-contrast, fully opaque foreground ink prevents subpixel glyph edge erosion on transparent swapchains
                fg.a = 1.0;
                let is_undercurl = flags.contains(Flags::UNDERCURL);
                let is_any_underline = flags.intersects(Flags::ALL_UNDERLINES);
                let has_underline = is_link_hovered || is_any_underline || is_undercurl;
                let underline_color = cell.underline_color().map(|c| theme.resolve(c, false, &over));

                let style = CellStyle {
                    fg,
                    bg,
                    bold: flags.contains(Flags::BOLD) && !is_icon,
                    italic: flags.contains(Flags::ITALIC) && !is_icon,
                    underline: has_underline,
                    undercurl: is_undercurl && !is_link_hovered,
                    is_link: is_link_hovered,
                    underline_color,
                    strike: flags.contains(Flags::STRIKEOUT),
                    class,
                };

                row.push_cell(col, ch, cell.zerowidth().unwrap_or_default(), is_wide, style);
            }
            let last_content_row = rows.iter().rposition(|r| {
                !r.text.trim().is_empty() || r.runs.iter().any(|run| run.style.bg != default_bg)
            });
            let cursor_row_idx = if cursor_row >= 0 { (cursor_row as usize) + 1 } else { 0 };
            let active_row_count = match last_content_row {
                Some(last_idx) => (last_idx + 1).max(cursor_row_idx),
                None => cursor_row_idx,
            };
            let max_active_row = if is_alt_screen || offset > 0 {
                max_rows
            } else {
                active_row_count.min(max_rows)
            };
            while rows.len() < max_rows {
                rows.push(Row::default());
            }
            (
                rows,
                cursor_cell,
                cursor_shape,
                selection_range,
                max_active_row,
                offset,
                placed_images,
                cur_history,
                is_alt_screen,
                is_target_wide,
                subpixel_y,
            )
        };

        self.session.borrow_mut().max_active_row = max_active_row;

        if self.active_bg.a > 0.01 {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_quad(fill(bounds, self.active_bg));
            });
        }
        let content_bounds = if subpixel_y < 0.0 {
            bounds.intersect(&Bounds::from_corners(
                point(bounds.left(), px(top)),
                point(bounds.right(), px(top + cell_height * max_rows as f32)),
            ))
        } else {
            bounds
        };
        window.with_content_mask(Some(ContentMask { bounds: content_bounds }), |window| {

        // Paint inline ghost-text autocomplete suggestion
        if let Some(ref ghost) = self.ghost_text {
            if let Some((target_row, target_col)) = cursor_cell {
                let cell_w = cell_width;
                let ghost_col = if cursor_shape == CursorShape::Block {
                    target_col + 1
                } else {
                    target_col
                };
                if ghost_col < cols {
                    let gx0 = left + cell_w * ghost_col as f32;
                    let gy0 = top + cell_height * target_row as f32 + subpixel_y;
                    let ghost_fg = Rgba {
                        r: default_cursor.r,
                        g: default_cursor.g,
                        b: default_cursor.b,
                        a: 0.38,
                    };
                    let ghost_run = TextRun {
                        len: ghost.len(),
                        font: self.font.clone(),
                        color: ghost_fg.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = text_system.shape_line(
                        ghost.clone().into(),
                        font_size,
                        &[ghost_run],
                        Some(px(cell_w)),
                    );
                    let _ = line.paint(
                        point(px(gx0), align_text_baseline(gy0, grid_baseline, &line)),
                        px(cell_height),
                        window,
                        cx,
                    );
                }
            }
        }

        for (row_index, row) in rows.iter().enumerate() {
                let y0 = top + cell_height * row_index as f32 + subpixel_y;
                let y1 = y0 + cell_height;
                let x = |col: usize| left + cell_width * col as f32;

                // Cell backgrounds: one quad per run of equal colour, so
                // highlight strips (prompt rows) paint as a single seamless rectangle.
                let mut col = 0usize;
                let mut span_start = 0usize;
                let active_bg = self.active_bg;
                let mut span_bg = active_bg;
                let is_tui = is_alt_screen || active_bg.a > 0.01;
                let flush = |col: usize, span_start: usize, span_bg: Rgba, window: &mut Window| {
                    let should_skip = if is_tui {
                        span_bg == active_bg
                    } else {
                        span_bg == default_bg || span_bg == active_bg
                    };
                    if !should_skip && col > span_start {
                        let rx0 = x(span_start);
                        let rx1 = x(col);
                        let ry1 = y1;

                        let quad = fill(
                            Bounds::from_corners(
                                point(px(rx0), px(y0)),
                                point(px(rx1), px(ry1)),
                            ),
                            span_bg,
                        );
                        window.paint_quad(quad);
                    }
                };
                for run in &row.runs {
                    if run.style.bg != span_bg {
                        flush(col, span_start, span_bg, window);
                        span_start = col;
                        span_bg = run.style.bg;
                    }
                    col += run.cells;
                }
                flush(col, span_start, span_bg, window);

                // Selection highlight layer: paints seamlessly behind intact text runs
                // so text shaping and character advances never jitter during drag selection.
                let sel_span = if selection_range.is_none() {
                    None
                } else if let Some(ref range) = selection_range {
                    let row_line = Line(row_index as i32 - offset);
                    if range.is_block {
                        let (min_col, max_col) = if range.start.column <= range.end.column {
                            (range.start.column.0, range.end.column.0)
                        } else {
                            (range.end.column.0, range.start.column.0)
                        };
                        let (min_line, max_line) = if range.start.line <= range.end.line {
                            (range.start.line.0, range.end.line.0)
                        } else {
                            (range.end.line.0, range.start.line.0)
                        };
                        if row_line.0 >= min_line && row_line.0 <= max_line {
                            Some((min_col, max_col.min(cols.saturating_sub(1))))
                        } else {
                            None
                        }
                    } else {
                        let (start, end) = if range.start <= range.end {
                            (range.start, range.end)
                        } else {
                            (range.end, range.start)
                        };
                        if row_line < start.line || row_line > end.line {
                            None
                        } else if row_line == start.line && row_line == end.line {
                            let c0 = start.column.0.min(end.column.0);
                            let c1 = start.column.0.max(end.column.0).min(cols.saturating_sub(1));
                            Some((c0, c1))
                        } else if row_line == start.line {
                            Some((start.column.0.min(cols.saturating_sub(1)), cols.saturating_sub(1)))
                        } else if row_line == end.line {
                            Some((0, end.column.0.min(cols.saturating_sub(1))))
                        } else {
                            Some((0, cols.saturating_sub(1)))
                        }
                    }
                } else {
                    None
                };

                if let Some((sel_c0, sel_c1)) = sel_span {
                    if sel_c1 >= sel_c0 {
                        let sel_bg = Rgba {
                            r: theme.accent.r,
                            g: theme.accent.g,
                            b: theme.accent.b,
                            a: 0.38,
                        };
                        let rx0 = x(sel_c0);
                        let rx1 = x(sel_c1 + 1).min(left + cell_width * cols as f32);
                        let ry1 = y1;

                        let quad = fill(
                            Bounds::from_corners(
                                point(px(rx0), px(y0)),
                                point(px(rx1), px(ry1)),
                            ),
                            sel_bg,
                        );
                        window.paint_quad(quad);
                    }
                }
            }

        // --------------------------------------------------------------------
        // Inline Images (OSC 1337 iTerm2 protocol)
        // Painted on GPU after background/selection quads and before text/cursor.
        // --------------------------------------------------------------------
        if !placed_images.is_empty() {
            let num_screen_rows = rows.len().max(1);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for img in &placed_images {
                    // Do not render primary screen images in alternate screen (OpenCode, Vim, etc.),
                    // and do not render alternate screen images in primary screen.
                    if img.is_alt_screen != is_alt_screen {
                        continue;
                    }

                    let grid_line = if is_alt_screen {
                        img.anchor_line
                    } else {
                        img.anchor_line - cur_history
                    };
                    let screen_row = grid_line + offset;

                    let img_bottom_row = screen_row + img.rows as i32;
                    if img_bottom_row <= 0 || screen_row >= num_screen_rows as i32 {
                        continue;
                    }

                    let max_cols = cols.saturating_sub(img.col);
                    let render_cols = img.cols.min(max_cols);
                    if render_cols == 0 {
                        continue;
                    }

                    let img_x = left + cell_width * img.col as f32;
                    let img_y = top + cell_height * screen_row as f32 + subpixel_y;
                    let img_w = (cell_width * render_cols as f32).min(avail_w);
                    let img_h = cell_height * img.rows as f32;

                    let image_bounds = Bounds::from_corners(
                        point(px(img_x), px(img_y)),
                        point(px((img_x + img_w).min(left + avail_w)), px(img_y + img_h)),
                    );

                    let _ = window.paint_image(
                        image_bounds,
                        Corners::default(),
                        img.image.clone(),
                        0,
                        false,
                    );
                }
            });
        }

        // Smooth rigid cursor with clean glide and organic breathing alpha

        if let Some((target_row, target_col)) = cursor_cell.filter(|_| self.cursor_on) {
            let target_col = target_col.min(cols.saturating_sub(1));
            let target_row = target_row.min(max_rows.saturating_sub(1));
            let tgt_col_f = target_col as f32;
            let tgt_row_f = target_row as f32;

            let base_w = if is_target_wide { cell_width * 2.0 } else { cell_width };
            let base_h = cell_height;

            let is_settled = self.cursor_motion.is_settled;
            let cursor_color = Rgba {
                r: default_cursor.r,
                g: default_cursor.g,
                b: default_cursor.b,
                a: (default_cursor.a * self.cursor_alpha).clamp(0.0, 1.0),
            };

            let quad = |rx0: f32, ry0: f32, rx1: f32, ry1: f32, color: Rgba, window: &mut Window| {
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(px(rx0), px(ry0)),
                        point(px(rx1), px(ry1)),
                    ),
                    color,
                ));
            };

            if is_settled {
                let cx0 = (left + cell_width * tgt_col_f).round().clamp(left, left + avail_w);
                let cy0 = (top + cell_height * tgt_row_f + subpixel_y).round().clamp(top, top + avail_h);
                let cx1 = (cx0 + base_w).min(left + avail_w);
                let cy1 = (cy0 + base_h).min(top + avail_h);

                match cursor_shape {
                    CursorShape::Block => quad(cx0, cy0, cx1, cy1, cursor_color, window),
                    CursorShape::HollowBlock => {
                        let t = 1.0;
                        quad(cx0, cy0, cx1, cy0 + t, cursor_color, window);
                        quad(cx0, cy1 - t, cx1, cy1, cursor_color, window);
                        quad(cx0, cy0, cx0 + t, cy1, cursor_color, window);
                        quad(cx1 - t, cy0, cx1, cy1, cursor_color, window);
                    }
                    CursorShape::Beam => quad(cx0, cy0, (cx0 + 2.0).min(left + avail_w), cy1, cursor_color, window),
                    CursorShape::Underline => quad(cx0, (cy1 - 2.0).max(top), cx1, cy1, cursor_color, window),
                    CursorShape::Hidden => {}
                }
            } else {
                // 4-corner warp smear:
                let prev_col = self.cursor_motion.prev_pos.0;
                let prev_row = self.cursor_motion.prev_pos.1;
                let dx = tgt_col_f - prev_col;
                let dy = tgt_row_f - prev_row;

                let elapsed = self.cursor_motion.elapsed_secs;
                let duration = self.cursor_motion.duration_secs.max(0.001);

                // Lead corners move fast (contract tail); trailing corners lag behind
                let trail_size = 0.75f32;
                let dur_lead = duration * (1.0 - trail_size);
                let dur_trail = duration;
                let dur_side = (dur_lead + dur_trail) * 0.5;

                let sx = if dx > 0.0 { 1.0 } else if dx < 0.0 { -1.0 } else { 0.0 };
                let sy = if dy > 0.0 { 1.0 } else if dy < 0.0 { -1.0 } else { 0.0 };

                let get_corner_prog = |cx_dir: f32, cy_dir: f32| -> f32 {
                    let dot = cx_dir * sx + cy_dir * sy;
                    let dur = if dot > 0.5 {
                        dur_lead
                    } else if dot > -0.5 {
                        dur_side
                    } else {
                        dur_trail
                    };
                    let corner_t = (elapsed / dur).clamp(0.0, 1.0);
                    // EaseOutCirc: sqrt(1 - (t - 1)^2)
                    (1.0 - (corner_t - 1.0) * (corner_t - 1.0)).sqrt()
                };

                let p_tl = get_corner_prog(-1.0, -1.0);
                let p_tr = get_corner_prog(1.0, -1.0);
                let p_br = get_corner_prog(1.0, 1.0);
                let p_bl = get_corner_prog(-1.0, 1.0);

                let px0 = (left + cell_width * prev_col).clamp(left, left + avail_w);
                let py0 = (top + cell_height * prev_row + subpixel_y).clamp(top, top + avail_h);

                let tx0 = (left + cell_width * tgt_col_f).clamp(left, left + avail_w);
                let ty0 = (top + cell_height * tgt_row_f + subpixel_y).clamp(top, top + avail_h);

                let tl = (px0 + (tx0 - px0) * p_tl, py0 + (ty0 - py0) * p_tl);
                let tr = (px0 + base_w + (tx0 - px0) * p_tr, py0 + (ty0 - py0) * p_tr);
                let br = (px0 + base_w + (tx0 - px0) * p_br, py0 + base_h + (ty0 - py0) * p_br);
                let bl = (px0 + (tx0 - px0) * p_bl, py0 + base_h + (ty0 - py0) * p_bl);

                // For axis-aligned motion (dx == 0 or dy == 0), paint exact sharp rectangle
                if dx.abs() < 0.01 {
                    // Vertical motion (exact match for line jumps / user's frame)
                    let min_y = tl.1.min(tr.1).min(bl.1).min(br.1);
                    let max_y = tl.1.max(tr.1).max(bl.1).max(br.1);
                    let shape_w = match cursor_shape {
                        CursorShape::Beam => 2.0f32,
                        _ => base_w,
                    };
                    quad(tx0, min_y, (tx0 + shape_w).min(left + avail_w), max_y, cursor_color, window);
                } else if dy.abs() < 0.01 {
                    // Horizontal motion (typing / backspace)
                    let min_x = tl.0.min(tr.0).min(bl.0).min(br.0);
                    let max_x = tl.0.max(tr.0).max(bl.0).max(br.0);
                    let shape_h = match cursor_shape {
                        CursorShape::Underline => 2.0f32,
                        _ => base_h,
                    };
                    let y_start = match cursor_shape {
                        CursorShape::Underline => ty0 + base_h - 2.0,
                        _ => ty0,
                    };
                    quad(min_x, y_start, max_x, (y_start + shape_h).min(top + avail_h), cursor_color, window);
                } else {
                    // 2D diagonal motion: paint convex quad path
                    let mut b = PathBuilder::fill();
                    b.move_to(point(px(tl.0), px(tl.1)));
                    b.line_to(point(px(tr.0), px(tr.1)));
                    b.line_to(point(px(br.0), px(br.1)));
                    b.line_to(point(px(bl.0), px(bl.1)));
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, cursor_color);
                    }
                }
            }
        }

        // --------------------------------------------------------------------
        // ASCII Ink Field (procedural dither ripples under text)
        // --------------------------------------------------------------------
        if !self.ascii_ink.is_empty() {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for ink_cell in &self.ascii_ink.cells {
                    let col = ink_cell.col;
                    let row = ink_cell.row;
                    if col >= cols || row >= max_rows {
                        continue;
                    }
                    let x0 = left + cell_width * col as f32;
                    let y0 = top + cell_height * row as f32 + subpixel_y;

                    let base_color = match ink_cell.hue {
                        0 => rgba(0x7EE787FF), // Mint
                        1 => rgba(0x79C0FFFF), // Sky
                        2 => Rgba {
                            r: theme.accent.r,
                            g: theme.accent.g,
                            b: theme.accent.b,
                            a: 1.0,
                        }, // Terracotta / Brand Accent
                        3 => rgba(0xD2A8FFFF), // Lavender
                        _ => theme.accent,
                    };
                    let color = Rgba {
                        r: base_color.r,
                        g: base_color.g,
                        b: base_color.b,
                        a: (base_color.a * ink_cell.alpha).clamp(0.0, 0.40),
                    };

                    let mut glyph_buf = [0u8; 4];
                    let s = ink_cell.glyph.encode_utf8(&mut glyph_buf);
                    let text_run = TextRun {
                        len: s.len(),
                        font: self.font.clone(),
                        color: color.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = text_system.shape_line(SharedString::new(&*s), font_size, &[text_run], Some(px(cell_width)));
                    let _ = line.paint(
                        point(px(x0), align_text_baseline(y0, grid_baseline, &line)),
                        px(cell_height),
                        window,
                        cx,
                    );
                }
            });
        }

        let mut grid_alignment = GridAlignment::default();
        for (row_index, row) in rows.iter().enumerate() {
            let y0 = top + cell_height * row_index as f32 + subpixel_y;
            let x = |col: usize| left + cell_width * col as f32;
            let mut byte = 0usize;
            let mut cell = 0usize;
            for run in &row.runs {
                let text = &row.text[byte..byte + run.bytes];
                let cells = &row.cell_starts[cell..cell + run.source_cells];
                let start_col = cells[0].column;
                let end_col = start_col + run.cells;
                byte += run.bytes;
                cell += run.source_cells;
                if text.trim().is_empty() {
                    continue;
                }
                // Do not paint text over placed inline images. In OSC 1337 image protocol,
                // the graphic occupies these character cells; any ConPTY reflow or wrapped text
                // landing inside the image's bounds must not deface the image.
                let covered_by_image = placed_images.iter().any(|img| {
                    if img.is_alt_screen != is_alt_screen {
                        return false;
                    }
                    let grid_line = if is_alt_screen {
                        img.anchor_line
                    } else {
                        img.anchor_line - cur_history
                    };
                    let screen_row = grid_line + offset;
                    let r = row_index as i32;
                    r >= screen_row
                        && r < screen_row + img.rows as i32
                        && start_col < img.col + img.cols
                        && end_col > img.col
                });
                if covered_by_image {
                    continue;
                }
                // Block elements and box drawing: painted as quads on exact
                // cell boundaries, never through a font glyph, so pixel-art
                // logos and separator runs are 100% solid.
                let x0 = x(start_col);
                let dy = if row.has_letter_motion {
                    self.ascii_ink.letter_dy(start_col, row_index, cell_height)
                } else {
                    0.0
                };
                let style = &run.style;
                let ch = text.chars().next().unwrap();
                if matches!(ch, '\u{e0b4}' | '\u{e0b6}') {
                    let px0 = x0;
                    let px1 = x0 + cell_width;
                    let py0 = y0 + dy;
                    let py1 = py0 + cell_height;
                    let pym = (py0 + py1) * 0.5;
                    let mut b = PathBuilder::fill();
                    if ch == '\u{e0b6}' {
                        b.move_to(point(px(px1), px(py0)));
                        b.curve_to(point(px(px0), px(pym)), point(px(px0), px(py0)));
                        b.curve_to(point(px(px1), px(py1)), point(px(px0), px(py1)));
                    } else {
                        b.move_to(point(px(px0), px(py0)));
                        b.curve_to(point(px(px1), px(pym)), point(px(px1), px(py0)));
                        b.curve_to(point(px(px0), px(py1)), point(px(px1), px(py1)));
                    }
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, style.fg);
                    }
                    continue;
                }
                if style.class == CharClass::Block {
                    match render_procedural(ch, x0, y0 + dy, cell_width, cell_height, style.fg) {
                        Some(ProceduralDraw::Rects(rects, color)) => {
                            for (rx0, ry0, rx1, ry1) in rects {
                                window.paint_quad(fill(
                                    Bounds::from_corners(
                                        point(px(x0 + rx0), px(y0 + dy + ry0)),
                                        point(px(x0 + rx1), px(y0 + dy + ry1)),
                                    ),
                                    color,
                                ));
                            }
                        }
                        Some(ProceduralDraw::Path(path, color)) => {
                            window.paint_path(path, color);
                        }
                        None => {}
                    }
                    continue;
                }
                let mut font = match style.class {
                    CharClass::Icon => icon_font(),
                    _ => self.font.clone(),
                };
                if style.italic {
                    font = font.italic();
                }
                if style.bold {
                    font = font.bold();
                }
                let is_wavy = style.undercurl && !style.is_link;
                let ul_color = style.underline_color.unwrap_or(style.fg);
                let text_run = TextRun {
                    len: text.len(),
                    font,
                    color: style.fg.into(),
                    background_color: None,
                    underline: (style.is_link || style.underline || style.undercurl).then(|| UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(ul_color.into()),
                        wavy: is_wavy,
                    }),
                    strikethrough: style.strike.then(|| StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(style.fg.into()),
                    }),
                };
                let mut line = text_system.shape_line(
                    SharedString::new(text),
                    font_size,
                    &[text_run],
                    None,
                );
                if let Some(layout) = grid_alignment.fit(&line, cells, end_col, px(cell_width)) {
                    *line = std::sync::Arc::new(layout);
                }
                let text_y = if style.class == CharClass::Icon {
                    px(y0 + dy)
                } else {
                    align_text_baseline(y0 + dy, grid_baseline, &line)
                };
                let _ = line.paint(
                    point(px(x0), text_y),
                    px(cell_height),
                    window,
                    cx,
                );
            }
        }

        // Paint inline IME composition (preedit) string at the cursor before commit
        if let Some(ref preedit) = self.ime_marked_text {
            if !preedit.is_empty() {
                if let Some((target_row, target_col)) = cursor_cell {
                    let preedit_run = TextRun {
                        len: preedit.len(),
                        font: self.font.clone(),
                        color: theme.fg.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = text_system.shape_line(
                        preedit.clone().into(),
                        font_size,
                        &[preedit_run],
                        None,
                    );
                    let max_x = (f32::from(bounds.right()) - f32::from(line.width) - 4.0).max(left);
                    let px0 = (left + cell_width * target_col as f32).min(max_x);
                    let py0 = top + cell_height * target_row as f32 + subpixel_y;
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(px0 - 2.0), px(py0)),
                            gpui::size(line.width + px(4.0), px(cell_height)),
                        ),
                        theme.elevated_bg,
                    ));
                    let _ = line.paint(
                        point(px(px0), align_text_baseline(py0, grid_baseline, &line)),
                        px(cell_height),
                        window,
                        cx,
                    );
                }
            }
        }
        });

        // --------------------------------------------------------------------
        // Floating scrollbar indicator & drag handle (Apple/macOS style)
        // Suppressed in TUI / alt-screen mode so it never defaces full-screen TUI apps.
        // --------------------------------------------------------------------
        let is_always = self.scrollbar_mode == "always";
        let is_hidden = self.scrollbar_mode == "hidden";
        let effective_opacity = if is_hidden {
            0.0
        } else if self.scrollbar_dragging || is_always {
            1.0
        } else {
            self.scrollbar_opacity
        };

        if !is_alt_screen {
            let (history, offset) = {
                let session = self.session.borrow();
                (session.term.history_size(), session.term.renderable_content().display_offset)
            };
            let display_rows = max_rows.max(1);
            let total_lines = history + display_rows;
            let view_height = f32::from(bounds.size.height);
            let thumb_height = ((display_rows as f32 / total_lines as f32) * view_height)
                .max(24.0)
                .min(view_height - 8.0);
            let scroll_ratio = if history > 0 {
                let visual_offset = offset as f32 + subpixel_y / cell_height;
                1.0 - (visual_offset / history as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let travel_space = (view_height - thumb_height - 8.0).max(0.0);
            let thumb_top = f32::from(bounds.top()) + 4.0 + travel_space * scroll_ratio;
            let thumb_right = f32::from(bounds.right()) - 3.0;
            let hit_width = 10.0;
            let t = self.scrollbar_highlight.clamp(0.0, 1.0);
            let visual_width = 6.0 + (hit_width - 6.0) * t;
            let active = effective_opacity > 0.01 && history > 0 && thumb_height > 0.0;
            let hit_bounds = active.then(|| {
                Bounds::from_corners(
                    point(px(thumb_right - hit_width), px(thumb_top)),
                    point(px(thumb_right), px(thumb_top + thumb_height)),
                )
            });
            let visual_bounds = active.then(|| {
                Bounds::from_corners(
                    point(px(thumb_right - visual_width), px(thumb_top)),
                    point(px(thumb_right), px(thumb_top + thumb_height)),
                )
            });

            self.session.borrow_mut().scrollbar_geometry = Some(crate::session::ScrollbarGeometry {
                bounds_right: f32::from(bounds.right()),
                bounds_top: f32::from(bounds.top()),
                bounds_bottom: f32::from(bounds.bottom()),
                thumb_bounds: hit_bounds,
                travel_space,
                history,
                offset,
            });

            if let Some(thumb_bounds) = visual_bounds {
                let idle_alpha = if theme.is_light() { 0.55 } else { 0.42 };
                let hl_alpha = if self.scrollbar_dragging { 0.80 } else { 0.65 };
                let thumb_color = Rgba {
                    r: theme.chrome_fg.r + (theme.accent.r - theme.chrome_fg.r) * t,
                    g: theme.chrome_fg.g + (theme.accent.g - theme.chrome_fg.g) * t,
                    b: theme.chrome_fg.b + (theme.accent.b - theme.chrome_fg.b) * t,
                    a: ((idle_alpha + (hl_alpha - idle_alpha) * t) * effective_opacity).clamp(0.0, 1.0),
                };

                let radius = px(visual_width * 0.5);
                let mut thumb_quad = fill(thumb_bounds, thumb_color);
                thumb_quad.corner_radii = Corners {
                    top_left: radius,
                    top_right: radius,
                    bottom_left: radius,
                    bottom_right: radius,
                };
                window.paint_quad(thumb_quad);
            }
        } else {
            self.session.borrow_mut().scrollbar_geometry = None;
        }
    }
}
