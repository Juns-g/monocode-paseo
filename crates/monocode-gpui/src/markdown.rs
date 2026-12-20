//! GPUI port of AgentMarkdown.tsx and its .agent-markdown CSS.
mod cache;
pub(crate) mod media;
pub(crate) mod mermaid;
mod search;
use crate::markdown_model::{Block, InlineRun, TableAlign};
use crate::syntax::HighlightedDocument;
use crate::theme::*;
use crate::transcript::selection::TextSelection;
pub(crate) use cache::{PreparedRow, RenderCache};
use gpui::Window;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontStyle, FontWeight, HighlightStyle, InteractiveText,
    MouseButton, Pixels, Point, Role, SharedString, StrikethroughStyle, StyledText, div,
    prelude::*, px, rgb,
};
pub(crate) use search::{mark_row, mark_styles, row_text};

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = markdown, no_json)]
pub(crate) struct LinkMenu {
    pub url: String,
    pub position: Point<Pixels>,
}

pub(crate) fn link_menu(url: &str, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(LinkMenu {
            url: url.into(),
            position,
        }),
        cx,
    );
}

fn activate_link(event: &ClickEvent, selection: Option<&TextSelection>) -> bool {
    event.click_count() == 1
        && !event.modifiers().shift
        && !selection.is_some_and(TextSelection::has_selection)
}
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tone {
    Normal,
    Work,
    Reasoning,
}
impl Tone {
    fn prose(self) -> f32 {
        match self {
            Self::Normal => 0.78,
            Self::Work => 0.65,
            Self::Reasoning => 0.48,
        }
    }
    fn strong(self) -> f32 {
        match self {
            Self::Normal => 1.,
            Self::Work => 0.8,
            Self::Reasoning => 0.62,
        }
    }
}
const PART_BYTES: usize = 2048;
const PART_LINES: usize = 24;

