//! The cameras picked in the Cameras window: what Start starts, and which place each has. What streams right now is Sessions' to know.
//!
//! The first places are the virtual cameras. One past those has none, so its camera only counts while the joined picture is wanted or a
//! plugin sends its stream on.
//!
//! One camera alone is always the source the picker shows, so with one camera nobody has to think about the grid.
//!
//! A camera without an output is only in the joined picture. While nobody wants that picture it's kept, but isn't one of the cameras.

use telescope_core::config::GridCamera;
use std::collections::BTreeSet;
use telescope_core::output::{goes_nowhere, MAX_STREAMS};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    cameras: Vec<GridCamera>,
    /// The joined picture goes out on the first virtual camera, whatever is picked for that.
    joined: bool,
    /// Someone wants the picture, on that camera or in its editor, so the cameras that are only in it run.
    wanted: bool,
    /// The sources whose stream a plugin sends on (Host::sends_streams).
    sent: BTreeSet<String>,
}

impl Grid {
    /// The saved cameras, or just the picked source on the first virtual camera when there are none (settings from before 5.6).
    pub fn load(saved: &[GridCamera], picked: Option<&str>) -> Grid {
        let mut grid = Grid::default();
        for camera in saved.iter().filter(|c| !c.source.is_empty()) {
            if grid.keeps(&camera.source) {
                continue;
            }
            let free = |n: &u32| *n < MAX_STREAMS && grid.at(*n).is_none();
            let output = camera.output.and_then(|n| Some(n).filter(free).or_else(|| grid.free()));
            if output.is_some() == camera.output.is_some() {
                grid.cameras.push(GridCamera { output, ..camera.clone() });
            }
        }
        grid.make_room();
        // Nobody has said yet whether the picture is wanted, so one that's kept for it is left alone
        if grid.len() < 2 && !picked.is_some_and(|id| grid.keeps(id)) {
            grid.show(None, picked);
        }
        grid
    }

    /// What to save: nothing while it's one camera on the first virtual camera, as the picked source says that already.
    pub fn saved(&self) -> Vec<GridCamera> {
        match self.cameras.as_slice() {
            [only] if only.output == Some(0) => Vec::new(),
            cameras => cameras.to_vec(),
        }
    }

    /// Whether the picture goes out, and whether anyone wants it. True if that's news.
    pub fn set_joined(&mut self, joined: bool, wanted: bool) -> bool {
        let news = (self.joined, self.wanted) != (joined, wanted);
        (self.joined, self.wanted) = (joined, wanted);
        news
    }

    /// Which streams plugins send on. True if that's news.
    pub fn set_sent(&mut self, sent: BTreeSet<String>) -> bool {
        let news = self.sent != sent;
        self.sent = sent;
        news
    }

    pub fn is_sent(&self, source: &str) -> bool {
        self.sent.contains(source)
    }

    /// Whether anything takes this source's stream when it has no virtual camera.
    pub fn has_use(&self, source: &str) -> bool {
        self.wanted || self.is_sent(source)
    }

    pub fn joined(&self) -> bool {
        self.joined
    }

    /// The cameras that count now: all but those nothing would show.
    fn counted(&self) -> impl Iterator<Item = &GridCamera> {
        self.cameras.iter().filter(|c| c.output.is_some_and(|n| !goes_nowhere(n)) || self.has_use(&c.source))
    }

