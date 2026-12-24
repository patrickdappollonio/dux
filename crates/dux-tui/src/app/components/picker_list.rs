//! The list half of every Picker-family modal: rows, the selection highlight,
//! scrolling, the scroll indicator and the empty state; each picker builds its rows.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Text;
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, StatefulWidget, Widget};

use super::scroll_view::render_scroll_indicator;
use crate::theme::{RoundEnds, Theme};

/// A picker's list, ready to render.
pub(crate) struct PickerList<'a> {
    rows: Vec<ListItem<'a>>,
    selected: Option<usize>,
    look: SelectionLook,
    empty: Text<'a>,
    block: Option<Block<'a>>,
    indicator_frame: Option<Rect>,
}

/// How the selected row is painted. Whatever the look, the list scrolls so
/// that row is on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SelectionLook {
    /// The row the confirm key would act on: the theme's selection style.
    #[default]
    Pickable,
    /// The cursor is on a row that cannot be picked: the theme's
    /// selected-but-unavailable style, so it never reads as a pick.
    Unavailable,
    /// The list does not have the keys: no highlight at all, and the list
    /// stays scrolled where it was.
    Resting,
}

/// What a rendered picker list publishes for the mouse: the rows' rect, how
/// many items there are, and the first one on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PickerListLayout {
    pub(crate) list: Rect,
    pub(crate) items: usize,
    pub(crate) offset: usize,
}

impl<'a> PickerList<'a> {
    /// `selected` indexes `rows` and is clamped to the last; `None` draws no
    /// highlight. `empty` is the message when `rows` is empty.
    pub(crate) fn new(
        rows: Vec<ListItem<'a>>,
        selected: Option<usize>,
        empty: impl Into<Text<'a>>,
    ) -> Self {
        Self {
            rows,
            selected,
            look: SelectionLook::default(),
            empty: empty.into(),
            block: None,
            indicator_frame: None,
        }
    }

    /// How the selected row is painted; the pickable look by default.
    pub(crate) fn selection_look(mut self, look: SelectionLook) -> Self {
        self.look = look;
        self
    }

    /// The block the rows sit in. Its right border is where the scroll
    /// indicator goes, unless [`Self::indicator_frame`] names another.
    pub(crate) fn block(mut self, block: Block<'a>) -> Self {
        self.block = Some(block);
        self
    }

    /// The rect whose right border column carries the scroll indicator, for a
    /// list drawn with no block of its own inside a bordered modal.
    pub(crate) fn indicator_frame(mut self, frame: Rect) -> Self {
        self.indicator_frame = Some(frame);
        self
    }

    /// Paint the list into `area` and return what a click needs.
    pub(crate) fn render(
        self,
        frame: &mut Frame<'_>,
        area: Rect,
        theme: &Theme,
    ) -> PickerListLayout {
        let list = self.block.as_ref().map_or(area, |block| block.inner(area));
        let indicator_frame = self.indicator_frame.unwrap_or(area);
        let items = self.rows.len();

        if items == 0 {
            if let Some(block) = self.block {
                block.render(area, frame.buffer_mut());
            }
            Paragraph::new(self.empty).render(list, frame.buffer_mut());
            return PickerListLayout {
                list,
                items: 0,
                offset: 0,
            };
        }

        let heights: Vec<usize> = self.rows.iter().map(ListItem::height).collect();
        let mut state =
            ListState::default().with_selected(self.selected.map(|index| index.min(items - 1)));
        let mut widget = List::new(self.rows).highlight_style(match self.look {
            SelectionLook::Pickable => theme.selection_style(),
            SelectionLook::Unavailable => theme.unavailable_selection_style(),
            SelectionLook::Resting => ratatui::style::Style::default(),
        });
        if let Some(block) = self.block {
            widget = widget.block(block);
        }
        StatefulWidget::render(widget, area, frame.buffer_mut(), &mut state);
        let offset = state.offset();
        if self.look != SelectionLook::Resting
            && let (Some(ends), Some(selected)) = (theme.round_ends(), state.selected())
        {
            blank_stranded_ends(frame, list, &heights, offset, selected, ends);
        }

        render_scroll_indicator(
            frame,
            indicator_frame,
            list,
            offset,
            items_that_fit(&heights, offset, list.height),
            items,
            theme,
        );
        PickerListLayout {
            list,
            items,
            offset,
        }
    }
}

