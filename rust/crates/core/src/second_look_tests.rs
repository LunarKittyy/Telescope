use super::*;

const SIZE: (u32, u32) = (1920, 1080);
const CELLS: (usize, usize) = (240, 135);
const MANY: usize = CELLS.0 * CELLS.1;
const GRID: (usize, usize) = (256, 144);

impl SecondLook {
    /// Waits for the look that is on its way, if any.
    pub fn wait(&mut self) {
        let Some(answer) = self.answer.take() else { return };
        if let Ok(answer) = answer.into_inner().unwrap().recv() {
            (self.judge, self.said, self.way) = answer;
        }
        self.out = false;
    }
}

/// A grey picture as cells, with each camera's own noise and a brighter box.
fn picture(level: u8, noise: u32, lit: Option<(usize, usize, usize)>) -> [Vec<u8>; 3] {
    let luma = (0..MANY).map(|i| {
        let (x, y) = (i % CELLS.0, i / CELLS.0);
        let inside = lit.is_some_and(|(bx, by, side)| (bx..bx + side).contains(&x) && (by..by + side).contains(&y));
        level + if inside { 60 } else { 0 } + ((i as u32 * 7919 + noise * 104_729) % 7) as u8
    }).collect();
    [luma, vec![128; MANY], vec![128; MANY]]
}

/// Ones in a box of the first model's pixels, given as shares of the picture.
fn boxed(boxes: &[[f32; 4]]) -> Vec<f32> {
    (0..GRID.0 * GRID.1).map(|i| {
        let (x, y) = ((i % GRID.0) as f32 / GRID.0 as f32, (i / GRID.0) as f32 / GRID.1 as f32);
        f32::from(u8::from(boxes.iter().any(|[l, t, w, h]| (*l..l + w).contains(&x) && (*t..t + h).contains(&y))))
    }).collect()
}

/// Since when each cell stood still when only these boxes moved, at 6 s.
fn moved(boxes: &[[f32; 4]]) -> Vec<f32> {
    let here = moved_to(&boxed(boxes), View::whole(SIZE), View { grid: CELLS, at: Area::WHOLE });
    here.iter().map(|m| if *m > 0.0 { 5.9 } else { -PICTURE }).collect()
}

fn look(mine: &[[f32; 4]], moving: &[[f32; 4]]) -> Look {
    Look { view: View::whole(SIZE), way: 0, colours: Default::default(), mine: boxed(mine), moved: moved(moving), cells: CELLS }
}

const SOMEONE: [f32; 4] = [0.4, 0.2, 0.2, 0.8];
const CHAIR: [f32; 4] = [0.7, 0.5, 0.2, 0.4];
const LATER: Turn = Turn { at: 6.0, early: false, of: 0, claim: None };

/// What is let go of in the middle of a box after some looks.
fn goes(looks: usize, turn: Turn, look: &Look, sees: &[[f32; 4]], [l, t, w, h]: [f32; 4]) -> bool {
    let mut judge = Judge::default();
    let said = (0..looks).map(|_| judge.judge(turn, look, &boxed(sees))).last().unwrap();
    let at = ((t + h / 2.0) * 270.0) as usize * 480 + ((l + w / 2.0) * 480.0) as usize;
    said.gone.is_some_and(|gone| gone[at] > 0)
}

#[test]
fn a_chair_the_second_model_does_not_see_goes_at_the_second_look_and_the_person_stays() {
    let look = look(&[SOMEONE, CHAIR], &[SOMEONE]);
    assert_eq!([1, 2].map(|n| goes(n, LATER, &look, &[SOMEONE], CHAIR)), [false, true]);
    assert!(!goes(2, LATER, &look, &[SOMEONE], SOMEONE));
    assert!(goes(1, Turn { early: true, ..LATER }, &look, &[SOMEONE], CHAIR), "in the first second one look is enough");
}

#[test]
fn what_moves_or_is_small_or_is_seen_as_a_person_stays() {
    for (what, look, sees) in [
        ("a chair that turns", look(&[SOMEONE, CHAIR], &[SOMEONE, CHAIR]), [SOMEONE, SOMEONE]),
        ("someone who sits still", look(&[SOMEONE, CHAIR], &[SOMEONE]), [SOMEONE, CHAIR]),
    ] {
        assert!(!goes(3, LATER, &look, &sees, CHAIR), "{what}");
    }
    let small = [0.8, 0.5, 0.05, 0.05];
    assert!(!goes(3, LATER, &look(&[SOMEONE, small], &[SOMEONE]), &[SOMEONE], small), "a small thing");
}

