//! Private Notebook view and its GPUI platform text-input editor.
use crate::notebook::{self, BOLD, Document, Error, ITALIC, Note, Notebook, Span};
use crate::{BG, LINE, Page, Studio, button, panel, small, title};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, FontStyle, FontWeight, GlobalElementId, LayoutId, MouseButton,
    Pixels, Point, ScrollHandle, SharedString, Style, TextAlign, TextRun, UTF16Selection, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, rgb, rgba, size,
};
use gpui::{Div, Subscription, Task};
use std::{collections::BTreeMap, ops::Range, path::PathBuf, time::Duration};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

actions!(
    aether_notebook,
    [
        Backspace,
        BackspaceWord,
        Delete,
        Enter,
        Left,
        Right,
        Up,
        Down,
        Home,
        End,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectHome,
        SelectEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        ToggleBold,
        ToggleItalic,
        SaveNote,
        HideNotebook
    ]
);

#[derive(Clone)]
struct Edit {
    text: SharedString,
    spans: Vec<Span>,
    typing: Option<u8>,
    anchor: usize,
    caret: usize,
}
struct Line {
    offset: usize,
    top: Pixels,
    layout: WrappedLine,
}

pub(crate) struct Editor {
    pub focus: FocusHandle,
    pub text: SharedString,
    pub multiline: bool,
    plain_limit: Option<usize>,
    pub width: Pixels,
    pub bottom_pad: Pixels,
    spans: Vec<Span>,
    typing: Option<u8>,
    pub scroll: ScrollHandle,
    anchor: usize,
    caret: usize,
    mark: Option<Range<usize>>,
    composing_from: Option<Edit>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    dragging: bool,
    reveal: bool,
    lines: Vec<Line>,
    origin: Point<Pixels>,
    row: Pixels,
}
impl Editor {
    pub fn new(multiline: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: "".into(),
            multiline,
            plain_limit: None,
            width: px(800.),
            bottom_pad: px(if multiline { 70. } else { 0. }),
            spans: vec![],
            typing: None,
            scroll: ScrollHandle::new(),
            anchor: 0,
            caret: 0,
            mark: None,
            composing_from: None,
            undo: vec![],
            redo: vec![],
            dragging: false,
            reveal: false,
            lines: vec![],
            origin: point(px(0.), px(0.)),
            row: px(34.),
        }
    }
    pub(crate) fn plain(text: String, max_bytes: usize, cx: &mut Context<Self>) -> Self {
        Self::plain_field(text, max_bytes, true, cx)
    }

    pub(crate) fn plain_field(
        text: String,
        max_bytes: usize,
        multiline: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor = Self::new(multiline, cx);
        editor.plain_limit = Some(max_bytes);
        editor.width = px(620.);
        editor.bottom_pad = px(8.);
        editor.load(
            Document {
                text,
                spans: Vec::new(),
            },
            cx,
        );
        editor
    }

    fn load(&mut self, document: Document, cx: &mut Context<Self>) {
        self.text = document.text.into();
        self.spans = document.spans;
        self.typing = None;
        self.caret = 0;
        self.anchor = 0;
        self.mark = None;
        self.composing_from = None;
        self.undo.clear();
        self.redo.clear();
        self.lines.clear();
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }
    pub fn is_composing(&self) -> bool {
        self.mark.is_some()
    }
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
    fn snapshot(&self) -> Edit {
        Edit {
            text: self.text.clone(),
            spans: self.spans.clone(),
            typing: self.typing,
            anchor: self.anchor,
            caret: self.caret,
        }
    }
    fn remember(&mut self, prev: Edit) {
        self.undo.push(prev);
        let memory_limit =
            (4 * 1024 * 1024 / (self.text.len() + self.spans.len() * 32).max(1)).clamp(4, 80);
        if self.undo.len() > memory_limit {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    fn restore(&mut self, s: Edit, cx: &mut Context<Self>) {
        self.text = s.text;
        self.spans = s.spans;
        self.typing = s.typing;
        self.anchor = s.anchor;
        self.caret = s.caret;
        self.mark = None;
        self.composing_from = None;
        self.reveal = true;
        cx.notify();
    }
    fn prev(&self, i: usize) -> usize {
        GraphemeCursor::new(i, self.text.len(), true)
            .prev_boundary(&self.text, 0)
            .expect("full buffer is available")
            .unwrap_or(0)
    }
    fn next(&self, i: usize) -> usize {
        GraphemeCursor::new(i, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .expect("full buffer is available")
            .unwrap_or(self.text.len())
    }
    fn delete_graphemes(&mut self, backward: bool, cx: &mut Context<Self>) {
        let selection = self
            .mark
            .clone()
            .unwrap_or_else(|| deletion_range(&self.text, self.range(), backward));
        if !selection.is_empty() {
            self.replacement(selection, "", false, None, cx);
        }
    }
    fn delete_previous_word(&mut self, cx: &mut Context<Self>) {
        let selection = self
            .mark
            .clone()
            .unwrap_or_else(|| word_deletion_range(&self.text, self.range()));
        if !selection.is_empty() {
            self.replacement(selection, "", false, None, cx);
        }
    }
    fn goto(&mut self, i: usize, extend: bool, cx: &mut Context<Self>) {
        self.typing = None;
        self.caret = self.safe(i);
        if !extend {
            self.anchor = self.caret;
        }
        self.reveal = true;
        cx.notify();
    }
    fn safe(&self, mut i: usize) -> usize {
        i = i.min(self.text.len());
        while !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }
    fn utf16(&self, i: usize) -> usize {
        self.text[..self.safe(i)].encode_utf16().count()
    }
    fn utf8range(&self, r: Range<usize>) -> Range<usize> {
        utf16_range(&self.text, r)
    }
    fn replacement(
        &mut self,
        range: Range<usize>,
        value: &str,
        mark: bool,
        selection: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let s = value.replace("\r\n", "\n").replace('\r', "\n");
        let s = if self.multiline {
            s
        } else {
            s.replace('\n', " ")
        };
        if s.contains('\0')
            || self
                .plain_limit
                .is_some_and(|max| self.text.len() - range.len() + s.len() > max)
            || (!self.multiline
                && self.plain_limit.is_none()
                && self.text.chars().count() - self.text[range.clone()].chars().count()
                    + s.chars().count()
                    > notebook::MAX_TITLE_CHARS)
        {
            return;
        }
        let marks = if self.multiline {
            self.typing
                .unwrap_or_else(|| self.inherited_marks(range.start))
        } else {
            0
        };
        let Some(next) = self.document().replace(range.clone(), &s, marks) else {
            return;
        };
        if self.text[range.clone()] == s && !mark && self.mark.is_none() {
            self.goto(range.end, false, cx);
            return;
        }
        if mark {
            if self.composing_from.is_none() {
                self.composing_from = Some(self.snapshot());
            }
        } else {
            let prev = self
                .composing_from
                .take()
                .unwrap_or_else(|| self.snapshot());
            self.remember(prev);
        }
        self.text = next.text.into();
        self.spans = next.spans;
        let start = range.start;
        if mark && !s.is_empty() {
            self.mark = Some(start..start + s.len());
            if let Some(sel) = selection {
                self.anchor = start + utf16_index(&s, sel.start, false);
                self.caret = start + utf16_index(&s, sel.end, false);
            } else {
                self.anchor = start + s.len();
                self.caret = self.anchor;
            }
        } else {
            self.mark = None;
            self.anchor = start + s.len();
            self.caret = self.anchor;
        }
        self.reveal = true;
        cx.notify();
    }
    fn replace(&mut self, s: &str, cx: &mut Context<Self>) {
        self.replacement(
            self.mark.clone().unwrap_or_else(|| self.range()),
            s,
            false,
            None,
            cx,
        );
    }
    fn document(&self) -> Document {
        Document {
            text: self.text.to_string(),
            spans: self.spans.clone(),
        }
    }

    fn inherited_marks(&self, index: usize) -> u8 {
        let index = if index > 0 && self.text.as_bytes().get(index - 1) != Some(&b'\n') {
            index - 1
        } else {
            index
        };
        self.spans
            .get(self.spans.partition_point(|s| s.end <= index))
            .filter(|s| s.start <= index)
            .map_or(0, |s| s.marks)
    }

    fn mark_active(&self, mark: u8) -> bool {
        if self.range().is_empty() {
            self.typing
                .unwrap_or_else(|| self.inherited_marks(self.caret))
                & mark
                != 0
        } else {
            self.document().all_marked(self.range(), mark)
        }
    }

    fn format(&mut self, mark: u8, cx: &mut Context<Self>) {
        if !self.multiline || self.plain_limit.is_some() || self.is_composing() {
            return;
        }
        if self.range().is_empty() {
            self.typing = Some(
                self.typing
                    .unwrap_or_else(|| self.inherited_marks(self.caret))
                    ^ mark,
            );
        } else if let Some(next) = self.document().toggle(self.range(), mark) {
            self.remember(self.snapshot());
            self.spans = next.spans;
        }
        cx.notify();
    }

    fn undo_once(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(prev, cx);
        }
    }

    fn redo_once(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(next, cx);
        }
    }

    fn pos(&self, offset: usize) -> Option<Point<Pixels>> {
        let line = self.lines.iter().rev().find(|line| line.offset <= offset)?;
        let local = line
            .layout
            .position_for_index((offset - line.offset).min(line.layout.len()), self.row)?;
        Some(self.origin + point(local.x, local.y + line.top))
    }
    fn hit(&self, pos: Point<Pixels>) -> usize {
        let p = pos - self.origin;
        let Some(line) = self
            .lines
            .iter()
            .rev()
            .find(|l| l.top <= p.y)
            .or_else(|| self.lines.first())
        else {
            return 0;
        };
        if p.y < px(0.) {
            return 0;
        }
        if p.y >= line.top + line.layout.size(self.row).height {
            // The scroll surface has bottom padding. Clicking in that area
            // should place the cursor after the text, not on the last line at X.
            return self.text.len();
        }
        let local = point(
            p.x.max(px(0.)),
            (p.y - line.top).clamp(px(0.), line.layout.size(self.row).height - px(1.)),
        );
        let index = line
            .layout
            .closest_index_for_position(local, self.row)
            .unwrap_or_else(|i| i);
        self.safe(line.offset + index)
    }
    fn vertical(&mut self, d: i32, extend: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.pos(self.caret) {
            let i = self.hit(point(p.x, p.y + self.row * d as f32 + px(2.)));
            self.goto(i, extend, cx);
        }
    }
    fn edge(&mut self, end: bool, extend: bool, cx: &mut Context<Self>) {
        let (start, stop) = self.text.split_at(self.caret);
        let i = if end {
            self.caret + stop.find('\n').unwrap_or(stop.len())
        } else {
            start.rfind('\n').map_or(0, |i| i + 1)
        };
        self.goto(i, extend, cx);
    }
    fn copy(&self, cx: &mut Context<Self>) {
        if self.anchor != self.caret {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text[self.range()].to_owned(),
            ))
        }
    }
}
fn utf16_index(s: &str, target: usize, round_up: bool) -> usize {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        let next = units + c.len_utf16();
        if next > target {
            return if round_up && target > units {
                i + c.len_utf8()
            } else {
                i
            };
        }
        units = next;
    }
    s.len()
}