impl PickerListLayout {
    /// The item under a click on a list whose items are `rows_per_item` rows tall,
    /// or `None` for a click outside the rows or below the last item.
    pub(crate) fn item_at(self, rows_per_item: u16, column: u16, row: u16) -> Option<usize> {
        let inside = column >= self.list.x
            && column < self.list.x.saturating_add(self.list.width)
            && row >= self.list.y
            && row < self.list.y.saturating_add(self.list.height);
        if !inside {
            return None;
        }
        let relative_row = usize::from(row - self.list.y);
        let index = self
            .offset
            .saturating_add(relative_row / usize::from(rows_per_item.max(1)));
        (index < self.items).then_some(index)
    }
}

/// Blank the rounded ends on the selected item's rows. The highlight repaints
/// every cell of the row in its own colors, so a chip's fill is gone and its
/// ends would be left as bare half circles in the band's text color.
fn blank_stranded_ends(
    frame: &mut Frame<'_>,
    list: Rect,
    heights: &[usize],
    offset: usize,
    selected: usize,
    ends: RoundEnds,
) {
    let Some(above) = selected
        .checked_sub(offset)
        .map(|rows| heights[offset..offset + rows].iter().sum::<usize>())
    else {
        return;
    };
    let buf = frame.buffer_mut();
    let top = usize::from(list.y) + above;
    let bottom = (top + heights[selected]).min(usize::from(list.bottom()));
    for y in top..bottom {
        let y = u16::try_from(y).unwrap_or(u16::MAX);
        for x in list.left()..list.right() {
            let cell = &mut buf[(x, y)];
            if cell.symbol() == ends.left || cell.symbol() == ends.right {
                cell.set_symbol(" ");
            }
        }
    }
}