#[test]
fn what_was_let_go_of_may_be_a_person_again_once_it_moves_on_its_own() {
    let says = |mut then: Look, sees: &[[f32; 4]]| {
        let mut judge = Judge::default();
        // The chair goes at the second look and at the third nobody is near it any more
        for mine in [&[SOMEONE, CHAIR][..], &[SOMEONE, CHAIR], &[SOMEONE]] {
            judge.judge(LATER, &look(mine, &[SOMEONE]), &boxed(&[SOMEONE]));
        }
        then.moved.iter_mut().filter(|at| **at > 0.0).for_each(|at| *at = 6.9);
        judge.judge(Turn { at: 7.0, ..LATER }, &then, &boxed(sees)).gone.map_or(0, |gone| gone[190 * 480 + 384])
    };
    let raised = [CHAIR[0], CHAIR[1], CHAIR[2], CHAIR[3] / 4.0];
    assert_eq!(says(look(&[SOMEONE], &[SOMEONE, raised]), &[SOMEONE]), AGAIN);
    assert_eq!(says(look(&[SOMEONE], &[SOMEONE]), &[SOMEONE]), 0, "it still stands there");
    assert_eq!(says(look(&[SOMEONE, raised], &[SOMEONE, raised]), &[SOMEONE, raised]), 0, "somebody is in front of it");
}

#[test]
fn a_second_model_that_misses_the_one_who_moves_is_not_believed() {
    let look = look(&[SOMEONE, CHAIR], &[SOMEONE]);
    let half = [SOMEONE[0], SOMEONE[1], SOMEONE[2], SOMEONE[3] / 2.0];
    assert!(!goes(3, LATER, &look, &[half], CHAIR));
}

#[test]
fn nobody_is_there_only_while_nothing_moves_and_nobody_is_seen() {
    let says = |moving: &[[f32; 4]], sees: &[[f32; 4]]| Judge::default().judge(LATER, &look(&[CHAIR], moving), &boxed(sees)).nobody;
    assert_eq!([says(&[], &[]), says(&[SOMEONE], &[]), says(&[], &[SOMEONE])], [true, false, false]);
}

#[test]
fn only_what_the_view_shows_is_judged() {
    let view = View { grid: (192, 192), at: Area { x: 0.0, y: 0.0, w: 0.6, h: 1.0 } };
    let mut judge = Judge::default();
    let look = Look { view, mine: vec![1.0; 192 * 192], ..look(&[], &[]) };
    let gone = [0, 1].map(|_| judge.judge(LATER, &look, &[0.0; 192 * 192])).into_iter().last().unwrap().gone.unwrap();
    assert_eq!([100, 400].map(|x| gone[135 * 480 + x]), [1, 0]);
}

#[test]
fn noise_and_light_are_no_movement_and_a_thing_that_moves_is() {
    let mut stood = Stood::default();
    for n in 0..30u32 {
        // The light rises by 30 levels meanwhile
        stood.see(&picture(80 + n as u8, n, None), CELLS, n as f32 * PICTURE, n == 0);
        assert!(n == 0 || !stood.stirred(), "picture {n}");
    }
    stood.see(&picture(110, 30, Some((100, 60, 10))), CELLS, 1.0, false);
    let at = |x: usize, y: usize| stood.moved().0[y * CELLS.0 + x];
    assert!(stood.stirred());
    assert_eq!((at(105, 65), at(20, 20)), (1.0, -PICTURE));
    assert_eq!((stood.moved_after(1.0), stood.moved_after(0.9) < 0.02), (0.0, true));
}

#[test]
fn cells_are_as_many_in_every_shape() {
    assert_eq!([(1920, 1080), (1280, 720), (1080, 1920), (640, 480)].map(cells), [CELLS, CELLS, (135, 240), (208, 156)]);
    for size in [(1, 4000), (4000, 1), (2, 2), (8192, 100)] {
        let (w, h) = cells(size);
        assert!(w >= 8 && h >= 8 && w * h < 36_000, "{size:?}: {w} x {h}");
    }
}

/// The seconds at which looks are taken when each takes `takes` pictures.
fn taken(apart_ms: u64, takes: usize, effort: u8) -> Vec<f32> {
    let (mut second, mut at, mut left) = (SecondLook::default(), Vec::new(), 0);
    for n in 0..=3500 / apart_ms {
        let now = second.time(1_000_000_000 + n * apart_ms * 1_000_000, n > 0);
        if left == 1 {
            let of = Turn { at: 0.0, early: false, of: second.began, claim: None };
            second.missed(of);
        }
        left = usize::saturating_sub(left, 1);
        if let Some(turn) = second.turn(now, effort, None) {
            assert_eq!(left, 0, "never two at once");
            at.push(turn.at);
            left = takes;
        }
    }
    at
}

