use super::*;

/// A picture of soft colour waves with a darker upright shape in the middle.
fn picture() -> Vec<u8> {
    (0..WIDTH * HEIGHT).flat_map(|i| {
        let (x, y) = ((i % WIDTH) as f32 / WIDTH as f32 - 0.5, (i / WIDTH) as f32 / HEIGHT as f32);
        let body = (x * x * 40.0 + (y - 0.7) * (y - 0.7) * 4.0 < 1.0) || (x * x * 90.0 + (y - 0.25) * (y - 0.25) * 30.0 < 1.0);
        let base = 150.0 + 60.0 * (x * 9.0).sin() * (y * 5.0).cos();
        [base, base * 0.9, base * 0.7].map(|v| if body { v * 0.4 } else { v } as u8)
    }).collect()
}

#[test]
fn the_layers_use_every_weight_and_only_read_what_was_written_before() {
    let net = Net::shared();
    assert_eq!(net.layers.len(), 46);
    for (i, layer) in net.layers.iter().enumerate() {
        assert!(i == 0 || layer.from < layer.to, "{layer:?}");
        assert_eq!((layer.outs % PANEL, layer.weights < net.weights.len()), (if layer.kind == Kind::Last { 4 } else { 0 }, true), "{layer:?}");
    }
    assert_eq!(net.answer + WIDTH * HEIGHT / 4, net.room);
}

#[test]
fn every_way_of_running_it_gives_the_same_mask() {
    let picture = picture();
    let aware: Vec<Aware> = (0..WIDTH * HEIGHT).map(|i| [((i % 97) as f32 / 48.0) - 1.0, (i % 5) as f32 / 4.0, 1.0, (i % 7) as f32 / 6.0]).collect();
    let mut runner = Runner::default();
    let fast = runner.run(&picture, &aware, (WIDTH, HEIGHT));
    let plain = cpu::scalar_switch::plain(|| runner.run(&picture, &aware, (WIDTH, HEIGHT)));
    assert!(fast.iter().zip(&plain).all(|(a, b)| a.abs_diff(*b) <= 1));
    assert_eq!(fast, runner.run(&picture, &aware, (WIDTH, HEIGHT)), "nothing of the last run is left");
}

#[test]
fn nobody_is_in_a_plain_picture() {
    let mask = Runner::default().run(&[90; WIDTH * HEIGHT * 3], &[], (WIDTH, HEIGHT));
    let seen = mask.iter().filter(|&&v| v > 127).count();
    assert!(seen < WIDTH * HEIGHT / 50, "{seen} pixels");
}

#[test]
fn small_floats_are_read_exactly() {
    for (half, value) in [(0x3c00, 1.0), (0xc000, -2.0), (0x0000, 0.0), (0x3555, 0.333_251_95), (0x0001, 5.960_464_5e-8), (0x8400, -6.103_515_6e-5)] {
        assert_eq!(from_half(half), value, "{half:04x}");
    }
}

#[test]
fn the_plain_model_takes_only_colours_and_says_something_of_its_own() {
    let (picture, told) = (picture(), vec![[1.0; 4]; WIDTH * HEIGHT]);
    let mut plain = Runner::of(Net::plain());
    let says = plain.run(&picture, &[], (WIDTH, HEIGHT));
    assert_eq!(says, plain.run(&picture, &told, (WIDTH, HEIGHT)), "what is known of the pictures before makes no difference");
    assert_ne!(says, Runner::default().run(&picture, &[], (WIDTH, HEIGHT)));
    assert_eq!(Net::plain().room, Net::shared().room);
}
