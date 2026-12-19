//! On Linux, from `rust/`, run `cargo run --release -p telescope-link --example udp_receive_cost`.

#[cfg(target_os = "linux")]
fn main() {
    use std::time::{Duration, Instant};
    use telescope_core::media::VideoFeed;
    use telescope_link::feeds::StopHandle;
    use telescope_link::https::PhoneAuth;
    use telescope_link::udp::UdpFeed;

    for (name, bytes) in [("1080p, 60 KB frames", 60_000), ("4K, 250 KB frames", 250_000)] {
        let (url, sender) = phone(bytes);
        let mut feed = UdpFeed::open(&url, &PhoneAuth::new("local-benchmark", ""), Duration::from_secs(2), StopHandle::default()).unwrap();
        let (mut got, start, sw0, cpu0) = (0, Instant::now(), switches(), cpu_us());
        while got < 90 && start.elapsed() < Duration::from_secs(6) {
            if feed.read().is_err() {
                break;
            }
            feed.decoded();
            got += 1;
        }
        let secs = start.elapsed().as_secs_f64();
        println!("{name}: {got} frames, {:.0} switches/s, {:.3} ms thread CPU per frame", (switches() - sw0) as f64 / secs, (cpu_us() - cpu0) as f64 / 1000.0 / got.max(1) as f64);
        sender.join().unwrap();
    }
}

#[cfg(target_os = "linux")]
fn phone(frame_size: usize) -> (String, std::thread::JoinHandle<()>) {
    use base64::Engine;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, UdpSocket};
    use std::time::{Duration, Instant};
    use telescope_link::udp::{header, Seal, FLAG_KEY, MAX_PAYLOAD, TO_DESKTOP};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let sender = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let path = line.split_whitespace().nth(1).unwrap();
        let port: u16 = path.split_once("?port=").unwrap().1.parse().unwrap();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                break;
            }
        }
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let key = [7u8; 32];
        let encoded = base64::engine::general_purpose::STANDARD.encode(key);
        let hello = format!("{{\"key\":\"{encoded}\",\"port\":{}}}\n", socket.local_addr().unwrap().port());
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-udp\r\n\r\n{hello}").unwrap();
        let (_, client) = socket.recv_from(&mut [0u8; 2048]).unwrap();
        assert_eq!(port, client.port());
        let mut seal = Seal::new(&key, TO_DESKTOP).unwrap();
        let frame = vec![7u8; frame_size];
        let count = frame_size.div_ceil(MAX_PAYLOAD) as u16;
        for seq in 0..90 {
            let began = Instant::now();
            let flags = if seq % 30 == 0 { FLAG_KEY } else { 0 };
            for (index, piece) in frame.chunks(MAX_PAYLOAD).enumerate() {
                let mut packet = header(seq, index as u16, count, flags).to_vec();
                packet.extend_from_slice(piece);
                socket.send_to(&seal.seal(&packet), client).unwrap();
            }
            std::thread::sleep(Duration::from_millis(33).saturating_sub(began.elapsed()));
        }
    });
    (format!("http://{address}/v1/video.udp"), sender)
}

#[cfg(target_os = "linux")]
fn switches() -> i64 {
    // SAFETY: rusage is plain integers, so all zeroes is a valid value
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: the call fills the struct it's given
    unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) };
    u.ru_nvcsw + u.ru_nivcsw
}

#[cfg(target_os = "linux")]
fn cpu_us() -> i64 {
    // SAFETY: rusage is plain integers, so all zeroes is a valid value
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: the call fills the struct it's given
    unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) };
    (u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1_000_000 + u.ru_utime.tv_usec + u.ru_stime.tv_usec
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Thread CPU and context switch measurements require Linux.");
}
