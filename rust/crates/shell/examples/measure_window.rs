//! measure_window DUMP FOLDER FILE COMPONENT: what one of Telescope's windows costs in memory and time, read back from its saved file from the second run on.
use std::time::Instant;

/// Memory that is this process's own, in MB, without the program's file.
fn anon() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    s.lines().find(|l| l.starts_with("RssAnon")).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    i_slint_backend_testing::init_no_event_loop();
    telescope_shell::saved::use_folder(Some(a[2].clone().into()));
    let doc = std::fs::read_to_string(format!("{}/{}.slint", a[1], a[3])).unwrap();
    let mut files = Vec::new();
    for d in std::fs::read_dir(format!("{}/plugins", a[1])).unwrap().flatten() {
        for f in std::fs::read_dir(d.path()).unwrap().flatten() {
            files.push((format!("plugins/{}/{}", d.file_name().to_string_lossy(), f.file_name().to_string_lossy()), std::fs::read_to_string(f.path()).unwrap()));
        }
    }
    files.sort();
    let before = anon();
    let t = Instant::now();
    let def = telescope_shell::compile::compile(&format!("{}.slint", a[3]), &doc, files, &a[4]).unwrap();
    let got = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let _ui = def.create().unwrap();
    let (made, took) = (anon() - before, t.elapsed().as_secs_f64() * 1e3);
    // What Telescope does ten seconds later
    for _ in 0..2 {
        slint_interpreter::let_go_of_idle_code();
    }
    unsafe extern "C" { fn malloc_trim(pad: usize) -> i32; }
    unsafe { malloc_trim(0) };
    println!("REAL {} {} got in {got:.1} ms, made in {took:.1} ms, own memory {before:.1} MB before, {made:.1} MB more after, {:.1} MB more ten seconds later", a[1], a[3], anon() - before);
}