fn utf16_range(s: &str, range: Range<usize>) -> Range<usize> {
    let start = range.start.min(range.end);
    let end = range.start.max(range.end);
    utf16_index(s, start, false)..utf16_index(s, end, start != end)
}

fn word_deletion_range(s: &str, selection: Range<usize>) -> Range<usize> {
    let char_range = deletion_range(s, selection.clone(), true);
    let caret = selection.end;
    if !selection.is_empty() || caret == 0 || char_range.end != caret {
        return char_range;
    }
    let prefix = &s[..caret];
    let line_start = prefix.rfind(['\r', '\n']).map_or(0, |i| i + 1);
    // At the start of a line, merge the line without also removing text
    // of the preceding paragraph. Otherwise skip spaces before the caret.
    if line_start == caret {
        return char_range;
    }
    let line = &prefix[line_start..];
    let token_start = line
        .split_word_bound_indices()
        .rev()
        .find(|(_, word)| !word.chars().all(char::is_whitespace))
        .map_or(line_start, |(i, _)| line_start + i);
    deletion_range(s, token_start..caret, true)
}

fn deletion_range(s: &str, selection: Range<usize>, backward: bool) -> Range<usize> {
    let cursor = |i| GraphemeCursor::new(i, s.len(), true);
    let prev = |i| {
        cursor(i)
            .prev_boundary(s, 0)
            .expect("full buffer is available")
            .unwrap_or(0)
    };
    let next = |i| {
        cursor(i)
            .next_boundary(s, 0)
            .expect("full buffer is available")
            .unwrap_or(s.len())
    };
    let boundary = |i| {
        cursor(i)
            .is_boundary(s, 0)
            .expect("full buffer is available")
    };
    if selection.is_empty() && boundary(selection.start) {
        return if backward {
            prev(selection.start)..selection.start
        } else {
            selection.end..next(selection.end)
        };
    }
    // A shaped glyph or platform selection can put an endpoint between the
    // code points of one user-perceived character. Delete the complete cluster.
    (if boundary(selection.start) {
        selection.start
    } else {
        prev(selection.start)
    })..(if boundary(selection.end) {
        selection.end
    } else {
        next(selection.end)
    })
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjust: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.utf8range(range);
        *adjust = Some(self.utf16(r.start)..self.utf16(r.end));
        self.text.get(r).map(str::to_owned)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let r = self.range();
        Some(UTF16Selection {
            range: self.utf16(r.start)..self.utf16(r.end),
            reversed: self.caret < self.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.mark
            .as_ref()
            .map(|r| self.utf16(r.start)..self.utf16(r.end))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.mark = None;
        if let Some(e) = self.composing_from.take() {
            self.remember(e);
        }
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        s: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = range
            .map(|r| self.utf8range(r))
            .or(self.mark.clone())
            .unwrap_or_else(|| self.range());
        self.replacement(r, s, false, None, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        s: &str,
        sel: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = range
            .map(|r| self.utf8range(r))
            .or(self.mark.clone())
            .unwrap_or_else(|| self.range());
        self.replacement(r, s, true, sel, cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let p = self.pos(self.utf8range(range).start)?;
        Some(Bounds::new(p, size(px(2.), self.row)))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16(self.hit(p)))
    }
}

struct Surface(Entity<Editor>);
impl IntoElement for Surface {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for Surface {
    type RequestLayoutState = Vec<Line>;
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Vec<Line>) {
        let e = self.0.read(cx);
        let sty = w.text_style();
        let width = e.width.max(px(100.));
        let row = w.line_height();
        let mut top = px(0.);
        let mut offset = 0;
        let mut lines = vec![];
        for part in e.text.split('\n') {
            let text: SharedString = part.to_owned().into();
            let run = TextRun {
                len: text.len(),
                font: sty.font(),
                color: sty.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let mut runs = Vec::new();
            let end = offset + part.len();
            let mut cursor = offset;
            for span in e
                .spans
                .iter()
                .skip(e.spans.partition_point(|span| span.end <= offset))
            {
                if span.start >= end {
                    break;
                }
                let start = span.start.max(offset);
                let stop = span.end.min(end);
                if cursor < start {
                    let mut plain = run.clone();
                    plain.len = start - cursor;
                    runs.push(plain);
                }
                let mut marked = run.clone();
                marked.len = stop - start;
                if span.marks & BOLD != 0 {
                    marked.font.weight = FontWeight::BOLD;
                }
                if span.marks & ITALIC != 0 {
                    marked.font.style = FontStyle::Italic;
                }
                runs.push(marked);
                cursor = stop;
            }
            if cursor < end || runs.is_empty() {
                let mut plain = run;
                plain.len = end - cursor;
                runs.push(plain);
            }
            if let Ok(wrapped) = w.text_system().shape_text(
                text,
                sty.font_size.to_pixels(w.rem_size()),
                &runs,
                Some(width),
                None,
            ) && let Some(layout) = wrapped.into_iter().next()
            {
                let height = layout.size(row).height;
                lines.push(Line {
                    offset,
                    top,
                    layout,
                });
                top += height;
            } else {
                top += row;
            }
            offset += part.len() + 1;
        }
        let mut style = Style::default();
        style.size.width = width.into();
        style.size.height = (top + e.bottom_pad).into();
        (w.request_layout(style, [], cx), lines)
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Vec<Line>,
        _: &mut Window,
        _: &mut App,
    ) {
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        lines: &mut Vec<Line>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        let e = self.0.read(cx);
        let focus = e.focus.clone();
        let row = w.line_height();
        let s = e.range();
        let caret = e.caret;
        let mark = e.mark.clone();
        let focused = focus.is_focused(w);
        let plain_empty = e.plain_limit.is_some() && e.text.is_empty();
        w.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let mut cursor = None;
        let mask = w.content_mask().bounds;
        for line in lines.iter() {
            let origin = bounds.origin + point(px(0.), line.top);
            let stop = line.offset + line.layout.len();
            if caret >= line.offset && caret <= stop {
                cursor = line
                    .layout
                    .position_for_index(caret - line.offset, row)
                    .map(|p| origin + p);
            }
            if origin.y >= mask.bottom() || origin.y + line.layout.size(row).height < mask.top() {
                continue;
            }
            if !s.is_empty() && s.start <= stop && s.end > line.offset {
                let a = line.layout.position_for_index(
                    s.start.saturating_sub(line.offset).min(line.layout.len()),
                    row,
                );
                let b = line.layout.position_for_index(
                    s.end.saturating_sub(line.offset).min(line.layout.len()),
                    row,
                );
                if let (Some(a), Some(b)) = (a, b) {
                    let mut y = a.y;
                    while y <= b.y {
                        let x = if y == a.y { a.x } else { px(0.) };
                        let end = if y == b.y && s.end <= stop {
                            b.x
                        } else {
                            bounds.size.width
                        };
                        w.paint_quad(fill(
                            Bounds::new(origin + point(x, y), size((end - x).max(px(2.)), row)),
                            rgba(0x90909066),
                        ));
                        y += row;
                    }
                }
            }
            let _ = line
                .layout
                .paint(origin, row, TextAlign::Left, Some(bounds), w, cx);
            if let Some(m) = &mark
                && m.start >= line.offset
                && m.end <= stop
                && let (Some(a), Some(b)) = (
                    line.layout.position_for_index(m.start - line.offset, row),
                    line.layout.position_for_index(m.end - line.offset, row),
                )
                && a.y == b.y
            {
                w.paint_quad(fill(
                    Bounds::new(
                        origin + point(a.x, a.y + row - px(2.)),
                        size((b.x - a.x).max(px(2.)), px(1.)),
                    ),
                    rgb(0xd0d0d0),
                ));
            }
        }
        if plain_empty && cursor.is_none() {
            cursor = Some(bounds.origin);
        }
        if focused
            && s.is_empty()
            && let Some(p) = cursor
        {
            w.paint_quad(fill(
                Bounds::new(p + point(px(0.), px(4.)), size(px(1.5), row - px(8.))),
                rgb(0xebebeb),
            ));
        }
        self.0.update(cx, |e, cx| {
            e.lines = std::mem::take(lines);
            e.origin = bounds.origin;
            e.row = row;
            if e.reveal
                && focused
                && e.multiline
                && let Some(p) = cursor
            {
                let visible = e.scroll.bounds();
                if visible.size.height > px(0.) {
                    let delta = if p.y < visible.top() {
                        visible.top() - p.y + px(6.)
                    } else if p.y + row > visible.bottom() {
                        visible.bottom() - p.y - row - px(10.)
                    } else {
                        px(0.)
                    };
                    if delta != px(0.) {
                        e.scroll
                            .set_offset(e.scroll.offset() + point(px(0.), delta));
                        cx.notify();
                    }
                }
            }
            e.reveal = false;
        });
    }
}
impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("NotebookEditor")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .line_height(px(if self.multiline { 26. } else { 29. }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|e, event: &gpui::MouseDownEvent, w, _cx| {
                    w.focus(&e.focus);
                    e.dragging = true;
                    let i = e.hit(event.position);
                    e.goto(i, event.modifiers.shift, _cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|e, _, _, _| e.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|e, _, _, _| e.dragging = false),
            )
            .on_mouse_move(cx.listener(|e, event: &gpui::MouseMoveEvent, _, cx| {
                if e.dragging {
                    e.goto(e.hit(event.position), true, cx)
                }
            }))
            .on_action(cx.listener(|e, _: &Left, _, cx| {
                e.goto(
                    if e.anchor == e.caret {
                        e.prev(e.caret)
                    } else {
                        e.range().start
                    },
                    false,
                    cx,
                )
            }))
            .on_action(cx.listener(|e, _: &Right, _, cx| {
                e.goto(
                    if e.anchor == e.caret {
                        e.next(e.caret)
                    } else {
                        e.range().end
                    },
                    false,
                    cx,
                )
            }))
            .on_action(cx.listener(|e, _: &SelectLeft, _, cx| e.goto(e.prev(e.caret), true, cx)))
            .on_action(cx.listener(|e, _: &SelectRight, _, cx| e.goto(e.next(e.caret), true, cx)))
            .on_action(cx.listener(|e, _: &Up, _, cx| e.vertical(-1, false, cx)))
            .on_action(cx.listener(|e, _: &Down, _, cx| e.vertical(1, false, cx)))
            .on_action(cx.listener(|e, _: &SelectUp, _, cx| e.vertical(-1, true, cx)))
            .on_action(cx.listener(|e, _: &SelectDown, _, cx| e.vertical(1, true, cx)))
            .on_action(cx.listener(|e, _: &Home, _, cx| e.edge(false, false, cx)))
            .on_action(cx.listener(|e, _: &End, _, cx| e.edge(true, false, cx)))
            .on_action(cx.listener(|e, _: &SelectHome, _, cx| e.edge(false, true, cx)))
            .on_action(cx.listener(|e, _: &SelectEnd, _, cx| e.edge(true, true, cx)))
            .on_action(cx.listener(|e, _: &SelectAll, _, cx| {
                e.anchor = 0;
                e.caret = e.text.len();
                cx.notify()
            }))
            .on_action(cx.listener(|e, _: &Backspace, _, cx| e.delete_graphemes(true, cx)))
            .on_action(cx.listener(|e, _: &BackspaceWord, _, cx| e.delete_previous_word(cx)))
            .on_action(cx.listener(|e, _: &Delete, _, cx| e.delete_graphemes(false, cx)))
            .on_action(cx.listener(|e, _: &Enter, _, cx| {
                if e.multiline {
                    e.replace("\n", cx);
                }
            }))
            .on_action(cx.listener(|e, _: &Copy, _, cx| e.copy(cx)))
            .on_action(cx.listener(|e, _: &Cut, _, cx| {
                if e.anchor != e.caret {
                    e.copy(cx);
                    e.replace("", cx);
                }
            }))
            .on_action(cx.listener(|e, _: &Paste, _, cx| {
                if let Some(s) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    e.replace(&s, cx);
                }
            }))
            .on_action(cx.listener(|e, _: &Undo, _, cx| e.undo_once(cx)))
            .on_action(cx.listener(|e, _: &Redo, _, cx| e.redo_once(cx)))
            .on_action(cx.listener(|e, _: &ToggleBold, _, cx| e.format(BOLD, cx)))
            .on_action(cx.listener(|e, _: &ToggleItalic, _, cx| e.format(ITALIC, cx)))
            .child(Surface(cx.entity()))
    }
}

pub fn keys(cx: &mut App) {
    use gpui::KeyBinding;
    macro_rules! key {
        ($k:expr,$a:ident) => {
            KeyBinding::new($k, $a, Some("NotebookEditor"))
        };
    }
    cx.bind_keys([
        key!("backspace", Backspace),
        key!("shift-backspace", Backspace),
        key!("ctrl-backspace", BackspaceWord),
        key!("delete", Delete),
        key!("enter", Enter),
        key!("shift-enter", Enter),
        key!("left", Left),
        key!("right", Right),
        key!("up", Up),
        key!("down", Down),
        key!("home", Home),
        key!("end", End),
        key!("shift-left", SelectLeft),
        key!("shift-right", SelectRight),
        key!("shift-up", SelectUp),
        key!("shift-down", SelectDown),
        key!("shift-home", SelectHome),
        key!("shift-end", SelectEnd),
        key!("ctrl-a", SelectAll),
        key!("ctrl-c", Copy),
        key!("ctrl-x", Cut),
        key!("ctrl-v", Paste),
        key!("ctrl-z", Undo),
        key!("ctrl-shift-z", Redo),
        key!("ctrl-y", Redo),
        key!("ctrl-b", ToggleBold),
        key!("ctrl-i", ToggleItalic),
        key!("ctrl-s", SaveNote),
        KeyBinding::new("escape", HideNotebook, Some("Notebook")),
    ]);
}

#[derive(Default)]
pub struct NotebookUi {
    visible: Option<VisibleNotebook>,
    pending: BTreeMap<PathBuf, (Draft, Error)>,
    task: Option<Task<()>>,
    activate: Option<Subscription>,
    quit: Option<Subscription>,
    error: Option<Error>,
}

struct VisibleNotebook {
    root: PathBuf,
    notes: Vec<Note>,
    query: Entity<Editor>,
    _query_listener: Subscription,
    focus_new: bool,
    editing: Option<Editing>,
    confirm_delete: bool,
}

struct Editing {
    base: Note,
    title: Entity<Editor>,
    document: Entity<Editor>,
    _listeners: Vec<Subscription>,
}

struct Draft {
    base: Note,
    title: String,
    document: Document,
}

impl NotebookUi {
    pub(crate) fn remote_navigation_blocked(&self, cx: &Context<Studio>) -> bool {
        !self.pending.is_empty() || self.dirty(cx) || self.visible.as_ref().is_some_and(|notes| {
            notes.confirm_delete || notes.editing.as_ref().is_some_and(|edit| {
                edit.title.read(cx).is_composing() || edit.document.read(cx).is_composing()
            })
        })
    }

    fn dirty(&self, cx: &Context<Studio>) -> bool {
        self.visible
            .as_ref()
            .and_then(|v| v.editing.as_ref())
            .is_some_and(|e| {
                e.title.read(cx).text.trim() != e.base.title
                    || e.document.read(cx).text.as_ref() != e.base.document.text
                    || e.document.read(cx).spans != e.base.document.spans
            })
    }

    fn draft(&self, cx: &Context<Studio>) -> Option<Draft> {
        if !self.dirty(cx) {
            return None;
        }
        let e = self.visible.as_ref()?.editing.as_ref()?;
        Some(Draft {
            base: e.base.clone(),
            title: e.title.read(cx).text.to_string(),
            document: e.document.read(cx).document(),
        })
    }
}

impl Studio {
    pub fn sync_notebook(&mut self, win: &mut Window, cx: &mut Context<Self>) {
        if self.notebook.activate.is_none() {
            self.notebook.activate = Some(cx.observe_window_activation(win, |studio, win, cx| {
                if !win.is_window_active() {
                    studio.conceal_notebook(cx);
                }
            }));
            self.notebook.quit = Some(cx.on_app_quit(|studio, cx| {
                studio.flush_notebook(false, cx);
                async {}
            }));
            let studio = cx.weak_entity();
            win.on_window_should_close(cx, move |_, app| {
                studio
                    .update(app, |s, cx| {
                        let okay = s.flush_notebook(false, cx) && s.notebook.pending.is_empty();
                        if !okay {
                            // Only the generic warning leaves the private page.
                            s.status = Some(
                                "Resolve the unsaved private notebook draft before exiting.".into(),
                            );
                            cx.notify();
                        }
                        okay
                    })
                    .unwrap_or(true)
            });
        }
        if self.notebook.visible.as_ref().is_some_and(|v| {
            self.page != Page::Notebook || self.catalog_root.as_ref() != Some(&v.root)
        }) {
            self.conceal_notebook(cx);
        }
    }

    fn reveal_notebook(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Notebook || self.notebook.visible.is_some() {
            return;
        }
        let Some(root) = self.catalog_root.clone() else {
            return;
        };
        let notes = match Notebook::open(&root) {
            Ok(book) => book.notes,
            Err(error) => {
                self.notebook.error = Some(error);
                cx.notify();
                return;
            }
        };
        let first = notes.first().cloned();
        let query = cx.new(|cx| Editor::new(false, cx));
        let query_sub = cx.observe(&query, |_, _, cx| cx.notify());
        self.notebook.error = None;
        self.notebook.visible = Some(VisibleNotebook {
            root: root.clone(),
            notes,
            query,
            _query_listener: query_sub,
            focus_new: false,
            editing: None,
            confirm_delete: false,
        });
        if let Some((draft, error)) = self.notebook.pending.remove(&root) {
            self.set_notebook_editor(draft.base, Some((draft.title, draft.document)), cx);
            self.notebook.error = Some(error);
        } else if let Some(first) = first {
            self.set_notebook_editor(first, None, cx);
        }
        cx.notify();
    }

    fn conceal_notebook(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.notebook.visible.as_ref().map(|v| v.root.clone()) else {
            return;
        };
        if !self.flush_notebook(false, cx)
            && let Some(draft) = self.notebook.draft(cx)
        {
            self.notebook.pending.insert(
                root,
                (draft, self.notebook.error.unwrap_or(Error::Unavailable)),
            );
        }
        self.notebook.task = None;
        self.notebook.visible = None;
        self.notebook.error = None;
        cx.notify();
    }

    fn flush_notebook(&mut self, wait_for_ime: bool, cx: &mut Context<Self>) -> bool {
        self.notebook.task = None;
        let Some(draft) = self.notebook.draft(cx) else {
            return true;
        };
        let Some(view) = self.notebook.visible.as_mut() else {
            return false;
        };
        if wait_for_ime
            && view.editing.as_ref().is_some_and(|e| {
                e.title.read(cx).is_composing() || e.document.read(cx).is_composing()
            })
        {
            return true;
        }
        match Notebook::update(
            &view.root,
            &draft.base.id,
            draft.base.revision,
            &draft.title,
            draft.document,
        ) {
            Ok(note) => {
                if let Some(e) = view.editing.as_mut() {
                    e.base = note.clone();
                }
                remember_note(&mut view.notes, note);
                self.notebook.error = None;
                cx.notify();
                true
            }
            Err(error) => {
                self.notebook.error = Some(error);
                cx.notify();
                false
            }
        }
    }

    fn notebook_changed(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Notebook || !self.notebook.dirty(cx) {
            if matches!(self.notebook.error, Some(Error::Invalid | Error::Busy)) {
                self.notebook.error = None;
            }
            cx.notify();
            return;
        }
        if self.notebook.error != Some(Error::Conflict) {
            self.notebook.error = None;
            let clock = cx.background_executor().clone();
            self.notebook.task = Some(cx.spawn(async move |entity, cx| {
                clock.timer(Duration::from_millis(420)).await;
                let _ = entity.update(cx, |studio, cx| {
                    if studio.page == Page::Notebook {
                        studio.flush_notebook(true, cx);
                    }
                });
            }));
        }
        cx.notify();
    }

    fn set_notebook_editor(
        &mut self,
        base: Note,
        draft: Option<(String, Document)>,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.notebook.visible.as_mut() else {
            return;
        };
        let (initial_title, initial_document) =
            draft.unwrap_or_else(|| (base.title.clone(), base.document.clone()));
        let title = cx.new(|cx| {
            let mut field = Editor::new(false, cx);
            field.load(
                Document {
                    text: initial_title,
                    spans: vec![],
                },
                cx,
            );
            field
        });
        let document = cx.new(|cx| {
            let mut field = Editor::new(true, cx);
            field.load(initial_document, cx);
            field
        });
        let subscriptions = vec![
            cx.observe(&title, |s, _, cx| s.notebook_changed(cx)),
            cx.observe(&document, |s, _, cx| s.notebook_changed(cx)),
        ];
        view.editing = Some(Editing {
            base,
            title,
            document,
            _listeners: subscriptions,
        });
        view.confirm_delete = false;
    }

    fn select_notebook_note(&mut self, id: &str, cx: &mut Context<Self>) {
        if self
            .notebook
            .visible
            .as_ref()
            .and_then(|v| v.editing.as_ref())
            .is_some_and(|e| e.base.id == id)
        {
            return;
        }
        if !self.flush_notebook(false, cx) {
            return;
        }
        let Some(view) = self.notebook.visible.as_mut() else {
            return;
        };
        match Notebook::open(&view.root) {
            Ok(book) => {
                view.notes = book.notes;
                let selected = view.notes.iter().find(|note| note.id == id).cloned();
                self.notebook.error = None;
                if let Some(note) = selected {
                    self.set_notebook_editor(note, None, cx);
                } else {
                    view.editing = None;
                    self.notebook.error = Some(Error::Conflict);
                }
            }
            Err(error) => self.notebook.error = Some(error),
        }
        cx.notify();
    }

    fn create_notebook_note(&mut self, copy: bool, cx: &mut Context<Self>) {
        let data = if copy {
            let Some(draft) = self.notebook.draft(cx) else {
                return;
            };
            (
                if draft.title.trim().is_empty() {
                    "Untitled note".into()
                } else {
                    draft.title
                },
                draft.document,
            )
        } else {
            if !self.flush_notebook(false, cx) {
                return;
            }
            ("Untitled note".into(), Document::default())
        };
        let Some(view) = self.notebook.visible.as_mut() else {
            return;
        };
        match Notebook::create(&view.root, &data.0, data.1) {
            Ok(note) => {
                remember_note(&mut view.notes, note.clone());
                view.query
                    .update(cx, |query, cx| query.load(Document::default(), cx));
                self.notebook.task = None;
                self.notebook.error = None;
                self.set_notebook_editor(note, None, cx);
                if let Some(view) = self.notebook.visible.as_mut() {
                    view.focus_new = true;
                }
            }
            Err(error) => self.notebook.error = Some(error),
        }
        cx.notify();
    }

    fn delete_notebook_note(&mut self, cx: &mut Context<Self>) {
        if !self.flush_notebook(false, cx) {
            return;
        }
        let Some(view) = self.notebook.visible.as_mut().filter(|v| v.confirm_delete) else {
            return;
        };
        let Some(editing) = view.editing.as_ref() else {
            return;
        };
        let id = editing.base.id.clone();
        let revision = editing.base.revision;
        view.confirm_delete = false;
        match Notebook::delete(&view.root, &id, revision) {
            Ok(()) => {
                view.notes.retain(|n| n.id != id);
                let next = view.notes.first().cloned();
                view.editing = None;
                self.notebook.error = None;
                if let Some(next) = next {
                    self.set_notebook_editor(next, None, cx);
                }
            }
            Err(error) => self.notebook.error = Some(error),
        }
        cx.notify();
    }

    pub fn notebook_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let t = |en, ru| language.text(en, ru);
        if let Some(view) = self.notebook.visible.as_mut().filter(|v| v.focus_new) {
            view.focus_new = false;
            if let Some(edit) = view.editing.as_ref() {
                let focus = edit.document.read(cx).focus.clone();
                window.defer(cx, move |w, _| w.focus(&focus));
            }
        }
        let Some(view) = self.notebook.visible.as_ref() else {
            let preserved = self
                .catalog_root
                .as_ref()
                .is_some_and(|root| self.notebook.pending.contains_key(root));
            return panel().size_full().gap_3().p_7()
                .child(small(t("PRIVATE SPACE", "ЛИЧНОЕ ПРОСТРАНСТВО")))
                .child(title(t("Ideas stay here", "Личные заметки")))
                .child(small(t("Open the notebook explicitly to show notes. Leaving this tab or window hides them again.", "Покажи заметки вручную. При смене вкладки или окна они снова скроются.")))
                .child(small(t("Notes are stored locally, not encrypted, and excluded from project search and assistant context. Keep project backups private.", "Заметки хранятся локально без шифрования и не попадают в поиск проекта или контекст ассистента. Не делись резервными копиями без необходимости.")))
                .children(preserved.then(|| small(t("There is an unsaved draft in this project.", "В проекте есть несохранённый черновик."))))
                .children(self.notebook.error.map(|err| small(err.message())))
                .children(self.catalog_root.is_some().then(|| div().flex().child(button("reveal-notebook", t("Reveal notebook", "Показать заметки"), true, cx, |s, cx| s.reveal_notebook(cx)))))
                .children(self.catalog_root.is_none().then(|| small(t("Open or create a project to use its notebook.", "Открой или создай проект, чтобы добавлять заметки."))));
        };
        let query = view.query.read(cx).text.to_lowercase().trim().to_owned();
        let selected = view.editing.as_ref().map(|e| e.base.id.as_str());
        let search = div()
            .id("private-notebook-search")
            .h(px(32.))
            .w(px(216.))
            .px_2()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .overflow_hidden()
            .child(view.query.clone());
        let mut list = panel()
            .w(px(240.))
            .min_h_0()
            .flex_shrink_0()
            .p_3()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(small(t("YOUR NOTES", "ТВОИ ЗАМЕТКИ")))
                    .child(button(
                        "new-private-note",
                        t("+ New note", "+ Новая заметка"),
                        false,
                        cx,
                        |s, cx| s.create_notebook_note(false, cx),
                    )),
            )
            .child(small(t("Find note by title", "Поиск по заголовку")))
            .child(search);
        let mut rows = div()
            .id("notebook-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut matched = false;
        for note in view
            .notes
            .iter()
            .filter(|n| query.is_empty() || n.title.to_lowercase().contains(&query))
        {
            matched = true;
            let id = note.id.clone();
            let active = Some(id.as_str()) == selected;
            rows = rows.child(div().flex().pb_1().overflow_hidden().child(button(
                SharedString::from(format!("private-note-{id}")),
                note.title.clone(),
                active,
                cx,
                move |s, cx| s.select_notebook_note(&id, cx),
            )));
        }
        if !matched {
            rows = rows.child(small(if view.notes.is_empty() {
                t("No notes yet.", "Заметок пока нет.")
            } else {
                t("No titles match.", "Заголовки не найдены.")
            }));
        }
        list = list.child(rows);
        let mut details = panel().flex_1().min_w_0().min_h_0().p_3().gap_2();
        if let Some(edit) = view.editing.as_ref() {
            let width = (window.viewport_size().width - px(512.)).max(px(240.));
            if edit.title.read(cx).width != width {
                edit.title.update(cx, |editor, _| editor.width = width);
                edit.document.update(cx, |editor, _| editor.width = width);
            }
            let doc = edit.document.read(cx);
            let scroll = doc.scroll.clone();
            let bold = doc.mark_active(BOLD);
            let italic = doc.mark_active(ITALIC);
            let dirty = self.notebook.dirty(cx);
            let status = self.notebook.error.map(Error::message).unwrap_or(if dirty {
                t("Unsaved changes", "Есть несохранённые изменения")
            } else {
                t("Saved locally", "Сохранено локально")
            });
            let tool = |id, label, active, key: u8, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(rgb(LINE))
                    .text_color(rgb(if active { BG } else { 0xe7e7e7 }))
                    .bg(rgb(if active { 0xe7e7e7 } else { BG }))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(editor) = s
                            .notebook
                            .visible
                            .as_ref()
                            .and_then(|v| v.editing.as_ref())
                            .map(|e| e.document.clone())
                        {
                            editor.update(cx, |editor, cx| {
                                match key {
                                    BOLD | ITALIC => editor.format(key, cx),
                                    3 => editor.undo_once(cx),
                                    _ => editor.redo_once(cx),
                                }
                                w.focus(&editor.focus);
                            });
                        }
                    }))
            };
            let toolbar = div()
                .flex()
                .gap_2()
                .child(tool("nb-bold", t("Bold", "Жирный"), bold, BOLD, cx))
                .child(tool("nb-italic", t("Italic", "Курсив"), italic, ITALIC, cx))
                .child(tool("nb-undo", t("Undo", "Отменить"), false, 3, cx))
                .child(tool("nb-redo", t("Redo", "Повторить"), false, 4, cx));
            details = details
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(small(status))
                        .child(div().flex_1())
                        .children(
                            (self.notebook.error == Some(Error::Conflict) && dirty).then(|| {
                                button(
                                    "nb-save-copy",
                                    t("Save draft as new note", "Сохранить черновик как новую заметку"),
                                    false,
                                    cx,
                                    |s, cx| s.create_notebook_note(true, cx),
                                )
                            }),
                        )
                        .child(button("nb-save", t("Save", "Сохранить"), false, cx, |s, cx| {
                            s.flush_notebook(false, cx);
                        })),
                )
                .child(small(t("NOTE TITLE", "ЗАГОЛОВОК")))
                .child(
                    div()
                        .id("private-notebook-title")
                        .text_size(px(19.))
                        .h(px(34.))
                        .px_2()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(BG))
                        .overflow_hidden()
                        .child(edit.title.clone()),
                )
                .child(toolbar)
                .child(
                    div()
                        .id("private-notebook-paper")
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .px_2()
                        .pt_2()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(BG))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .child(edit.document.clone()),
                )
                .child(if view.confirm_delete {
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(small(t("Permanently delete this note?", "Удалить заметку без возможности восстановления?")))
                        .child(button("nb-delete-cancel", t("Cancel", "Отмена"), false, cx, |s, cx| {
                            if let Some(v) = s.notebook.visible.as_mut() {
                                v.confirm_delete = false;
                            }
                            cx.notify();
                        }))
                        .child(button(
                            "nb-delete-confirm",
                            t("Delete permanently", "Удалить навсегда"),
                            false,
                            cx,
                            |s, cx| s.delete_notebook_note(cx),
                        ))
                } else {
                    div()
                        .flex()
                        .child(button("nb-delete", t("Delete note", "Удалить заметку"), false, cx, |s, cx| {
                            if let Some(v) = s.notebook.visible.as_mut() {
                                v.confirm_delete = true;
                            }
                            cx.notify();
                        }))
                });
        } else {
            details = details
                .child(title(t("No note selected", "Заметка не выбрана")))
                .child(small(t("Create a note for the first idea.", "Создай заметку, чтобы записать первую идею.")));
            if let Some(error) = self.notebook.error {
                details = details.child(small(error.message()));
            }
        }
        div()
            .key_context("Notebook")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .on_action(cx.listener(|s, _: &SaveNote, _, cx| {
                s.flush_notebook(false, cx);
            }))
            .on_action(cx.listener(|s, _: &HideNotebook, _, cx| {
                if let Some(v) = s.notebook.visible.as_mut().filter(|v| v.confirm_delete) {
                    v.confirm_delete = false;
                    cx.notify();
                } else {
                    s.conceal_notebook(cx);
                }
            }))
            .child(
                panel()
                    .p_3()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(small(t("PRIVATE SPACE", "ЛИЧНОЕ ПРОСТРАНСТВО")))
                            .child(title("Notebook")),
                    )
                    .child(button("nb-hide", "Hide contents", false, cx, |s, cx| {
                        s.conceal_notebook(cx)
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .child(list)
                    .child(details),
            )
    }
}

fn remember_note(notes: &mut Vec<Note>, note: Note) {
    notes.retain(|old| old.id != note.id);
    notes.push(note);
    notes.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
}
