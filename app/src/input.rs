// Single-line search field. GPUI ships no text input, so this follows gpui's
// examples/input.rs, cut down to a cursor without selection: it implements
// EntityInputHandler, the path macOS input methods use, so Korean composition
// arrives as marked text.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, CursorStyle, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, KeyBinding, Pixels, ShapedLine, TextRun, UTF16Selection, UnderlineStyle, Window, actions, canvas, div,
    fill, point, prelude::*, px, rgb, size,
};

actions!(text_input, [Backspace, Left, Right, Paste]);

pub fn bind_keys(cx: &mut App) {
    let context = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("cmd-v", Paste, context),
    ]);
}

/// Emitted whenever the text changes, including composition updates.
pub struct Changed;

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: &'static str,
    /// Byte offset of the cursor.
    cursor: usize,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
}

impl EventEmitter<Changed> for TextInput {}

impl TextInput {
    pub fn new(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder,
            cursor: 0,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// Replaces the whole text, dropping any composition.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.marked_range = None;
        self.replace(0..self.content.len(), text, cx);
    }

    /// What an input method does while composing: the marked text replaces the previous marked text.
    pub fn compose(&mut self, text: &str, cx: &mut Context<Self>) {
        let range = self.marked_range.clone().unwrap_or(self.cursor..self.cursor);
        self.replace(range.clone(), text, cx);
        self.marked_range = (!text.is_empty()).then(|| range.start..range.start + text.len());
    }

    /// What an input method does on commit: the marked text stays as plain text.
    pub fn commit(&mut self, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace(&mut self, range: Range<usize>, new_text: &str, cx: &mut Context<Self>) {
        let new_text = new_text.replace(['\n', '\t'], " ");
        let text = self.content[..range.start].to_owned() + &new_text + &self.content[range.end..];
        self.cursor = range.start + new_text.len();
        cx.notify();
        if text != self.content {
            self.content = text;
            cx.emit(Changed);
        }
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let start = self.content[..self.cursor].char_indices().last().map_or(0, |(index, _)| index);
        self.replace(start..self.cursor, "", cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor = self.content[..self.cursor].char_indices().last().map_or(0, |(index, _)| index);
        cx.notify();
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor += self.content[self.cursor..].chars().next().map_or(0, char::len_utf8);
        cx.notify();
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace(self.cursor..self.cursor, &text, cx);
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        for (index, letter) in self.content.char_indices() {
            if utf16 >= offset {
                return index;
            }
            utf16 += letter.len_utf16();
        }
        self.content.len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..offset].chars().map(char::len_utf16).sum()
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&(self.cursor..self.cursor)), reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.commit(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|range| self.range_from_utf16(&range)).or(self.marked_range.take());
        self.marked_range = None;
        self.replace(range.unwrap_or(self.cursor..self.cursor), text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(range) = range {
            self.marked_range = Some(self.range_from_utf16(&range));
        }
        self.compose(text, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range);
        Some(Bounds::from_corners(
            point(bounds.left() + layout.x_for_index(range.start), bounds.top()),
            point(bounds.left() + layout.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        let index = self.last_layout.as_ref()?.index_for_x(local.x)?;
        Some(self.offset_to_utf16(index))
    }
}

/// Shapes and paints the text with the composition underlined, and registers the field with the input method.
fn paint(input: &Entity<TextInput>, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let this = input.read(cx);
    let style = window.text_style();
    let (text, color) = if this.content.is_empty() {
        (this.placeholder.to_string(), rgb(0x6b7280).into())
    } else {
        (this.content.clone(), style.color)
    };
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = match &this.marked_range {
        Some(marked) => [
            TextRun { len: marked.start, ..run.clone() },
            TextRun {
                len: marked.len(),
                underline: Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
                ..run.clone()
            },
            TextRun { len: text.len() - marked.end, ..run },
        ]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect(),
        None => vec![run],
    };
    let font_size = style.font_size.to_pixels(window.rem_size());
    let line = window.text_system().shape_line(text.into(), font_size, &runs, None);
    let focus_handle = this.focus_handle.clone();
    let cursor_x = line.x_for_index(this.cursor);
    window.handle_input(&focus_handle, ElementInputHandler::new(bounds, input.clone()), cx);
    line.paint(bounds.origin, window.line_height(), window, cx).unwrap();
    if focus_handle.is_focused(window) {
        window.paint_quad(fill(
            Bounds::new(point(bounds.left() + cursor_x, bounds.top()), size(px(2.), bounds.size.height)),
            rgb(0x60a5fa),
        ));
    }
    input.update(cx, |input, _| {
        input.last_layout = Some(line);
        input.last_bounds = Some(bounds);
    });
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = cx.entity();
        div()
            .w_full()
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::paste))
            .child(
                canvas(|_, _, _| {}, move |bounds, _, window, cx| paint(&input, bounds, window, cx))
                    .w_full()
                    .h(window.line_height()),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