/// Whole items that fit in `height` rows starting at `offset`: the scroll
/// indicator's viewport, in the same unit as its offset and total.
fn items_that_fit(heights: &[usize], offset: usize, height: u16) -> usize {
    let mut left = usize::from(height);
    heights
        .iter()
        .skip(offset)
        .take_while(|&&rows| {
            let fits = rows <= left;
            left = left.saturating_sub(rows);
            fits
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::components::MARKER_GLYPHS;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::widgets::Borders;

    fn draw(list: PickerList<'static>, theme: &Theme) -> (Buffer, PickerListLayout) {
        let mut terminal = Terminal::new(TestBackend::new(20, 7)).expect("terminal");
        let mut layout = None;
        terminal
            .draw(|frame| layout = Some(list.render(frame, Rect::new(0, 0, 20, 7), theme)))
            .expect("draw");
        (terminal.backend().buffer().clone(), layout.expect("layout"))
    }

    fn rows(count: usize) -> Vec<ListItem<'static>> {
        (0..count)
            .map(|n| ListItem::new(format!("row {n:02}")))
            .collect()
    }

    fn highlighted(buf: &Buffer, theme: &Theme) -> Vec<u16> {
        let bg = theme.selection_style().bg;
        (0..buf.area.height)
            .filter(|&y| (1..buf.area.width - 1).all(|x| Some(buf[(x, y)].bg) == bg))
            .collect()
    }

    #[test]
    fn the_selection_is_scrolled_into_view_and_highlighted() {
        let theme = Theme::default_dark();
        let list = PickerList::new(rows(30), Some(20), "nothing")
            .block(Block::default().borders(Borders::ALL));
        let (buf, layout) = draw(list, &theme);
        assert_eq!(layout.items, 30);
        let highlighted_rows = highlighted(&buf, &theme);
        assert_eq!(highlighted_rows.len(), 1, "one highlighted row");
        let y = highlighted_rows[0];
        let text: String = (1..8).map(|x| buf[(x, y)].symbol().to_string()).collect();
        assert_eq!(text, "row 20 ");
        assert_eq!(layout.item_at(1, 3, y), Some(20), "a click there is row 20");
    }

    /// The selection band repaints its row in one color pair, which hides a
    /// chip's fill; the chip's rounded ends go with it, so the selected row
    /// reads as it does in the plain look instead of showing bare half circles.
    #[test]
    fn a_selected_row_drops_the_rounded_ends_the_band_would_strand() {
        use crate::app::components::name_chip;
        use crate::theme::IconSet;
        use ratatui::text::{Line, Span};

        for icons in [IconSet::Plain, IconSet::Nerd] {
            let mut theme = Theme::default_dark();
            theme.icons = icons;
            let chip = |name: &str| -> String {
                name_chip(name, &theme)
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            };
            for look in [
                SelectionLook::Pickable,
                SelectionLook::Unavailable,
                SelectionLook::Resting,
            ] {
                let rows = ["a0", "a1"]
                    .map(|name| {
                        let mut spans = vec![Span::raw("by ")];
                        spans.extend(name_chip(name, &theme));
                        ListItem::new(Line::from(spans))
                    })
                    .to_vec();
                let list = PickerList::new(rows, Some(0), "nothing").selection_look(look);
                let (buf, _) = draw(list, &theme);
                let text = |y: u16| -> String { (0..20).map(|x| buf[(x, y)].symbol()).collect() };
                let selected = if look == SelectionLook::Resting {
                    chip("a0")
                } else {
                    " a0 ".to_string()
                };
                assert!(
                    text(0).starts_with(&format!("by {selected}")),
                    "{icons:?} {look:?}: {:?}",
                    text(0)
                );
                assert!(
                    text(1).starts_with(&format!("by {}", chip("a1"))),
                    "{icons:?} {look:?}: {:?}",
                    text(1)
                );
            }
        }
    }

    #[test]
    fn a_tall_list_carries_the_scroll_indicator() {
        let theme = Theme::default_dark();
        let list = PickerList::new(rows(30), Some(0), "nothing")
            .block(Block::default().borders(Borders::ALL));
        let (buf, _) = draw(list, &theme);
        let marker = &buf[(19, 5)];
        assert_eq!(marker.symbol(), MARKER_GLYPHS[0], "more below");
        assert_eq!(
            marker.fg,
            crate::app::components::scroll_indicator_color(&theme)
        );
    }

    #[test]
    fn an_empty_list_says_so_and_highlights_nothing() {
        let theme = Theme::default_dark();
        let list = PickerList::new(Vec::new(), Some(0), "Nothing here.")
            .block(Block::default().borders(Borders::ALL));
        let (buf, layout) = draw(list, &theme);
        let text: String = (1..20).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        assert!(text.starts_with("Nothing here."), "{text:?}");
        assert_eq!(highlighted(&buf, &theme), Vec::<u16>::new());
        assert_eq!(layout.items, 0);
        assert_eq!(
            layout.item_at(1, 3, 1),
            None,
            "the empty state is not a row"
        );
    }

    #[test]
    fn multi_row_items_count_whole_items() {
        assert_eq!(items_that_fit(&[2, 2, 2, 2], 0, 5), 2);
        assert_eq!(items_that_fit(&[1, 1, 1], 1, 5), 2);
        let layout = PickerListLayout {
            list: Rect::new(0, 0, 10, 6),
            items: 5,
            offset: 1,
        };
        assert_eq!(layout.item_at(2, 0, 3), Some(2));
        assert_eq!(layout.item_at(2, 0, 7), None, "below the rows");
        assert_eq!(layout.item_at(2, 11, 3), None, "right of the rows");
    }
}
