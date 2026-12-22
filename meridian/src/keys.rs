//! Space on a focused control does what Return does. libcosmic's buttons act on Return only.

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::widget::{Operation, Tree, tree};
use cosmic::iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, mouse};
use cosmic::widget::Id;

/// The Return press that a press of Space stands for. Space held down counts once, so it does
/// not press whatever the next page puts in the same place.
fn as_return(event: &Event) -> Option<Event> {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key, modifiers, repeat, ..
    }) = event
    else {
        return None;
    };
    if *repeat
        || !matches!(key, Key::Character(c) if c == " ")
        || modifiers.control()
        || modifiers.alt()
        || modifiers.logo()
    {
        return None;
    }
    let mut pressed = event.clone();
    if let Event::Keyboard(keyboard::Event::KeyPressed { key, modified_key, .. }) = &mut pressed {
        *key = Key::Named(Named::Enter);
        *modified_key = Key::Named(Named::Enter);
    }
    Some(pressed)
}

/// Lets Space press the focused control in `content`. A text field takes its spaces first.
pub fn space_presses<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    Element::new(SpacePresses(content.into()))
}

struct SpacePresses<'a, Message>(Element<'a, Message>);

impl<Message> Widget<Message, cosmic::Theme, cosmic::Renderer> for SpacePresses<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.0.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.0.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.0.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.0.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.0.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.0.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let content = self.0.as_widget_mut();
        content.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        if !shell.is_event_captured()
            && let Some(pressed) = as_return(event)
        {
            content.update(tree, &pressed, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.0
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.0
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.0
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        rectangles: &mut DndDestinationRectangles,
    ) {
        self.0
            .as_widget()
            .drag_destinations(state, layout, renderer, rectangles);
    }

    fn id(&self) -> Option<Id> {
        self.0.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.0.as_widget_mut().set_id(id);
    }
}

#[cfg(test)]
mod tests {
    use cosmic::iced::keyboard::{Location, Modifiers, key::Code, key::Physical};

    use super::*;

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(Code::Space),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    fn pressed_key(event: Event) -> Option<Key> {
        match event {
            Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => Some(key),
            _ => None,
        }
    }

    #[test]
    fn space_alone_stands_for_return_and_nothing_else_does() {
        let space = Key::Character(" ".into());
        let pressed = as_return(&press(space.clone(), Modifiers::empty())).and_then(pressed_key);
        assert_eq!(pressed, Some(Key::Named(Named::Enter)));
        let mut held = press(space.clone(), Modifiers::empty());
        if let Event::Keyboard(keyboard::Event::KeyPressed { repeat, .. }) = &mut held {
            *repeat = true;
        }
        assert!(as_return(&held).is_none());
        assert!(as_return(&press(space.clone(), Modifiers::CTRL)).is_none());
        assert!(as_return(&press(space, Modifiers::LOGO)).is_none());
        assert!(as_return(&press(Key::Character("a".into()), Modifiers::empty())).is_none());
    }
}