#[derive(Clone, PartialEq)]
pub(crate) struct Fence {
    pub code: SharedString,
    pub language: String,
    pub label: String,
    pub path: Option<String>,
    pub start_line: usize,
    pub numbered: bool,
    pub lines: Vec<Range<usize>>,
    pub key: u64,
}
impl Fence {
    fn new(info: &str, code: &str) -> Self {
        let mut words = info.split_whitespace();
        let first = words.next().unwrap_or("");
        let mut language = first.to_owned();
        let mut label = first.to_owned();
        let mut path = None;
        let mut start_line = 1;
        let citation: Vec<_> = first.splitn(3, ':').collect();
        if citation.len() == 3
            && let (Ok(start), Ok(_)) = (citation[0].parse::<usize>(), citation[1].parse::<usize>())
        {
            start_line = start;
            label = citation[2].into();
            path = Some(label.clone());
            language = citation[2].rsplit('.').next().unwrap_or("").into();
        } else if first.contains('/') || first.contains('\\') {
            language = first.rsplit('.').next().unwrap_or("").into();
            path = Some(first.to_owned());
        }

        // Match parseCodeFence: language, optional path/title and startLine.
        for word in words {
            if let Some(value) = word.strip_prefix("startLine=") {
                start_line = value.parse().unwrap_or(1);
            } else if let Some(value) = word
                .strip_prefix("title=")
                .or_else(|| word.strip_prefix("file="))
            {
                label = value.trim_matches(['\'', '"']).to_owned();
                path = Some(label.clone());
            } else if word.contains('/') || word.contains('.') {
                label = word.trim_matches(['\'', '"']).to_owned();
                path = Some(label.clone());
            }
        }
        if matches!(language.as_str(), "" | "text" | "plaintext" | "txt") {
            language = "text".into();
        }
        let mut hash = DefaultHasher::new();
        language.hash(&mut hash);
        code.hash(&mut hash);
        let mut at = 0;
        let mut lines = Vec::new();
        for line in code.split_inclusive('\n') {
            let end = at + line.trim_end_matches(['\n', '\r']).len();
            lines.push(at..end);
            at += line.len();
        }
        if lines.is_empty() {
            lines.push(0..0);
        }
        Self {
            code: code.to_owned().into(),
            language,
            label,
            path,
            start_line,
            numbered: !info.contains("noLineNumbers"),
            lines,
            key: hash.finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TableColumn {
    pub preferred: f32,
    pub min: f32,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Part {
    Text {
        runs: Vec<InlineRun>,
        heading: u8,
    },
    Code {
        fence: Arc<Fence>,
        lines: Range<usize>,
    },
    Mermaid {
        fence: Arc<Fence>,
    },
    Table {
        cells: Vec<Vec<Vec<InlineRun>>>,
        columns: Arc<[TableColumn]>,
        align: Vec<TableAlign>,
        header: bool,
        last: bool,
    },
    Rule,
    Visual {
        id: String,
        caption: String,
    },
    Image {
        url: String,
        alt: String,
    },
}
#[derive(Clone, PartialEq)]
pub(crate) struct MarkdownRow {
    pub part: Part,
    pub indent: usize,
    pub quote: usize,
    pub marker: Option<String>,
    pub gap: f32,
    pub word_start: usize,
    pub source_cwd: Option<String>,
}

pub(crate) fn rows(block: &Block) -> Vec<MarkdownRow> {
    let mut rows = Vec::new();
    flatten(block, 0, 0, None, &mut rows);
    rows
}
fn flatten(
    block: &Block,
    indent: usize,
    quote: usize,
    marker: Option<String>,
    out: &mut Vec<MarkdownRow>,
) {
    let first = out.len();
    let mut add = |part, gap| {
        out.push(MarkdownRow {
            part,
            indent,
            quote,
            marker: None,
            gap,
            word_start: 0,
            source_cwd: None,
        })
    };
    match block {
        Block::Paragraph { runs } | Block::Heading { runs, .. } => {
            let heading = match block {
                Block::Heading { level, .. } => *level,
                _ => 0,
            };
            for (ix, runs) in split_runs(runs).into_iter().enumerate() {
                add(
                    Part::Text { runs, heading },
                    if ix == 0 {
                        if heading > 0 { 24. } else { 16. }
                    } else {
                        0.
                    },
                );
            }
        }
        Block::CodeBlock { language, code } => {
            let fence = Arc::new(Fence::new(language.as_deref().unwrap_or(""), code));
            if fence.language.eq_ignore_ascii_case("mermaid") {
                add(Part::Mermaid { fence }, 16.);
            } else {
                for at in (0..fence.lines.len()).step_by(PART_LINES) {
                    add(
                        Part::Code {
                            fence: fence.clone(),
                            lines: at..(at + PART_LINES).min(fence.lines.len()),
                        },
                        if at == 0 { 16. } else { 0. },
                    );
                }
            }
        }
        Block::List {
            ordered_start,
            items,
        } => {
            for (ix, children) in items.iter().enumerate() {
                let start = out.len();
                let bullet =
                    ordered_start.map_or_else(|| "•".into(), |n| format!("{}.", n + ix as u64));
                for child in children {
                    flatten(child, indent + 1, quote, None, out);
                }
                if let Some(row) = out.get_mut(start) {
                    row.marker = Some(bullet);
                    row.gap = if ix == 0 { 8. } else { 4. };
                }
            }
        }
        Block::BlockQuote { children } => {
            for child in children {
                flatten(child, indent, quote + 1, None, out);
            }
        }
        Block::Table {
            header,
            rows,
            align,
        } => {
            let all: Vec<_> = std::iter::once(header.clone())
                .chain(rows.iter().cloned())
                .collect();
            let columns = table_column_widths(&all);
            for (ix, cells) in all.chunks(PART_LINES).enumerate() {
                add(
                    Part::Table {
                        cells: cells.to_vec(),
                        columns: columns.clone(),
                        align: align.clone(),
                        header: ix == 0,
                        last: (ix + 1) * PART_LINES >= all.len(),
                    },
                    if ix == 0 { 16. } else { 0. },
                );
            }
        }
        Block::Rule => add(Part::Rule, 24.),
        Block::Visual { id, caption } => add(
            Part::Visual {
                id: id.clone(),
                caption: caption.clone(),
            },
            16.,
        ),
        Block::Image { url, alt } => add(
            Part::Image {
                url: url.clone(),
                alt: alt.clone(),
            },
            12.,
        ),
    }
    if let Some(row) = out.get_mut(first)
        && marker.is_some()
    {
        row.marker = marker;
    }
}

const TABLE_COL_MIN_FLOOR: f32 = 56.;
const TABLE_COL_MIN_CAP: f32 = 140.;
const TABLE_COL_CODE_MIN_CAP: f32 = 200.;
const TABLE_COL_MAX: f32 = 440.;
const TABLE_CELL_PAD_X: f32 = 22.;

fn is_wide_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2014
            | 0x2329..=0x232A
            | 0x2600..=0x27BF
            | 0x2E80..=0x303E
            | 0x3040..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFF
    )
}

fn cell_preferred_width(cell: &[InlineRun], header: bool) -> f32 {
    let rich = cell.iter().any(|r| r.style.code);
    let mut max_line: f32 = 0.;
    let mut current: f32 = 0.;
    for run in cell {
        if run.style.code {
            // Code chips in 12px tables render at 9.6px mono + 12px horizontal pill padding
            // (+ 14px icon + 4px gap for file chips).
            let chip_extra = 12. + if is_file_chip(&run.text) { 18. } else { 0. };
            let mut chip_line: f32 = 0.;
            for line in run.text.split('\n') {
                let width: f32 = line
                    .chars()
                    .map(|ch| if is_wide_char(ch) { 10.0 } else { 6.1 })
                    .sum();
                chip_line = chip_line.max(width);
            }
            current += chip_line + chip_extra;
            continue;
        }
        let weight = if header || run.style.bold { 1.06 } else { 1.0 };
        if !rich && run.style.task.is_some() {
            current += 16.;
        }
        for ch in run.text.chars() {
            if ch == '\n' {
                max_line = max_line.max(current);
                current = 0.;
            } else if ch.is_whitespace() {
                current += 3.5;
            } else if is_wide_char(ch) {
                current += 12.0 * weight;
            } else if matches!(
                ch,
                '.' | ','
                    | ':'
                    | ';'
                    | '!'
                    | '|'
                    | '/'
                    | '\''
                    | '`'
                    | 'i'
                    | 'l'
                    | 'I'
                    | '1'
                    | '('
                    | ')'
                    | '['
                    | ']'
            ) {
                current += 4.5 * weight;
            } else if matches!(ch, 'm' | 'w' | 'M' | 'W') {
                current += 9.5 * weight;
            } else {
                current += 6.1 * weight;
            }
        }
    }
    max_line = max_line.max(current);
    if max_line > 0. {
        max_line + TABLE_CELL_PAD_X
    } else {
        0.
    }
}

fn table_column_widths(rows: &[Vec<Vec<InlineRun>>]) -> Arc<[TableColumn]> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut preferred = vec![TABLE_COL_MIN_FLOOR; count];
    let mut has_code = vec![false; count];
    // Sample the whole table once so virtualized chunks stay column-aligned.
    // Compact columns keep their natural single-line width instead of forcing
    // a 160px floor; wider columns share remaining room and shrink down to
    // their cap (wider for inline code, which cannot break at hyphens) before
    // horizontal scrolling kicks in.
    for (row_ix, row) in rows.iter().enumerate() {
        let header = row_ix == 0;
        for (col, cell) in row.iter().enumerate() {
            let width = cell_preferred_width(cell, header);
            preferred[col] = preferred[col].max(width.clamp(TABLE_COL_MIN_FLOOR, TABLE_COL_MAX));
            has_code[col] |= cell.iter().any(|run| run.style.code);
        }
    }
    preferred
        .into_iter()
        .zip(has_code)
        .map(|(preferred, code)| {
            let cap = if code {
                TABLE_COL_CODE_MIN_CAP
            } else {
                TABLE_COL_MIN_CAP
            };
            TableColumn {
                preferred,
                min: preferred.min(cap),
            }
        })
        .collect::<Vec<_>>()
        .into()
}

/// Split text while keeping every byte and its inline style; storage boundaries
/// never become paragraph, list, or code-fence boundaries.
fn split_runs(runs: &[InlineRun]) -> Vec<Vec<InlineRun>> {
    let mut parts = Vec::new();
    let mut part = Vec::new();
    let mut bytes = 0;
    let mut lines = 0;
    for run in runs {
        let mut text = run.text.as_str();
        while !text.is_empty() {
            if bytes >= PART_BYTES || lines >= 12 {
                parts.push(std::mem::take(&mut part));
                bytes = 0;
                lines = 0;
            }
            let mut end = text.len().min(PART_BYTES - bytes);
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            if end == 0 {
                parts.push(std::mem::take(&mut part));
                bytes = 0;
                lines = 0;
                continue;
            }
            if let Some((at, _)) = text[..end].match_indices('\n').nth(11 - lines) {
                end = at + 1;
            }
            let slice = &text[..end];
            part.push(InlineRun {
                text: slice.to_owned(),
                style: run.style.clone(),
            });
            bytes += end;
            lines += slice.matches('\n').count();
            text = &text[end..];
        }
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

pub(crate) fn word_count(row: &MarkdownRow) -> usize {
    let count = |runs: &[InlineRun]| {
        runs.iter()
            .filter(|r| !r.style.code && r.style.link.is_none())
            .map(|r| r.text.split_whitespace().count())
            .sum::<usize>()
    };
    match &row.part {
        Part::Text { runs, .. } => count(runs),
        Part::Table { cells, .. } => cells.iter().flatten().map(|r| count(r)).sum(),
        _ => 0,
    }
}
#[allow(clippy::too_many_arguments)]
fn inline_selected(
    runs: &[InlineRun],
    id: SharedString,
    tone: Tone,
    fade: Option<&crate::reveal::WordFades>,
    now: Instant,
    word_base: usize,
    font_size: f32,
    align: TableAlign,
    selection: Option<TextSelection>,
    prepared: Option<&cache::PreparedInline>,
    source_cwd: Option<&str>,
) -> AnyElement {
    if runs.iter().any(|r| r.style.code) {
        return rich_inline(
            runs, id, tone, fade, now, word_base, font_size, align, selection, source_cwd,
        );
    }
    let uncached;
    let prepared = if let Some(prepared) = prepared {
        prepared
    } else {
        uncached = cache::PreparedInline::new(runs, false);
        &uncached
    };
    let mut highlights = Vec::new();
    for run in &prepared.runs {
        let style = &run.style;
        let color = if style.link.is_some() {
            accent_color()
        } else if style.bold || style.italic || style.code {
            content(tone.strong())
        } else {
            content(tone.prose())
        };
        let base_opacity = color.a;
        let mut opaque_color = color;
        opaque_color.a = 1.;
        let highlight = HighlightStyle {
            color: Some(opaque_color),
            background_color: style.search.map(search::search_background),
            fade_out: Some(1. - base_opacity),
            font_weight: style.bold.then_some(FontWeight::SEMIBOLD),
            font_style: style.italic.then_some(FontStyle::Italic),
            strikethrough: style.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
            ..Default::default()
        };
        if fade.is_some_and(|fade| {
            fade.intersects(word_base + run.word_start..word_base + run.word_start + run.words)
        }) {
            for (range, word) in &run.pieces {
                let mut highlight = highlight;
                if let Some(word) = word {
                    let alpha = fade.map_or(1., |fade| fade.opacity(word_base + *word));
                    highlight.fade_out = Some(1. - (1. - highlight.fade_out.unwrap_or(0.)) * alpha);
                }
                highlights.push((range.clone(), highlight));
            }
        } else {
            highlights.push((run.range.clone(), highlight));
        }
    }
    let text = prepared.text.clone();
    let links = prepared.links.clone();
    let urls = prepared.urls.clone();
    let styled = StyledText::new(text.clone())
        .with_highlights(highlights)
        .with_font_family_overrides(prepared.fonts.clone());
    let layout = styled.layout().clone();
    let clicked_selection = selection.clone();
    let clicked_layout = layout.clone();
    let menu_layout = layout.clone();
    let clicked_links = links.clone();
    let menu_links = links.clone();
    let clicked_urls = urls.clone();
    let clicked_source = source_cwd.map(str::to_owned);
    let text_id: SharedString = format!("{id}-text").into();
    let child = div()
        .id(id)
        .child(InteractiveText::new(text_id, styled).on_click(links, |_, _, _| {}))
        .on_click(move |event, window, cx| {
            if !activate_link(event, clicked_selection.as_ref()) {
                return;
            }
            let Ok(byte) = clicked_layout.index_for_position(event.position()) else {
                return;
            };
            if let Some(ix) = clicked_links.iter().position(|range| range.contains(&byte)) {
                // A drag starting on another link must not activate this one.
                if let ClickEvent::Mouse(mouse) = event {
                    let Ok(down) = clicked_layout.index_for_position(mouse.down.position) else {
                        return;
                    };
                    if !clicked_links[ix].contains(&down) {
                        return;
                    }
                }
                open_link(&clicked_urls[ix], clicked_source.as_deref(), window, cx);
            }
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            if let Ok(byte) = menu_layout.index_for_position(event.position)
                && let Some(ix) = menu_links.iter().position(|range| range.contains(&byte))
            {
                link_menu(&urls[ix], event.position, window, cx);
                cx.stop_propagation();
            }
        })
        .into_any_element();
    if let Some(selection) = selection {
        selection.wrap(text, layout, child)
    } else {
        child
    }
}
#[allow(clippy::too_many_arguments)]
fn rich_inline(
    runs: &[InlineRun],
    id: SharedString,
    tone: Tone,
    fade: Option<&crate::reveal::WordFades>,
    _now: Instant,
    mut word: usize,
    font_size: f32,
    align: TableAlign,
    selection: Option<TextSelection>,
    source_cwd: Option<&str>,
) -> AnyElement {
    let (chip_line, chip_py, chip_min_h) = if font_size <= 12.5 {
        (16., 2., 20.)
    } else if font_size <= 15. {
        (18., 3., 24.)
    } else {
        let line = (font_size * 0.8 * 1.45).round().max(18.);
        (line, 3., line + 6.)
    };
    let prose_line = if font_size <= 12.5 {
        18.
    } else if font_size <= 15. {
        24.
    } else if font_size <= 19. {
        27.
    } else {
        30.
    };
    let mut children = Vec::new();
    let mut offset = 0;
    for (run_ix, run) in runs.iter().enumerate() {
        let style = &run.style;
        if style.code {
            let text = run.text.clone();
            let file = is_file_chip(&text);
            let styled = StyledText::new(text.clone());
            let layout = styled.layout().clone();
            let selected = selection.as_ref().map(|s| {
                let selected = s.offset(offset);
                if file {
                    selected.with_cursor(gpui::CursorStyle::PointingHand)
                } else {
                    selected
                }
            });
            let clicked_selection = selected.clone();
            let hovered_selection = selected.clone();
            // The icon and padding are inside the selection's hit area, so a
            // press anywhere on the chip starts a selection. Wrap StyledText in
            // a min_w_0 flex item so Taffy passes the constrained chip width
            // instead of keeping its unwrapped min-content width.
            let text_selector = SharedString::from(format!("{id}-code-text-{run_ix}"));
            let chip_selector = SharedString::from(format!("{id}-code-{run_ix}"));
            let child = div()
                .min_w_0()
                .max_w_full()
                .min_h(px(chip_min_h))
                .flex()
                .items_center()
                .gap_1()
                .px(px(6.))
                .py(px(chip_py))
                .when(file, |d| d.child(crate::activity::file_icon(&text, 14.)))
                .child(
                    div()
                        .debug_selector(move || text_selector.to_string())
                        .min_w_0()
                        .flex_shrink_1()
                        .child(styled.into_any_element()),
                )
                .into_any_element();
            let child = if let Some(selected) = selected {
                selected.wrap(text.clone().into(), layout, child)
            } else {
                child
            };
            children.push(
                div()
                    .id(chip_selector.clone())
                    .debug_selector(move || chip_selector.to_string())
                    .min_w_0()
                    .max_w_full()
                    .rounded(px(6.))
                    .bg(style
                        .search
                        .map(search::search_background)
                        .unwrap_or_else(|| content(0.08)))
                    .font_family(crate::fonts::mono())
                    .text_size(px(font_size * 0.8))
                    .line_height(px(chip_line))
                    .text_left()
                    .text_color(content(1.))
                    .when_some(hovered_selection, |d, selection| {
                        let text = SharedString::from(text.clone());
                        d.on_hover(move |hovered, window, cx| {
                            selection.hover_span(text.clone(), *hovered, window, cx)
                        })
                    })
                    .when(file, |d| {
                        let path = style.link.clone().unwrap_or_else(|| text.clone());
                        let menu_path = path.clone();
                        let chip_source = source_cwd.map(str::to_owned);
                        d.cursor(gpui::CursorStyle::PointingHand)
                            .hover(|s| s.bg(content(0.13)))
                            .on_click(move |event, window, cx| {
                                if activate_link(event, clicked_selection.as_ref()) {
                                    open_link(&path, chip_source.as_deref(), window, cx)
                                }
                            })
                            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                link_menu(&menu_path, event.position, window, cx);
                                cx.stop_propagation();
                            })
                    })
                    .child(child)
                    .into_any_element(),
            );
            offset += run.text.len();
            continue;
        }
        for (part_ix, part) in run.text.split_inclusive(char::is_whitespace).enumerate() {
            let text = part.trim_end_matches(char::is_whitespace);
            if !text.is_empty() {
                let alpha = if style.link.is_some() {
                    1.
                } else {
                    let value = fade.map_or(1., |fade| fade.opacity(word));
                    word += 1;
                    value
                };
                let color = if style.link.is_some() {
                    accent_color()
                } else if style.bold || style.italic {
                    content(tone.strong())
                } else {
                    content(tone.prose())
                };
                let base_opacity = color.a;
                let mut opaque_color = color;
                opaque_color.a = 1.;
                let highlight = HighlightStyle {
                    color: Some(opaque_color),
                    background_color: style.search.map(search::search_background),
                    fade_out: Some(1. - base_opacity),
                    font_weight: style.bold.then_some(FontWeight::SEMIBOLD),
                    font_style: style.italic.then_some(FontStyle::Italic),
                    strikethrough: style.strikethrough.then_some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                };
                let link = style.link.clone();
                let menu_link = link.clone();
                let styled =
                    StyledText::new(text.to_owned()).with_highlights([(0..text.len(), highlight)]);
                let layout = styled.layout().clone();
                let child = styled.into_any_element();
                let selected = selection.as_ref().map(|s| {
                    let selected = s.offset(offset);
                    if link.is_some() {
                        selected.with_cursor(gpui::CursorStyle::PointingHand)
                    } else {
                        selected
                    }
                });
                let clicked_selection = selected.clone();
                let child = if let Some(selected) = selected {
                    selected.wrap(text.to_owned().into(), layout, child)
                } else {
                    child
                };
                children.push(
                    div()
                        .id(SharedString::from(format!("{id}-{run_ix}-{part_ix}")))
                        .debug_selector(move || format!("rich-prose-{run_ix}-{part_ix}"))
                        .min_w_0()
                        .max_w_full()
                        .text_size(px(font_size))
                        .line_height(px(prose_line))
                        .opacity(alpha)
                        .when(link.is_some(), |d| {
                            d.cursor(gpui::CursorStyle::PointingHand)
                        })
                        .child(child)
                        .on_click({
                            let link_source = source_cwd.map(str::to_owned);
                            move |event, window, cx| {
                                if let Some(url) = &link
                                    && activate_link(event, clicked_selection.as_ref())
                                {
                                    open_link(url, link_source.as_deref(), window, cx);
                                }
                            }
                        })
                        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            if let Some(url) = &menu_link {
                                link_menu(url, event.position, window, cx);
                                cx.stop_propagation();
                            }
                        })
                        .into_any_element(),
                );
            }
            offset += part.len();
            if part.ends_with('\n') {
                children.push(div().w_full().h(px(0.)).into_any_element());
            } else if part.len() > text.len() {
                children.push(div().w(px(font_size * 0.25)).h(px(1.)).into_any_element());
            }
        }
    }
    div()
        .id(id)
        .role(Role::Label)
        .aria_label(runs.iter().map(|run| run.text.as_str()).collect::<String>())
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .when(align == TableAlign::Center, |d| d.justify_center())
        .when(align == TableAlign::Right, |d| d.justify_end())
        .children(children)
        .into_any_element()
}
fn is_file_chip(text: &str) -> bool {
    !text.chars().any(char::is_whitespace)
        && text
            .rsplit('/')
            .next()
            .is_some_and(|name| name.contains('.'))
}
/// Bind preview links to their document, independent of the focused pane.
pub(crate) fn resolve_file_links(row: &mut MarkdownRow, base: &str) {
    fn resolve(runs: &mut [InlineRun], base: &str) {
        for run in runs {
            let target =
                run.style.link.clone().or_else(|| {
                    (run.style.code && is_file_chip(&run.text)).then(|| run.text.clone())
                });
            if let Some(target) = target
                && !target.starts_with('#')
                && !target.starts_with("mailto:")
                && (!target.contains("://") || target.starts_with("file://"))
            {
                let (path, location) = crate::file_editor::file_location(&target, base);
                run.style.link = Some(location.map_or_else(
                    || path.clone(),
                    |(line, col)| format!("{path}:{line}:{col}"),
                ));
            }
        }
    }
    row.source_cwd = Some(base.to_owned());
    match &mut row.part {
        Part::Text { runs, .. } => resolve(runs, base),
        Part::Table { cells, .. } => {
            for runs in cells.iter_mut().flatten() {
                resolve(runs, base);
            }
        }
        _ => {}
    }
}

