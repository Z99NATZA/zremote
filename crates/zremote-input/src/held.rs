use std::collections::BTreeSet;

use zremote_proto::{InputEvent, KeyCode, MouseButton};

/// Tracks which keys/buttons a client holds down on the host.
///
/// - Expands [`InputEvent::ReleaseAll`] into one release per held key/button.
/// - Drops releases for keys that are not held (avoids confusing the OS).
/// - On disconnect, [`Held::release_all`] guarantees no key stays stuck.
#[derive(Debug, Default)]
pub struct Held {
    keys: BTreeSet<KeyCode>,
    buttons: Vec<MouseButton>,
}

impl Held {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one event from the network; get back the events to inject.
    pub fn filter(&mut self, event: InputEvent, out: &mut Vec<InputEvent>) {
        match event {
            InputEvent::Key {
                code,
                pressed: true,
            } => {
                self.keys.insert(code);
                out.push(event);
            }
            InputEvent::Key {
                code,
                pressed: false,
            } => {
                if self.keys.remove(&code) {
                    out.push(event);
                }
            }
            InputEvent::MouseButton {
                button,
                pressed: true,
            } => {
                if !self.buttons.contains(&button) {
                    self.buttons.push(button);
                }
                out.push(event);
            }
            InputEvent::MouseButton {
                button,
                pressed: false,
            } => {
                if let Some(i) = self.buttons.iter().position(|b| *b == button) {
                    self.buttons.remove(i);
                    out.push(event);
                }
            }
            InputEvent::ReleaseAll => self.release_all(out),
            InputEvent::MouseMove(_) | InputEvent::Wheel { .. } => out.push(event),
        }
    }

    /// Release everything held. Modifiers go last so e.g. Ctrl+C is not seen as plain C.
    pub fn release_all(&mut self, out: &mut Vec<InputEvent>) {
        for button in self.buttons.drain(..) {
            out.push(InputEvent::MouseButton {
                button,
                pressed: false,
            });
        }
        let (mods, keys): (Vec<_>, Vec<_>) = std::mem::take(&mut self.keys)
            .into_iter()
            .partition(|k| k.is_modifier());
        for code in keys.into_iter().chain(mods) {
            out.push(InputEvent::Key {
                code,
                pressed: false,
            });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, pressed: bool) -> InputEvent {
        InputEvent::Key { code, pressed }
    }

    #[test]
    fn release_all_releases_modifiers_last() {
        let mut h = Held::new();
        let mut out = Vec::new();
        h.filter(key(KeyCode::CONTROL_LEFT, true), &mut out);
        h.filter(key(KeyCode::C, true), &mut out);
        h.filter(
            InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true,
            },
            &mut out,
        );
        out.clear();

        h.filter(InputEvent::ReleaseAll, &mut out);
        assert_eq!(
            out,
            vec![
                InputEvent::MouseButton {
                    button: MouseButton::Left,
                    pressed: false
                },
                key(KeyCode::C, false),
                key(KeyCode::CONTROL_LEFT, false),
            ]
        );
        assert!(h.is_empty());
    }

    #[test]
    fn drops_release_of_unheld_key() {
        let mut h = Held::new();
        let mut out = Vec::new();
        h.filter(key(KeyCode::A, false), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn key_repeat_is_forwarded_but_released_once() {
        let mut h = Held::new();
        let mut out = Vec::new();
        h.filter(key(KeyCode::A, true), &mut out);
        h.filter(key(KeyCode::A, true), &mut out);
        h.filter(key(KeyCode::A, false), &mut out);
        h.filter(key(KeyCode::A, false), &mut out);
        assert_eq!(out.len(), 3);
    }
}