    pub fn len(&self) -> usize {
        self.counted().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn holds(&self, source: &str) -> bool {
        self.counted().any(|c| c.source == source)
    }

    /// Whether it's kept here at all, in use now or not.
    pub fn keeps(&self, source: &str) -> bool {
        self.cameras.iter().any(|c| c.source == source)
    }

    pub fn kept(&self) -> Vec<String> {
        self.cameras.iter().map(|c| c.source.clone()).collect()
    }

    /// How many go to a virtual camera.
    pub fn placed(&self) -> usize {
        self.cameras.iter().filter(|c| c.output.is_some_and(|n| !goes_nowhere(n))).count()
    }

    pub fn has_room(&self) -> bool {
        self.cameras.len() < MAX_STREAMS as usize
    }

    /// Whether it has one of the places past the virtual cameras.
    pub fn past_cameras(&self, source: &str) -> bool {
        self.output_of(source).is_some_and(goes_nowhere)
    }

    /// Whether any of those places is taken.
    pub fn uses_more_places(&self) -> bool {
        self.cameras.iter().any(|c| c.output.is_some_and(goes_nowhere))
    }

    /// Whether it has no place and is only here for the picture.
    pub fn only_in_picture(&self, source: &str) -> bool {
        self.cameras.iter().any(|c| c.source == source && c.output.is_none())
    }

    /// Every camera that is only here for the picture.
    pub fn picture_only(&self) -> Vec<String> {
        self.cameras.iter().filter(|c| c.output.is_none()).map(|c| c.source.clone()).collect()
    }

    /// Those that could go out on the first virtual camera with the joined picture, having none of their own to be on. One that is sent on by
    /// itself can't: the joined picture would go out in its place.
    pub fn carriers(&self) -> Vec<String> {
        self.cameras.iter().filter(|c| c.output.is_none_or(goes_nowhere) && !self.is_sent(&c.source)).map(|c| c.source.clone()).collect()
    }

    /// It has no virtual camera any more and stays, or comes, for the picture, as the newest of those.
    pub fn keep_in_picture(&mut self, source: &str) {
        let name = self.name_of(source).unwrap_or_default();
        self.cameras.retain(|c| c.source != source);
        self.cameras.push(GridCamera { source: source.into(), output: None, name });
        self.make_room();
    }

    /// One more than there can be: the camera that has been only in the picture the longest gives way.
    fn make_room(&mut self) {
        while self.cameras.len() > MAX_STREAMS as usize {
            let Some(oldest) = self.cameras.iter().position(|c| c.output.is_none()) else { return };
            self.cameras.remove(oldest);
        }
    }

    /// Another source takes a camera's place, whichever that is.
    pub fn trade(&mut self, old: &str, new: &str) {
        self.cameras.retain(|c| c.source != new);
        if let Some(camera) = self.cameras.iter_mut().find(|c| c.source == old) {
            (camera.source, camera.name) = (new.into(), String::new());
        }
    }

    /// The camera that goes to this virtual camera.
    pub fn at(&self, output: u32) -> Option<&GridCamera> {
        self.cameras.iter().find(|c| c.output == Some(output))
    }

    pub fn output_of(&self, source: &str) -> Option<u32> {
        self.cameras.iter().find(|c| c.source == source)?.output
    }

    /// The virtual camera of the only one there is, whatever it streams from.
    pub fn only_output(&self) -> Option<u32> {
        let mut counted = self.counted();
        counted.next().filter(|_| counted.next().is_none())?.output
    }

    pub fn takes(&self, output: u32) -> bool {
        self.at(output).is_some()
    }

    /// Every source in it, by virtual camera.
    pub fn sources(&self) -> Vec<String> {
        let mut cameras: Vec<&GridCamera> = self.counted().collect();
        cameras.sort_by_key(|c| c.output.unwrap_or(u32::MAX));
        cameras.into_iter().map(|c| c.source.clone()).collect()
    }

    /// The first place nothing has: a virtual camera while there is one.
    pub fn free(&self) -> Option<u32> {
        (0..MAX_STREAMS).find(|&n| self.at(n).is_none())
    }

    /// This source goes to this virtual camera, in place of the one there. With no room left, a camera that is only in the picture
    /// gives way to it. True if that changed anything.
    pub fn put(&mut self, source: &str, output: u32) -> bool {
        if source.is_empty() || output >= MAX_STREAMS || self.output_of(source) == Some(output) {
            return false;
        }
        self.cameras.retain(|c| c.source != source && c.output != Some(output));
        self.cameras.push(GridCamera { source: source.into(), output: Some(output), name: String::new() });
        self.make_room();
        true
    }

    /// Another camera, on the first free place. None when they're all taken, or the picture has the last ones.
    pub fn add(&mut self, source: &str) -> Option<u32> {
        if let Some(output) = self.output_of(source) {
            return Some(output);
        }
        let output = self.free().filter(|_| self.keeps(source) || self.len() < MAX_STREAMS as usize)?;
        self.put(source, output).then_some(output)
    }

    /// The picker moved from prev to new: one that's in here is only shown, any other takes prev's place.
    pub fn show(&mut self, prev: Option<&str>, new: Option<&str>) {
        let Some(new) = new.filter(|id| !id.is_empty() && !self.holds(id)) else { return };
        let place = self.only_output().or_else(|| prev.and_then(|id| self.output_of(id))).or_else(|| self.free());
        let Some(output) = place else { return };
        // One nothing shows now: the two change places, or the shown one would be gone from here
        if let Some(from) = self.output_of(new) {
            return self.swap(from, output);
        }
        // Both are cameras of the picture: they only change places, and none is lost to it
        let old = self.at(output).map(|c| c.source.clone()).filter(|_| self.only_in_picture(new));
        self.put(new, output);
        if let Some(old) = old {
            self.keep_in_picture(&old);
        }
    }

    pub fn remove(&mut self, source: &str) -> bool {
        let before = self.cameras.len();
        self.cameras.retain(|c| c.source != source);
        self.cameras.len() != before
    }

    /// The two virtual cameras' sources change places; one of them may have none.
    pub fn swap(&mut self, a: u32, b: u32) {
        for camera in &mut self.cameras {
            camera.output = match camera.output {
                Some(n) if n == a => Some(b),
                Some(n) if n == b => Some(a),
                other => other,
            };
        }
    }

    /// The same phone is back under a new id.
    pub fn follow(&mut self, old: &str, new: &str) {
        if self.remove_twin(old, new) {
            return;
        }
        for camera in self.cameras.iter_mut().filter(|c| c.source == old) {
            camera.source = new.into();
        }
    }

    /// With both in here already, the old one's place is the new one's.
    fn remove_twin(&mut self, old: &str, new: &str) -> bool {
        let both = old != new && self.keeps(old) && self.keeps(new);
        if both {
            self.trade(old, new);
        }
        both
    }

    pub fn name_of(&self, source: &str) -> Option<String> {
        self.cameras.iter().find(|c| c.source == source).map(|c| c.name.clone())
    }

    /// What the source is called now. True if that's news.
    pub fn name(&mut self, source: &str, name: &str) -> bool {
        let camera = self.cameras.iter_mut().find(|c| c.source == source && c.name != name);
        camera.map(|c| c.name = name.into()).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(source: &str, output: u32) -> GridCamera {
        GridCamera { source: source.into(), output: Some(output), name: String::new() }
    }

    fn grid(cameras: &[(&str, u32)]) -> Grid {
        Grid { cameras: cameras.iter().map(|(s, n)| camera(s, *n)).collect(), ..Grid::default() }
    }

    fn places(grid: &Grid) -> Vec<(u32, String)> {
        (0..MAX_STREAMS).filter_map(|n| Some((n, grid.at(n)?.source.clone()))).collect()
    }

    #[test]
    fn settings_without_cameras_are_the_picked_source_on_the_first_one_and_save_nothing() {
        let grid = Grid::load(&[], Some("phone"));
        assert_eq!(places(&grid), [(0, "phone".into())]);
        assert!(grid.saved().is_empty());
        assert!(Grid::load(&[], None).is_empty());
    }

    #[test]
    fn a_saved_grid_comes_back_as_it_was() {
        let saved = [camera("a", 2), camera("b", 0)];
        assert_eq!(Grid::load(&saved, Some("c")).saved(), saved, "a pick that isn't in it changes nothing at start");
        assert_eq!(Grid::load(&[camera("a", 2)], Some("a")).saved(), [camera("a", 2)], "one that was moved stays there");
        assert_eq!(places(&Grid::load(&[camera("a", 2)], Some("b"))), [(2, "b".into())], "one alone is whatever is picked");
    }

    #[test]
    fn a_damaged_grid_keeps_each_source_once_and_each_on_its_own() {
        let none = GridCamera { source: "d".into(), output: None, name: String::new() };
        let saved = [camera("a", 1), camera("a", 2), camera("b", 1), camera("", 3), camera("c", 40), none, camera("e", 0)];
        let grid = Grid::load(&saved, None);
        assert_eq!(places(&grid), [(0, "b".into()), (1, "a".into()), (2, "c".into()), (3, "e".into())]);
        assert_eq!(grid.picture_only(), ["d"]);
    }

    #[test]
    fn picking_a_source_takes_the_shown_ones_place_unless_its_in_already() {
        let mut one = grid(&[("a", 0)]);
        one.show(Some("a"), Some("b"));
        assert_eq!(places(&one), [(0, "b".into())]);
        let mut several = grid(&[("a", 0), ("b", 2)]);
        several.show(Some("a"), Some("b"));
        assert_eq!(places(&several), [(0, "a".into()), (2, "b".into())], "only shown");
        several.show(Some("b"), Some("c"));
        assert_eq!(places(&several), [(0, "a".into()), (2, "c".into())]);
        several.show(Some("gone"), Some("d"));
        assert_eq!(places(&several), [(0, "a".into()), (1, "d".into()), (2, "c".into())], "nothing to replace: next to them");
        several.show(Some("a"), None);
        assert_eq!(several.len(), 3);
    }

    #[test]
    fn a_source_is_only_ever_on_one_virtual_camera() {
        let mut g = grid(&[("a", 0), ("b", 1)]);
        assert!(g.put("a", 1));
        assert_eq!(places(&g), [(1, "a".into())]);
        assert!(!g.put("a", 1) && !g.put("", 0) && !g.put("c", MAX_STREAMS));
        assert_eq!((g.add("a"), g.add("c"), g.add("d"), g.add("e"), g.add("f")), (Some(1), Some(0), Some(2), Some(3), Some(4)), "the virtual cameras first");
        assert_eq!(["g", "h", "i", "j", "k"].map(|id| g.add(id)), [Some(5), Some(6), Some(7), Some(8), None]);
    }

    #[test]
    fn swapping_moves_one_to_an_empty_place_too() {
        let mut g = grid(&[("a", 0), ("b", 1)]);
        g.swap(0, 1);
        assert_eq!(places(&g), [(0, "b".into()), (1, "a".into())]);
        g.swap(1, 3);
        assert_eq!(places(&g), [(0, "b".into()), (3, "a".into())]);
        assert_eq!(g.sources(), ["b", "a"]);
    }

    #[test]
    fn a_phone_back_under_a_new_id_keeps_its_place() {
        let mut g = grid(&[("old", 1), ("b", 0)]);
        g.follow("old", "new");
        assert_eq!(places(&g), [(0, "b".into()), (1, "new".into())]);
        g.put("old", 3);
        g.follow("old", "new");
        assert_eq!(places(&g), [(0, "b".into()), (3, "new".into())]);
    }

    #[test]
    fn a_camera_only_in_the_picture_counts_while_the_picture_is_wanted() {
        let mut g = grid(&[("a", 0)]);
        g.keep_in_picture("b");
        assert_eq!((g.len(), g.only_output(), g.holds("b"), g.sources()), (1, Some(0), false, vec!["a".to_string()]));
        assert_eq!(g.saved().len(), 2, "it's there again after a restart");
        assert!(g.set_joined(false, true) && !g.set_joined(false, true));
        assert_eq!((g.len(), g.only_output(), g.sources()), (2, None, vec!["a".to_string(), "b".to_string()]));
        assert_eq!(Grid::load(&g.saved(), Some("a")).saved(), g.saved());
        assert_eq!(Grid::load(&g.saved(), Some("b")).saved(), g.saved(), "the one shown last can be one that's only in the picture");
        let mut off = Grid::load(&g.saved(), Some("a"));
        off.show(Some("a"), Some("b"));
        assert_eq!((places(&off), off.picture_only()), (vec![(0, "b".into())], vec!["a".to_string()]), "picked with the picture off, they change places");
        g.put("b", 0);
        g.keep_in_picture("a");
        assert_eq!((places(&g), g.picture_only()), (vec![(0, "b".into())], vec!["a".to_string()]), "they changed places");
        g.trade("a", "c");
        assert_eq!(g.picture_only(), ["c"]);
    }

    #[test]
    fn a_place_goes_before_the_cameras_only_kept_for_the_picture_now_and_after_a_restart() {
        let mut g = grid(&[("a", 0), ("s", 4), ("t", 5), ("u", 6), ("v", 7), ("w", 8)]);
        for id in ["p", "q"] {
            g.keep_in_picture(id);
        }
        assert_eq!((g.add("b"), g.add("c")), (Some(1), Some(2)));
        assert_eq!(g.picture_only(), ["q"], "the oldest gave way");
        assert!(g.put("d", 3));
        assert_eq!((g.saved().len(), g.picture_only().len()), (9, 0));
        let again = Grid::load(&g.saved(), Some("a"));
        assert_eq!(places(&again)[..4], [(0, "a".into()), (1, "b".into()), (2, "c".into()), (3, "d".into())]);
        assert_eq!(again.saved(), g.saved());
    }

    #[test]
    fn settings_with_too_many_cameras_lose_one_of_the_picture_not_one_with_a_place() {
        let none = |id: &str| GridCamera { source: id.into(), output: None, name: String::new() };
        let placed = |n: u32| camera(&format!("c{n}"), n);
        let grid = Grid::load(&[&[placed(0), none("p"), none("q")][..], &(1..8).map(placed).collect::<Vec<_>>()].concat(), Some("a"));
        assert_eq!(places(&grid).len(), 8);
        assert_eq!(grid.picture_only(), ["q"]);
    }

    #[test]
    fn one_that_joins_by_itself_takes_nothing_from_a_picture_in_use() {
        let mut g = grid(&[("a", 0), ("s", 4), ("t", 5), ("u", 6), ("v", 7), ("w", 8)]);
        for id in ["p", "q", "r"] {
            g.keep_in_picture(id);
        }
        g.set_joined(true, true);
        assert_eq!((g.add("b"), g.len()), (None, 9));
        assert_eq!(g.add("q"), Some(1), "it was in the picture already");
        assert!(g.put("b", 2), "a person's pick does");
        assert_eq!((g.len(), g.picture_only()), (9, vec!["r".to_string()]));
    }

    #[test]
    fn a_camera_past_the_virtual_ones_counts_while_something_shows_it() {
        let mut g = grid(&[("a", 0), ("e", 4)]);
        assert_eq!((g.len(), g.holds("e"), g.placed(), g.sources()), (1, false, 1, vec!["a".to_string()]));
        assert!(g.set_sent(["e".to_string()].into()) && !g.set_sent(["e".to_string()].into()));
        assert_eq!((g.len(), g.holds("e"), g.placed()), (2, true, 1));
        assert!(g.carriers().is_empty(), "the joined picture would go out in its place");
        g.set_sent(BTreeSet::new());
        assert!(g.set_joined(true, true));
        assert_eq!((g.holds("e"), g.carriers()), (true, vec!["e".to_string()]));
        g.set_joined(false, false);
        g.show(Some("a"), Some("e"));
        assert_eq!(places(&g), [(0, "e".into()), (4, "a".into())], "picked, it changes places with the shown one");
        assert_eq!(Grid::load(&g.saved(), Some("e")).saved(), g.saved());
    }
}