fn open_link(url: &str, source_cwd: Option<&str>, window: &mut Window, cx: &mut App) {
    let lower = url.to_ascii_lowercase();
    let is_web_or_mail = lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:");
    let source_is_remote =
        source_cwd.is_some_and(|src| src.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX));
    // Match `file:` / `remote://` case-insensitively so mixed-case `FiLe://` URLs
    // never bypass `OpenPath` and fall through to macOS `NSURL` (`cx.open_url`).
    let file = !lower.starts_with("mailto:")
        && (!url.contains("://")
            || lower.starts_with("file:")
            || lower.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX)
            || (source_is_remote && !is_web_or_mail));
    if url.starts_with('#') {
        // An in-page anchor has nowhere to go in a transcript or a preview.
    } else if file {
        let action = match source_cwd {
            Some(src) => crate::file_editor::OpenPath::scoped(url, src),
            None => crate::file_editor::OpenPath::new(url),
        };
        window.dispatch_action(Box::new(action), cx);
    } else {
        // Web, mail and any other scheme (an app's deep link) are the system's.
        cx.open_url(url);
    }
}

pub(crate) fn body(
    row: &MarkdownRow,
    id: SharedString,
    tone: Tone,
    fade: Option<&crate::reveal::WordFades>,
    now: Instant,
) -> AnyElement {
    body_selected(row, id, tone, fade, now, None, None)
}
pub(crate) fn body_selected(
    row: &MarkdownRow,
    id: SharedString,
    tone: Tone,
    fade: Option<&crate::reveal::WordFades>,
    now: Instant,
    selection: Option<TextSelection>,
    prepared: Option<&PreparedRow>,
) -> AnyElement {
    // Share one logical row across its styled fragments. Selection boundaries
    // then span inline code and formatting without scanning transcript history.
    let selection = selection.map(|selection| {
        selection.with_text(prepared.map_or_else(
            || selection_text(row).into(),
            |prepared| prepared.selection.clone(),
        ))
    });
    let mut body = div()
        .w_full()
        .min_w_0()
        .text_size(px(14.))
        .line_height(px(24.));
    match &row.part {
        Part::Text { runs, heading } => {
            let mut runs = std::borrow::Cow::Borrowed(runs.as_slice());
            if *heading > 0 && prepared.and_then(|p| p.inline.as_ref()).is_none() {
                for run in runs.to_mut() {
                    run.style.bold = true;
                }
            }
            let heading = if tone == Tone::Work { 0 } else { *heading };
            if heading > 0 {
                body = body
                    .text_size(px(match heading {
                        1 => 22.,
                        2 => 18.,
                        _ => 16.,
                    }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(if heading == 1 { 30. } else { 27. }));
            }
            body.child(inline_selected(
                &runs,
                id,
                tone,
                fade,
                now,
                row.word_start,
                match heading {
                    1 => 22.,
                    2 => 18.,
                    0 => 14.,
                    _ => 16.,
                },
                TableAlign::Left,
                selection,
                prepared.and_then(|prepared| prepared.inline.as_ref()),
                row.source_cwd.as_deref(),
            ))
            .into_any_element()
        }
        Part::Rule => body
            .py_2()
            .child(div().w_full().h(px(1.)).bg(content(0.1)))
            .into_any_element(),
        // Only the transcript can draw a session's visuals; elsewhere the
        // caption stands in for it.
        Part::Visual { caption, .. } => body
            .text_color(content(0.5))
            .child(if caption.is_empty() {
                "Visual".to_owned()
            } else {
                caption.clone()
            })
            .into_any_element(),
        Part::Table {
            cells,
            columns,
            align,
            header,
            last,
        } => {
            let min_table_width: f32 = columns.iter().map(|col| col.min).sum();
            body.id(id.clone())
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .rounded_t(px(if *header { 10. } else { 0. }))
                .rounded_b(px(if *last { 10. } else { 0. }))
                .border_1()
                .border_color(content(0.1))
                .bg(content(0.06))
                .child(
                    div()
                        .w_full()
                        .min_w(px(min_table_width))
                        .flex()
                        .flex_col()
                        .children(cells.iter().enumerate().map(|(ix, cells)| {
                            div()
                                .w_full()
                                .flex()
                                .when(ix > 0 || !*header, |d| {
                                    d.border_t_1().border_color(content(0.05))
                                })
                                .children(columns.iter().enumerate().map(|(col, width)| {
                                    let cell =
                                        cells.get(col).map(Vec::as_slice).unwrap_or_default();
                                    let cell_align =
                                        align.get(col).copied().unwrap_or(TableAlign::Left);
                                    div()
                                        .debug_selector(move || format!("table-cell-{ix}-{col}"))
                                        .w(px(width.preferred))
                                        .min_w(px(width.min))
                                        .flex_grow(width.preferred)
                                        .flex_shrink(if width.preferred > width.min {
                                            1.
                                        } else {
                                            0.
                                        })
                                        .overflow_hidden()
                                        .px(px(10.))
                                        .py_2()
                                        .text_size(px(12.))
                                        .line_height(px(18.))
                                        .when(*header && ix == 0, |d| {
                                            d.font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .when(cell_align == TableAlign::Center, |d| {
                                            d.text_center()
                                        })
                                        .when(cell_align == TableAlign::Right, |d| {
                                            d.text_right()
                                        })
                                        .child(inline_selected(
                                            cell,
                                            format!("{id}-{ix}-{col}").into(),
                                            tone,
                                            None,
                                            now,
                                            0,
                                            12.,
                                            cell_align,
                                            selection.as_ref().map(|selection| {
                                                selection.offset(table_offset(&row.part, ix, col))
                                            }),
                                            None,
                                            row.source_cwd.as_deref(),
                                        ))
                                }))
                        })),
                )
                .into_any_element()
        }
        Part::Code { .. } => body.into_any_element(),
        Part::Mermaid { fence } => body
            .child(mermaid::Diagram {
                id,
                fence: fence.clone(),
                selection,
            })
            .into_any_element(),
        Part::Image { url, alt } => body
            .child(media::MarkdownImage {
                id,
                url: url.clone(),
                alt: alt.clone(),
                source_cwd: row.source_cwd.clone(),
            })
            .into_any_element(),
    }
}

pub(crate) fn code_lines(
    fence: &Fence,
    range: Range<usize>,
    highlighted: Option<&HighlightedDocument>,
    query: &str,
    current: bool,
) -> Div {
    code_lines_selected(fence, range, highlighted, query, current, None)
}
pub(crate) fn code_lines_selected(
    fence: &Fence,
    range: Range<usize>,
    highlighted: Option<&HighlightedDocument>,
    query: &str,
    current: bool,
    selection: Option<TextSelection>,
) -> Div {
    let selection = selection.map(|selection| {
        selection.with_text(
            range
                .clone()
                .map(|ix| fence.code[fence.lines[ix].clone()].to_owned())
                .collect::<Vec<_>>()
                .join("\n")
                .into(),
        )
    });
    let start = range.start;
    let longest = fence
        .lines
        .iter()
        .map(|r| fence.code[r.clone()].chars().count())
        .max()
        .unwrap_or(0);
    div()
        .w(px(longest as f32 * 7.3 + 48.))
        .min_w_full()
        .flex()
        .flex_col()
        .children(range.map(|ix| {
            let line = &fence.code[fence.lines[ix].clone()];
            let styles = highlighted
                .and_then(|h| h.lines.get(ix))
                .into_iter()
                .flatten()
                .map(|span| {
                    (
                        span.range.clone(),
                        HighlightStyle {
                            color: Some(rgb(span.color).into()),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            let styles = mark_styles(line, styles, query, current);
            let text: SharedString = if line.is_empty() {
                " ".into()
            } else {
                line.to_owned().into()
            };
            let styled = StyledText::new(text.clone()).with_highlights(styles);
            let layout = styled.layout().clone();
            let child = styled.into_any_element();
            let child = if let Some(selection) = selection.as_ref() {
                let offset = (start..ix).map(|line| fence.lines[line].len() + 1).sum();
                selection.offset(offset).wrap(text, layout, child)
            } else {
                child
            };
            div()
                .flex()
                .min_w_full()
                .line_height(px(20.))
                .text_size(px(12.))
                .font_family(crate::fonts::mono())
                .when(fence.numbered, |d| {
                    d.child(
                        div()
                            .w(px(24.))
                            .mr_2()
                            .flex_shrink_0()
                            .text_right()
                            .text_size(px(10.))
                            .text_color(content(0.35))
                            .child((ix + fence.start_line).to_string()),
                    )
                })
                .when(!fence.numbered, |d| d.pl(px(10.)))
                .child(child)
        }))
}

fn table_offset(part: &Part, row: usize, col: usize) -> usize {
    let Part::Table { cells, .. } = part else {
        return 0;
    };
    cells
        .iter()
        .take(row)
        .map(|row| {
            row.iter().map(|cell| runs_text(cell).len()).sum::<usize>()
                + row.len().saturating_sub(1)
                + 1
        })
        .sum::<usize>()
        + cells[row]
            .iter()
            .take(col)
            .map(|cell| runs_text(cell).len() + 1)
            .sum::<usize>()
}
fn runs_text(runs: &[InlineRun]) -> String {
    let rich = runs.iter().any(|run| run.style.code);
    runs.iter()
        .map(|run| {
            format!(
                "{}{}",
                if rich {
                    String::new()
                } else {
                    run.style.task.as_ref().map_or(String::new(), |task| {
                        if task.checked {
                            "☑ ".into()
                        } else {
                            "☐ ".into()
                        }
                    })
                },
                run.text
            )
        })
        .collect()
}
pub(crate) fn selection_text(row: &MarkdownRow) -> String {
    match &row.part {
        Part::Text { runs, .. } => runs_text(runs),
        Part::Table { cells, .. } => cells
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| runs_text(cell))
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => row_text(row),
    }
}

#[cfg(test)]
mod file_link_tests {
    use super::*;
    use crate::markdown_model::InlineStyle;
    #[test]
    fn preview_links_keep_their_document_base_and_display_text() {
        let runs = vec![
            InlineRun {
                text: "source".into(),
                style: InlineStyle {
                    link: Some("../main.rs:5".into()),
                    ..Default::default()
                },
            },
            InlineRun {
                text: "src/lib.rs".into(),
                style: InlineStyle {
                    code: true,
                    ..Default::default()
                },
            },
            InlineRun {
                text: "web".into(),
                style: InlineStyle {
                    link: Some("https://example.com".into()),
                    ..Default::default()
                },
            },
        ];
        let mut row = rows(&Block::Paragraph { runs }).remove(0);
        resolve_file_links(&mut row, "/project/docs");
        let Part::Text { runs, .. } = row.part else {
            panic!()
        };
        assert_eq!(runs[0].text, "source");
        assert_eq!(runs[0].style.link.as_deref(), Some("/project/main.rs:5:1"));
        assert_eq!(runs[1].text, "src/lib.rs");
        assert_eq!(
            runs[1].style.link.as_deref(),
            Some("/project/docs/src/lib.rs")
        );
        assert_eq!(runs[2].style.link.as_deref(), Some("https://example.com"));
    }
}

#[cfg(test)]
mod fence_highlight_tests {
    use super::Fence;
    use crate::syntax::{HighlightRequest, highlight};

    #[test]
    fn prose_fences_do_not_carry_regex_or_string_colors_after_paths() {
        let source = "Don't open ~/Library, or docs/ROADMAP.md.\nThe owner's next step.\n";
        for tag in ["", "text", "plaintext", "txt"] {
            let fence = Fence::new(tag, source);
            assert_eq!(fence.language, "text");
            let result = highlight(HighlightRequest {
                source,
                path: None,
                fence_tag: Some(&fence.language),
            })
            .unwrap();
            assert_eq!(result.lines.len(), 2);
            for line in result.lines {
                assert!(!line.is_empty());
                assert!(line.iter().all(|span| span.color == 0xD4D4D4));
            }
        }
        assert_eq!(Fence::new("javascript", source).language, "javascript");
    }
}

#[cfg(test)]
mod rich_wrap_tests {
    use super::*;
    use crate::markdown_model::InlineStyle;
    use gpui::{Context, TestAppContext};

    struct Fixture;
    impl gpui::Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let runs = vec![
                InlineRun {
                    text: "メモには".into(),
                    style: InlineStyle::default(),
                },
                InlineRun {
                    text: "example".into(),
                    style: InlineStyle {
                        code: true,
                        ..Default::default()
                    },
                },
                InlineRun {
                    text: "午後は近所を散歩してから部屋に戻り夕方まで穏やかな時間を過ごしました"
                        .repeat(4),
                    style: InlineStyle::default(),
                },
            ];
            div()
                .w(px(220.))
                .debug_selector(|| "rich-wrap".into())
                .child(rich_inline(
                    &runs,
                    "fixture".into(),
                    Tone::Normal,
                    None,
                    Instant::now(),
                    0,
                    14.,
                    TableAlign::Left,
                    None,
                    None,
                ))
        }
    }
    #[gpui::test]
    fn cjk_prose_with_inline_code_wraps_within_column(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| cx.new(|_| Fixture))
                .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let bounds = visual.debug_bounds("rich-wrap").unwrap();
        let prose = visual.debug_bounds("rich-prose-2-0").unwrap();
        assert!(
            prose.right() <= bounds.right(),
            "prose {prose:?} exceeds {bounds:?}"
        );
        assert!(
            prose.size.height > px(24.),
            "long prose did not wrap: {prose:?}"
        );
    }

    struct CodeWrapFixture {
        width: f32,
        text: String,
    }
    impl gpui::Render for CodeWrapFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let runs = vec![InlineRun {
                text: self.text.clone(),
                style: InlineStyle {
                    code: true,
                    ..Default::default()
                },
            }];
            div()
                .w(px(self.width))
                .debug_selector(|| "code-wrap".into())
                .child(rich_inline(
                    &runs,
                    "chip".into(),
                    Tone::Normal,
                    None,
                    Instant::now(),
                    0,
                    12.,
                    TableAlign::Left,
                    None,
                    None,
                ))
        }
    }

    #[gpui::test]
    fn long_inline_code_chip_wraps_inside_narrow_column(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|_| CodeWrapFixture {
                    width: 150.,
                    text: "agent-plan/deepseek-v4-1-flash-1214-261214".into(),
                })
            })
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let container = visual.debug_bounds("code-wrap").unwrap();
        let chip = visual.debug_bounds("chip-code-0").unwrap();
        let text = visual.debug_bounds("chip-code-text-0").unwrap();
        assert!(
            chip.right() <= container.right() + px(0.5),
            "chip {chip:?} exceeds container {container:?}"
        );
        assert!(
            text.right() <= chip.right() + px(0.5),
            "code text {text:?} overflows chip {chip:?}"
        );
        assert!(
            chip.size.height > px(24.),
            "long inline code chip did not wrap: {chip:?}"
        );
    }

    #[gpui::test]
    fn short_inline_code_chip_hugs_text_without_stretching(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|_| CodeWrapFixture {
                    width: 400.,
                    text: "responses".into(),
                })
            })
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let chip = visual.debug_bounds("chip-code-0").unwrap();
        assert!(
            chip.size.width < px(120.),
            "short inline code chip stretched unexpectedly: {chip:?}"
        );
        assert!(
            chip.size.height <= px(22.),
            "short table inline code chip wrapped unnecessarily: {chip:?}"
        );
    }

    #[gpui::test]
    fn long_file_chip_wraps_beside_icon_without_overflow(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|_| CodeWrapFixture {
                    width: 150.,
                    text: "crates/monocode-gpui/src/transcript/selection.rs".into(),
                })
            })
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let container = visual.debug_bounds("code-wrap").unwrap();
        let chip = visual.debug_bounds("chip-code-0").unwrap();
        let text = visual.debug_bounds("chip-code-text-0").unwrap();
        assert!(
            chip.right() <= container.right() + px(0.5),
            "file chip {chip:?} exceeds container {container:?}"
        );
        assert!(
            text.right() <= chip.right() + px(0.5),
            "file chip text {text:?} overflows chip {chip:?}"
        );
        assert!(
            chip.size.height > px(24.),
            "long file chip did not wrap: {chip:?}"
        );
    }

    const MAGPIE_TABLE_MD: &str = "\
## 二、`magpie-agent-plan` 当前可用模型 (DevInfra 网关 · 共 12 个)

