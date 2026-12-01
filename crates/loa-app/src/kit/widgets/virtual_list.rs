use std::collections::HashMap;
use std::ops::Range;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::{Alignment, Element, Event, Length, Padding, Rectangle, Renderer, Size, Theme, Vector};

#[derive(Debug, Default)]
pub struct Heights {
    values: Vec<f32>,
    tree: Vec<f64>,
}

fn lowbit(i: usize) -> usize { i.isolate_lowest_one() }

impl Heights {
    pub fn len(&self) -> usize { self.values.len() }

    pub fn is_empty(&self) -> bool { self.values.is_empty() }

    pub fn get(&self, index: usize) -> Option<f32> { self.values.get(index).copied() }

    pub fn prefix(&self, count: usize) -> f64 {
        let (mut i, mut sum) = (count.min(self.values.len()), 0.0);
        while i > 0 {
            sum += self.tree[i - 1];
            i -= lowbit(i);
        }
        sum
    }

    pub fn total(&self) -> f64 { self.prefix(self.values.len()) }

    pub fn push(&mut self, height: f32) {
        let i = self.values.len() + 1;
        let covered = self.prefix(i - 1) - self.prefix(i - lowbit(i));
        self.values.push(height);
        self.tree.push(covered + f64::from(height));
    }

    pub fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
        self.tree.truncate(len);
    }

    pub fn set(&mut self, index: usize, height: f32) {
        let Some(old) = self.values.get_mut(index) else { return };
        let delta = f64::from(height) - f64::from(*old);
        *old = height;
        let mut i = index + 1;
        while i <= self.tree.len() {
            self.tree[i - 1] += delta;
            i += lowbit(i);
        }
    }

    pub fn splice(&mut self, range: Range<usize>, new: impl IntoIterator<Item = f32>) {
        if range.end >= self.values.len() {
            self.truncate(range.start);
            new.into_iter().for_each(|h| self.push(h));
            return;
        }
        self.values.splice(range, new);
        let n = self.values.len();
        self.tree = self.values.iter().map(|v| f64::from(*v)).collect();
        for i in 1..=n {
            if i + lowbit(i) <= n {
                self.tree[i + lowbit(i) - 1] += self.tree[i - 1];
            }
        }
    }

    pub fn find(&self, y: f64) -> Option<usize> {
        let n = self.values.len();
        if n == 0 { return None }
        let (mut pos, mut rest, mut step) = (0, y, n.next_power_of_two());
        while step > 0 {
            if pos + step <= n && self.tree[pos + step - 1] <= rest {
                pos += step;
                rest -= self.tree[pos - 1];
            }
            step >>= 1;
        }
        Some(pos.min(n - 1))
    }

    pub fn window(&self, offset: f64, height: f64, overscan: f64) -> Range<usize> {
        let Some(first) = self.find((offset - overscan).max(0.0)) else { return 0..0 };
        first..self.find(offset + height + overscan).unwrap_or(first) + 1
    }
}

pub struct VirtualList<'a, M> {
    pub top: f32,
    pub bottom: f32,
    pub keys: Vec<u64>,
    pub children: Vec<Element<'a, M>>,
}

struct Keys(Vec<u64>);

impl<M> Widget<M, Theme, Renderer> for VirtualList<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Keys>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Keys(self.keys.clone()))
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        if tree.state.downcast_ref::<Keys>().0 == self.keys {
            tree.diff_children(&self.children);
            return;
        }
        let old_keys = std::mem::take(&mut tree.state.downcast_mut::<Keys>().0);
        let mut old: HashMap<u64, Tree> = old_keys.into_iter().zip(tree.children.drain(..)).collect();
        tree.children = self.keys.iter().zip(&self.children).map(|(key, child)| match old.remove(key) {
                Some(mut state) => {
                    state.diff(child);
                    state
                }
                None => Tree::new(child),
            }).collect();
        tree.state.downcast_mut::<Keys>().0.clone_from(&self.keys);
    }

    fn size(&self) -> Size<Length> {
        Size { width: Length::Fill, height: Length::Shrink }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::flex::resolve(
            layout::flex::Axis::Vertical,
            renderer,
            limits,
            Length::Fill,
            Length::Shrink,
            Padding { top: self.top, bottom: self.bottom, ..Padding::ZERO },
            0.0,
            Alignment::Start,
            &mut self.children,
            &mut tree.children,
        )
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            self.children.iter_mut().zip(&mut tree.children).zip(layout.children()).for_each(|((child, state), layout)| {
                child.as_widget_mut().operate(state, layout, renderer, operation);
            });
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        for ((child, state), layout) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            child.as_widget_mut().update(state, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.children.iter().zip(&tree.children).zip(layout.children())
            .map(|((child, state), layout)| child.as_widget().mouse_interaction(state, layout, cursor, viewport, renderer)).max().unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if layout.bounds().intersection(viewport).is_none() {
            return;
        }
        for ((child, state), layout) in self.children.iter().zip(&tree.children).zip(layout.children())
            .filter(|(_, layout)| layout.bounds().intersects(viewport))
        {
            child.as_widget().draw(state, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        overlay::from_children(&mut self.children, tree, layout, renderer, viewport, translation)
    }
}

impl<'a, M: 'a> From<VirtualList<'a, M>> for Element<'a, M> {
    fn from(list: VirtualList<'a, M>) -> Self {
        Element::new(list)
    }
}

pub fn scroll_target(offset: f32, height: f32, top: f32, bottom: f32) -> Option<f32> {
    if top < offset {
        Some(top)
    } else if bottom > offset + height {
        Some(bottom - height)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_sums_find_and_scroll_targets_stay_exact() {
        let (mut heights, mut model) = (Heights::default(), Vec::new());
        let check = |heights: &Heights, model: &[f32]| (0..=model.len()).for_each(|n| assert_eq!(heights.prefix(n), model[..n].iter().map(|v| f64::from(*v)).sum::<f64>(), "prefix {n}"));
        (0..37).for_each(|i| { heights.push(10.0 + (i % 7) as f32); model.push(10.0 + (i % 7) as f32) });
        heights.set(5, 100.0);
        model[5] = 100.0;
        heights.truncate(30);
        model.truncate(30);
        check(&heights, &model);
        heights.splice(10..12, [1.0, 2.0, 3.0]);
        model.splice(10..12, [1.0, 2.0, 3.0]);
        check(&heights, &model);
        heights.splice(29..31, [7.0]);
        model.splice(29..31, [7.0]);
        check(&heights, &model);
        let mut small = Heights::default();
        [10.0, 20.0, 30.0].into_iter().for_each(|h| small.push(h));
        assert_eq!([0.0, 9.9, 10.0, 30.0, 1e9].map(|y| small.find(y)), [Some(0), Some(0), Some(1), Some(2), Some(2)]);
        assert_eq!((Heights::default().find(0.0), small.window(12.0, 5.0, 0.0), small.window(0.0, 5.0, 40.0)), (None, 1..2, 0..3));
        assert_eq!([(40.0, 60.0), (140.0, 170.0), (60.0, 70.0)].map(|(t, b)| scroll_target(50.0, 100.0, t, b)), [Some(40.0), Some(70.0), None]);
    }
}
