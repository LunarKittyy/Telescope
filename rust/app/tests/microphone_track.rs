use slint::ComponentHandle;
use slint_interpreter::Compiler;
use std::path::PathBuf;
use telescope_shell::offscreen;

fn spin_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn settle() {
    for _ in 0..30 {
        offscreen::pump();
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
}

#[test]
fn the_microphone_meter_and_gain_slider_share_one_track() {
    use i_slint_backend_testing::ElementHandle;
    offscreen::install();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates/audio/ui/microphone.slint");
    let doc = format!("import {{ MicrophoneCard }} from \"{}\";\nimport {{ Theme }} from \"@ui-kit/ui-kit.slint\";\nexport {{ Theme }}\nexport component W inherits Window {{ width: 420px; height: 330px; MicrophoneCard {{ width: 400px; active: true; here: true; on: true; meter: {{ peak: 0.5, rms: 0.3, hold: 0.6, lit: \"\", muted: false, readout: \"-18 dB\", red: false }}; }} }}", path.display());
    let mut compiler = Compiler::default();
    compiler.set_library_paths([(telescope_ui_kit::LIBRARY.to_string(), telescope_ui_kit::library_path())].into_iter().collect());
    let result = spin_on(compiler.build_from_source(doc, PathBuf::from("/root/wrapper.slint")));
    assert!(result.diagnostics().all(|d| d.level() != slint_interpreter::DiagnosticLevel::Error));
    let w = result.component("W").unwrap().create().unwrap();
    w.show().unwrap();
    settle();
    // Where the drawn row has something that isn't the card's own colour: the runs of it, in px of the 2x picture. The meter is its
    // bar, then the clip dot; the slider is its track, then the readout.
    let pic = offscreen::draw(w.window(), 420.0, 330.0, 2.0).expect("a picture");
    let runs = |name: &str| {
        let e = ElementHandle::find_by_element_type_name(&w, name).next().unwrap_or_else(|| panic!("no {name}"));
        let y = ((e.absolute_position().y + e.size().height / 2.0) * 2.0) as usize;
        let row: Vec<[u8; 3]> = (0..pic.width as usize).map(|x| { let i = (y * pic.width as usize + x) * 4; [pic.rgba[i], pic.rgba[i + 1], pic.rgba[i + 2]] }).collect();
        // The card's colour, read just inside its left edge
        let card = row[2 * 16 + 4];
        let differs = |c: &[u8; 3]| c.iter().zip(card).any(|(a, b)| a.abs_diff(b) > 3);
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (x, c) in row.iter().enumerate() {
            if differs(c) {
                match runs.last_mut() {
                    Some(last) if x - last.1 <= 4 => last.1 = x + 1,
                    _ => runs.push((x, x + 1)),
                }
            }
        }
        runs
    };
    let (meter, slider) = (runs("LevelMeter"), runs("Slider"));
    // Past the row's icon and before its readout (the 2x picture's x from 100 to 700): the bar and the track start at one x, and the
    // clip dot, the last thing of the meter, ends where the track does
    let inside = |r: Vec<(usize, usize)>| r.into_iter().filter(|r| r.0 >= 100 && r.0 < 700).collect::<Vec<_>>();
    let (meter, slider) = (inside(meter), inside(slider));
    assert_eq!(meter[0].0, slider[0].0, "starts: {meter:?} {slider:?}");
    assert!((meter.last().unwrap().1 as i64 - slider.last().unwrap().1 as i64).abs() <= 1, "ends: {meter:?} {slider:?}");
}