均同时支持 `responses` + `messages` 与视觉输入；预估倍率取自方舟 `ListAgentPlanVirtualModelID` 的 `DisplayFactor`
（最终扣费按实际输入/输出/缓存实时折算 USD，预估倍率仅供参考）：

| Magpie 模型 ID | 展示名 | 预估倍率 | 上下文 / 最大输出 | 思考档位 | 实时负载 |
| --- | --- | ---: | --- | --- | --- |
| `agent-plan/deepseek-v4-1-flash-1214-261214` | DS 1214 | **0.6x** | 1M / 393k | none/low/high/max | 中 |
| `agent-plan/doubao-seed-2-1-lite-260915` | Seed 2.1 Lite | **1.0x** | 1M / 262k | none/minimal/low/medium/high/xhigh/max | 低 |
| `agent-plan/doubao-seed-2-2-turbo-261215` | Seed 2.2 Turbo | **1.7x** | 1M / 262k | none/low/high/max | 低 |
| `agent-plan/coze-2-2-turbo-261215` | coze-2.2-turbo | **1.7x** | 1M / 262k | none/low/high/max | 低 |
| `agent-plan/doubao-seed-evolving-latest-version` | Seed Evolving | **1.7x** | 1M / 262k | none/low/high/max | 低 |
| `agent-plan/kimi-k3-1-pro-261024` | Kimi K3.1 Pro | **11.0x** | 1M / 1M | low/high/max | 中 |
| `agent-plan/glm-5-4-261123` | GLM-5.4 | **11.5x** | 1M / 131k | low/high/max | 中 |
| `agent-plan/ark-code-latest` | Auto 路由 | 按实际路由模型 | 128k / 8k | low/medium/high | — |
| `agent-plan/gpt-6-2-sol-261117` | GPT-6.2 Sol | 接口未公布* | 1.05M / 128k | low/medium/high/xhigh/max | — |
| `agent-plan/gpt-6-2-astra-261117` | GPT-6.2 Astra | 接口未公布* | 1.05M / 128k | low/medium/high/xhigh/max | — |
| `agent-plan/gpt-6-1-sol-260929` | GPT-6.1 Sol | 接口未公布* | 1.05M / 128k | low/medium/high/xhigh/max | — |
| `agent-plan/gpt-6-astra-260903` | GPT-6 Astra | 接口未公布* | 1.05M / 128k | low/medium/high/xhigh/max | — |
";

    #[test]
    fn table_column_widths_stay_compact_for_short_columns_and_account_for_cjk_and_code() {
        let tree = crate::markdown_model::parse_full(MAGPIE_TABLE_MD);
        let table = tree
            .blocks
            .iter()
            .find_map(|b| matches!(b.block, Block::Table { .. }).then_some(&b.block))
            .expect("table block");
        let table_rows = rows(table);
        let Part::Table { columns, .. } = &table_rows[0].part else {
            panic!("expected Part::Table");
        };
        assert_eq!(columns.len(), 6);
        // Col 0 holds 46-char inline code IDs; Col 5 holds 4-char CJK header + 1-char load.
        assert!(
            columns[0].preferred >= 290.,
            "code column preferred too small: {:?}",
            columns[0]
        );
        assert!(
            columns[3].preferred >= 110.,
            "CJK header column underestimated: {:?}",
            columns[3]
        );
        assert!(
            columns[5].preferred <= 90.,
            "short load column should not bloat to 160px: {:?}",
            columns[5]
        );
        let total_min: f32 = columns.iter().map(|c| c.min).sum();
        assert!(
            total_min <= 786.,
            "compact 6-column table min width {total_min} should fit standard 786px reading column"
        );
    }

    #[gpui::test]
    fn transcript_table_code_chips_stay_inside_cells_with_selection(cx: &mut TestAppContext) {
        use crate::transcript::TranscriptView;
        use monocode_core::transcript::Row;
        for pane_width in [860., 1240.] {
            let window = cx.update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            gpui::point(px(0.), px(0.)),
                            gpui::size(px(pane_width), px(720.)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| TranscriptView::new()),
                )
                .unwrap()
            });
            window
                .update(cx, |view, _, cx| {
                    view.patch(
                        0,
                        vec![Row {
                            role: "assistant".into(),
                            text: MAGPIE_TABLE_MD.into(),
                            first: true,
                            sent_at: None,
                        }],
                        cx,
                    );
                })
                .unwrap();
            let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
            visual.run_until_parked();
            visual.refresh().unwrap();
            let bounds = |visual: &mut gpui::VisualTestContext, selector: String| {
                let selector: &'static str = Box::leak(selector.into_boxed_str());
                visual.debug_bounds(selector)
            };
            let table_ix = (0..8)
                .find(|k| bounds(visual, format!("md-{k}-1-0-code-0")).is_some())
                .unwrap_or_else(|| panic!("missing table code chip at pane {pane_width}"));
            for row_ix in 1..=12 {
                let c0 = bounds(visual, format!("table-cell-{row_ix}-0"))
                    .unwrap_or_else(|| panic!("missing cell ({row_ix}, 0) at pane {pane_width}"));
                let c1 = bounds(visual, format!("table-cell-{row_ix}-1")).unwrap();
                let c5 = bounds(visual, format!("table-cell-{row_ix}-5")).unwrap();
                assert!(
                    c0.right() <= c1.left() + px(0.5),
                    "row {row_ix} col 0 {c0:?} overlaps col 1 {c1:?} at pane {pane_width}"
                );
                assert!(
                    c0.size.width > c5.size.width * 2.,
                    "code ID column {c0:?} should be much wider than short load column {c5:?} at pane {pane_width}"
                );
                let chip = bounds(visual, format!("md-{table_ix}-{row_ix}-0-code-0"))
                    .unwrap_or_else(|| panic!("missing chip row {row_ix} at pane {pane_width}"));
                let text = bounds(visual, format!("md-{table_ix}-{row_ix}-0-code-text-0"))
                    .unwrap_or_else(|| {
                        panic!("missing chip text row {row_ix} at pane {pane_width}")
                    });
                assert!(
                    chip.right() <= c0.right() + px(0.5),
                    "row {row_ix} chip {chip:?} overflows cell {c0:?} at pane {pane_width}"
                );
                assert!(
                    text.right() <= chip.right() + px(0.5),
                    "row {row_ix} code text {text:?} overflows chip {chip:?} at pane {pane_width}"
                );
            }
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "Requires Metal; writes PNGs to MONOCODE_SHOTS_DIR"]
    fn table_inline_code_shots() {
        use crate::transcript::TranscriptView;
        use monocode_core::transcript::Row;
        let Some(directory) = std::env::var_os("MONOCODE_SHOTS_DIR") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        let label = std::env::var("MONOCODE_SHOTS_LABEL").unwrap_or_else(|_| "after".into());
        std::fs::create_dir_all(&directory).unwrap();
        let preferences = crate::settings::Preferences {
            native_locale: Some("zh-CN".into()),
            theme: "dark".into(),
            ..Default::default()
        };
        crate::i18n::configure(&preferences);
        crate::theme::configure(&preferences, false);
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_apple::AppleTextSystem::new()),
            Arc::new(crate::assets::Assets),
            || {
                Ok(Some(Box::new(
                    gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                )))
            },
        );
        cx.allow_parking();
        cx.update(|cx| {
            cx.set_global(preferences);
            cx.set_reduce_motion(true);
        });
        let draw = |cx: &mut gpui::HeadlessAppContext, window: gpui::AnyWindowHandle| {
            for _ in 0..8 {
                cx.run_until_parked();
                cx.update_window(window, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            }
        };
        for (name, pane_width) in [("narrow", 900.), ("wide", 1240.)] {
            let mut handle = None;
            let window = cx
                .open_window(gpui::size(px(pane_width), px(780.)), |_, cx| {
                    let view = cx.new(|_| TranscriptView::new());
                    handle = Some(view.clone());
                    view
                })
                .unwrap();
            let view = handle.unwrap();
            cx.update(|cx| {
                view.update(cx, |view, cx| {
                    view.patch(
                        0,
                        vec![Row {
                            role: "assistant".into(),
                            text: MAGPIE_TABLE_MD.into(),
                            first: true,
                            sent_at: None,
                        }],
                        cx,
                    );
                });
            });
            draw(&mut cx, window.into());
            cx.capture_screenshot(window.into())
                .unwrap()
                .save(directory.join(format!("table-{name}-{label}.png")))
                .unwrap();
        }
    }
}