#[test]
fn looks_come_three_times_in_the_first_second_and_then_each_second() {
    assert_eq!(taken(33, 3, 0).iter().map(|t| (t * 10.0).round()).collect::<Vec<_>>(), [1.0, 3.0, 7.0, 10.0, 20.0, 30.0]);
    assert_eq!(taken(100, 1, 0).len(), 6, "at ten pictures a second too");
    assert!(taken(33, 60, 0).len() < 4, "a slow look only makes them rarer");
    assert_eq!(taken(33, 3, 1).len(), 5, "and so does an app that is behind");
}

#[test]
fn an_answer_for_a_stream_that_began_anew_is_dropped() {
    let mut second = SecondLook::default();
    second.time(5, false);
    second.has_said(Said { at: 0.0, nobody: true, gone: None });
    let turn = Turn { at: 0.0, early: false, of: 5, claim: None };
    second.time(9_000_000_000, false);
    assert_eq!(second.said(), None);
    second.look(turn, || panic!("nobody wants it any more"));
    assert!(second.answer.is_none());
}

#[test]
fn a_look_that_breaks_is_left_out_and_the_next_one_works() {
    let mut second = SecondLook::default();
    for broken in [true, false] {
        second.next = 0;
        let turn = second.turn(1.0, 0, None).unwrap();
        second.look(turn, move || (!broken).then(|| Look { colours: [100, 128, 128].map(|v| vec![v; GRID.0 * GRID.1]), ..look(&[], &[]) }));
        second.wait();
        assert_eq!((second.said().is_none(), second.out), (broken, false));
    }
}

#[test]
fn a_claimed_turn_is_looked_at_as_soon_as_nothing_else_is() {
    let claim = Some(Claim { way: 1, person: Area::WHOLE });
    let mut second = SecondLook { next: 1 << 20, ..SecondLook::default() };
    let turn = second.turn(1.0, 1, claim).unwrap();
    assert_eq!((turn.claim, second.turn(1.0, 0, claim)), (claim, None));
    second.look(turn, || Some(Look { colours: [100, 128, 128].map(|v| vec![v; GRID.0 * GRID.1]), ..look(&[], &[]) }));
    second.wait();
    assert_eq!((second.said(), second.way()), (None, Some(WaySaid { claimed: Some(1), agrees: false, certain: 0.0 })), "nobody is in a grey picture");
    assert_eq!((second.way(), second.out), (None, false));
}

#[test]
fn a_turn_is_backed_where_it_stands_somebody_up_who_is_where_it_said() {
    let view = View::whole(SIZE);
    let asked = |at: [f32; 4], certain: f32| Asked { sure: boxed(&[at]).iter().map(|v| (v * 255.0) as u8).collect(), certain };
    let claim = |[x, y, w, h]: [f32; 4]| Claim { way: 1, person: Area { x, y, w, h } };
    // It sees someone lying down as well, only less certainly
    let lying = asked(SOMEONE, 0.5);
    assert!(backed(&asked(SOMEONE, 0.9), &lying, claim(SOMEONE), view));
    assert!(backed(&asked(SOMEONE, 0.47), &lying, claim(SOMEONE), view), "it can't tell, and the first model can");
    assert!(!backed(&asked(SOMEONE, 0.4), &lying, claim(SOMEONE), view), "clearly worse");
    assert!(!backed(&asked(SOMEONE, 0.9), &lying, claim(CHAIR), view), "somewhere else");
    let nobody = asked([0.0; 4], 0.0);
    assert!(!backed(&asked([0.0; 4], 0.9), &nobody, claim(CHAIR), view), "nobody either way");
    assert_eq!([0.7, 0.85].map(|certain| backed(&asked(SOMEONE, certain), &nobody, claim(SOMEONE), view)), [false, true], "only there when turned");
}

#[test]
fn every_look_says_whether_the_way_up_is_right() {
    let grey = |way: u8| Look { way, colours: [100, 128, 128].map(|v| vec![v; GRID.0 * GRID.1]), ..look(&[], &[]) };
    let mut second = SecondLook::default();
    for (way, agrees) in [(0, true), (2, false)] {
        second.next = 0;
        let turn = second.turn(1.0, 0, None).unwrap();
        second.look(turn, move || Some(grey(way)));
        second.wait();
        assert_eq!((second.way(), second.said().is_some()), (Some(WaySaid { claimed: None, agrees, certain: 0.0 }), true), "nobody is there to be turned");
    }
}
