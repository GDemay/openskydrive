//! The set of annotations currently on screen. Pure bookkeeping, no drawing.

use osd_command::{Command, Shape};

/// The most annotations kept at once; older unnamed ones are dropped first.
const MAX_SHAPES: usize = 200;

/// Identifies one annotation in the scene.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ShapeKey {
    /// The id the model gave the shape.
    Named(String),
    /// A generated key for a shape drawn without an id.
    Auto(u64),
}

/// One change the renderer has to make after a command.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneChange {
    /// Draw this shape, replacing any shape with the same key.
    Upsert {
        /// The key of the shape.
        key: ShapeKey,
        /// The shape to draw.
        shape: Shape,
    },
    /// Remove the shape with this key.
    Remove(ShapeKey),
    /// Remove every shape.
    RemoveAll,
}

/// Tracks which annotations exist so they can be replaced and cleared by id.
#[derive(Debug, Default)]
pub struct Scene {
    keys: Vec<ShapeKey>,
    next_auto: u64,
}

impl Scene {
    /// Number of annotations currently in the scene.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// True when the scene has no annotations.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Applies a drawing command and returns the changes to render.
    ///
    /// Commands that are not annotations produce no changes.
    pub fn apply(&mut self, command: &Command) -> Vec<SceneChange> {
        match command {
            Command::Draw(shape) => self.upsert(shape),
            Command::Clear { id: None } => {
                self.keys.clear();
                vec![SceneChange::RemoveAll]
            }
            Command::Clear { id: Some(id) } => {
                let key = ShapeKey::Named(id.clone());
                let Some(index) = self.keys.iter().position(|existing| *existing == key) else {
                    return Vec::new();
                };
                self.keys.remove(index);
                vec![SceneChange::Remove(key)]
            }
            _ => Vec::new(),
        }
    }

    fn upsert(&mut self, shape: &Shape) -> Vec<SceneChange> {
        let key = match &shape.id {
            Some(id) => ShapeKey::Named(id.clone()),
            None => {
                self.next_auto += 1;
                ShapeKey::Auto(self.next_auto)
            }
        };
        let mut changes = Vec::new();
        if !self.keys.contains(&key) {
            if self.keys.len() >= MAX_SHAPES {
                changes.push(SceneChange::Remove(self.evict()));
            }
            self.keys.push(key.clone());
        }
        changes.push(SceneChange::Upsert { key, shape: shape.clone() });
        changes
    }

    /// Drops the oldest unnamed shape, or the oldest shape when all are named.
    fn evict(&mut self) -> ShapeKey {
        let index = self.keys.iter().position(|key| matches!(key, ShapeKey::Auto(_))).unwrap_or(0);
        self.keys.remove(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osd_command::parse_line;

    fn apply(scene: &mut Scene, line: &str) -> Vec<SceneChange> {
        scene.apply(&parse_line(line).expect("valid command"))
    }

    #[test]
    fn unnamed_shapes_get_distinct_keys() {
        let mut scene = Scene::default();
        let first = apply(&mut scene, "circle 5,5,5");
        let second = apply(&mut scene, "circle 5,5,5");
        assert!(matches!(first[0], SceneChange::Upsert { key: ShapeKey::Auto(1), .. }));
        assert!(matches!(second[0], SceneChange::Upsert { key: ShapeKey::Auto(2), .. }));
        assert_eq!(scene.len(), 2);
    }

    #[test]
    fn named_shapes_are_replaced_not_duplicated() {
        let mut scene = Scene::default();
        apply(&mut scene, "rect 1,1,5,5 id box");
        let changes = apply(&mut scene, "rect 2,2,9,9 id box");
        assert_eq!(changes.len(), 1);
        assert_eq!(scene.len(), 1);
    }

    #[test]
    fn clear_by_id_and_clear_all() {
        let mut scene = Scene::default();
        apply(&mut scene, "rect 1,1,5,5 id box");
        apply(&mut scene, "circle 5,5,5");
        assert_eq!(apply(&mut scene, "clear box"), vec![SceneChange::Remove(ShapeKey::Named("box".into()))]);
        assert_eq!(apply(&mut scene, "clear missing"), Vec::new());
        assert_eq!(apply(&mut scene, "clear"), vec![SceneChange::RemoveAll]);
        assert!(scene.is_empty());
    }

    #[test]
    fn input_commands_change_nothing() {
        let mut scene = Scene::default();
        assert!(apply(&mut scene, "click").is_empty());
    }

    #[test]
    fn oldest_unnamed_shape_is_evicted_at_the_limit() {
        let mut scene = Scene::default();
        apply(&mut scene, "rect 1,1,5,5 id keep");
        for _ in 0..MAX_SHAPES - 1 {
            apply(&mut scene, "circle 5,5,5");
        }
        let changes = apply(&mut scene, "circle 5,5,5");
        assert_eq!(changes[0], SceneChange::Remove(ShapeKey::Auto(1)));
        assert_eq!(scene.len(), MAX_SHAPES);
    }
}
