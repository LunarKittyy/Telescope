//! Test streams made with this FFmpeg's encoders: H.264 and H.265 framed like the phone sends it, and JPEGs.

use ffmpeg_sys_next as ff;
use std::ffi::CString;
use std::ptr;
use telescope_core::h264::Standard;
use telescope_core::media::ACCESS_UNIT_DELIMITER;

/// Encodes flat frames (Y as each value is, every U and V the same) with the given pixel format and options.
fn encode(name: &str, values: &[u8], chroma: (u8, u8), w: u32, h: u32, fmt: ff::AVPixelFormat, opts: &[(&str, &str)]) -> Option<Vec<Vec<u8>>> {
    encode_with(name, values.len(), w, h, fmt, opts, &|i, plane, pw, ph| vec![[values[i], chroma.0, chroma.1][plane]; pw * ph])
}

/// Encodes `count` frames whose planes fill(frame, plane, plane width, plane height) hands out.
fn encode_with(name: &str, count: usize, w: u32, h: u32, fmt: ff::AVPixelFormat, opts: &[(&str, &str)],
               fill: &dyn Fn(usize, usize, usize, usize) -> Vec<u8>) -> Option<Vec<Vec<u8>>> {
    encode_with_pts(name, count, w, h, fmt, opts, fill).map(|packets| packets.into_iter().map(|(p, _)| p).collect())
}

/// encode_with, each packet with the index of the picture in it (the pts the encoder gave it), which differs from the packet's place when the encoder reorders.
fn encode_with_pts(name: &str, count: usize, w: u32, h: u32, fmt: ff::AVPixelFormat, opts: &[(&str, &str)],
                   fill: &dyn Fn(usize, usize, usize, usize) -> Vec<u8>) -> Option<Vec<(Vec<u8>, i64)>> {
    // SAFETY: plain libavcodec encoding; everything allocated here is freed before returning
    unsafe {
        let cname = CString::new(name).unwrap();
        let codec = ff::avcodec_find_encoder_by_name(cname.as_ptr());
        if codec.is_null() {
            eprintln!("this FFmpeg has no {name} encoder; skipped");
            return None;
        }
        let mut ctx = ff::avcodec_alloc_context3(codec);
        (*ctx).width = w as i32;
        (*ctx).height = h as i32;
        (*ctx).pix_fmt = fmt;
        (*ctx).time_base = ff::AVRational { num: 1, den: 30 };
        let mut dict = ptr::null_mut();
        for (k, v) in opts {
            let (k, v) = (CString::new(*k).unwrap(), CString::new(*v).unwrap());
            ff::av_dict_set(&mut dict, k.as_ptr(), v.as_ptr(), 0);
        }
        let r = ff::avcodec_open2(ctx, codec, &mut dict);
        ff::av_dict_free(&mut dict);
        if r < 0 {
            ff::avcodec_free_context(&mut ctx);
            eprintln!("the {name} encoder didn't open; skipped");
            return None;
        }
        let mut frame = ff::av_frame_alloc();
        (*frame).width = w as i32;
        (*frame).height = h as i32;
        (*frame).format = fmt as i32;
        ff::av_frame_get_buffer(frame, 0);
        let mut pkt = ff::av_packet_alloc();
        let mut out = Vec::new();
        // 4:2:2 keeps every row of chroma
        let (cw, ch) = (w.div_ceil(2) as usize, if fmt == ff::AVPixelFormat::AV_PIX_FMT_YUVJ422P { h as usize } else { h.div_ceil(2) as usize });
        for i in 0..count {
            ff::av_frame_make_writable(frame);
            for (plane, pw, ph) in [(0, w as usize, h as usize), (1, cw, ch), (2, cw, ch)] {
                let (data, stride) = ((*frame).data[plane], (*frame).linesize[plane] as usize);
                let pixels = fill(i, plane, pw, ph);
                for row in 0..ph {
                    ptr::copy_nonoverlapping(pixels.as_ptr().add(row * pw), data.add(row * stride), pw);
                }
            }
            (*frame).pts = i as i64;
            ff::avcodec_send_frame(ctx, frame);
            while ff::avcodec_receive_packet(ctx, pkt) == 0 {
                out.push((std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec(), (*pkt).pts));
                ff::av_packet_unref(pkt);
            }
        }
        ff::avcodec_send_frame(ctx, ptr::null());
        while ff::avcodec_receive_packet(ctx, pkt) == 0 {
            out.push((std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec(), (*pkt).pts));
            ff::av_packet_unref(pkt);
        }
        ff::av_packet_free(&mut pkt);
        ff::av_frame_free(&mut frame);
        ff::avcodec_free_context(&mut ctx);
        Some(out)
    }
}

/// The encoder for a standard and what it needs to send low-delay Annex B with parameter sets at each keyframe.
fn low_delay(standard: Standard) -> (&'static str, Vec<(&'static str, &'static str)>) {
    let mut opts = vec![("tune", "zerolatency"), ("bf", "0"), ("preset", "ultrafast")];
    match standard {
        Standard::H264 => ("libx264", opts),
        Standard::H265 => {
            opts.push(("x265-params", "log-level=none:repeat-headers=1"));
            ("libx265", opts)
        }
    }
}

/// The packets with a delimiter after each, as a feed gives them.
fn ended(standard: Standard, packets: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    packets.into_iter().map(|p| [&p, standard.delimiter()].concat()).collect()
}

/// Annex-B H.264 of flat grey frames, one packet per value, framed like the phone sends them: no B-frames, and a
/// delimiter after each packet. gop: frames between keyframes.
pub fn h264(values: &[u8], w: u32, h: u32, gop: u32) -> Option<Vec<Vec<u8>>> {
    greys(Standard::H264, values, w, h, gop)
}

/// h264() in either standard. None without its encoder.
pub fn greys(standard: Standard, values: &[u8], w: u32, h: u32, gop: u32) -> Option<Vec<Vec<u8>>> {
    let g = gop.to_string();
    // As BGR greys turn into YUV: the limited range
    let limited: Vec<u8> = values.iter().map(|&v| (16.0 + v as f64 * 219.0 / 255.0).round() as u8).collect();
    let (name, opts) = low_delay(standard);
    let packets = encode(name, &limited, (128, 128), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P, &[&opts[..], &[("g", &g)]].concat())?;
    Some(ended(standard, packets))
}

/// Greys in H.265 the way encoders with an open GOP send them: a key picture every 8, then pictures that are shown before it and need the ones from before it too.
pub fn h265_open_gop(values: &[u8], w: u32, h: u32) -> Option<Vec<Vec<u8>>> {
    encode("libx265", values, (128, 128), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P,
           &[("preset", "ultrafast"), ("g", "8"), ("bf", "3"), ("x265-params", "open-gop=1:b-adapt=0:scenecut=0:repeat-headers=1:log-level=none")])
}

/// Greys as bare access units, with no delimiter, each picture cut into `slices` slices. None without libx264.
#[cfg(test)]
pub fn h264_bare(values: &[u8], w: u32, h: u32, slices: u32) -> Option<Vec<Vec<u8>>> {
    // zerolatency would otherwise cut a slice for every thread
    let params = format!("sliced-threads=0:threads=1:slices={slices}");
    let limited: Vec<u8> = values.iter().map(|&v| (16.0 + v as f64 * 219.0 / 255.0).round() as u8).collect();
    encode("libx264", &limited, (128, 128), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P,
           &[("tune", "zerolatency"), ("g", "5"), ("bf", "0"), ("preset", "ultrafast"), ("x264-params", &params)])
}

/// Greys as h264() has them, but encoded with B-frames, so the packets come in decoding order, which isn't the order the pictures were taken in:
/// each with the index of its picture in values, framed like the phone sends them (a delimiter after each). None without libx264.
pub fn h264_reordered(values: &[u8], w: u32, h: u32) -> Option<Vec<(Vec<u8>, usize)>> {
    let limited: Vec<u8> = values.iter().map(|&v| (16.0 + v as f64 * 219.0 / 255.0).round() as u8).collect();
    let packets = encode_with_pts("libx264", limited.len(), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P,
                                  &[("bf", "2"), ("b-adapt", "0"), ("b-pyramid", "none"), ("scenecut", "0"), ("g", "100"), ("preset", "veryfast")],
                                  &|i, plane, pw, ph| vec![[limited[i], 128, 128][plane]; pw * ph])?;
    Some(packets.into_iter().map(|(p, pts)| ([p, ACCESS_UNIT_DELIMITER.to_vec()].concat(), pts as usize)).collect())
}

/// Opus packets of 20 ms each, mono at 48 kHz, of a tone peaking at `peak`: what a browser's mic sends. None without libopus.
pub fn opus_tone(packets: usize, peak: f64) -> Option<Vec<Vec<u8>>> {
    sound(false, 1, packets, &|n| (n as f64 / 5.0).sin() * peak / 32768.0).map(|(packets, _)| packets)
}

/// `count` packets of AAC (or Opus) at 48 kHz and the codec's own header. The packets begin with the sound's first sample.
pub fn sound(aac: bool, channels: usize, count: usize, sample: &dyn Fn(usize) -> f64) -> Option<(Vec<Vec<u8>>, Vec<u8>)> {
    let (name, format, samples) = if aac { (c"aac", ff::AVSampleFormat::AV_SAMPLE_FMT_FLTP, 1024) } else { (c"libopus", ff::AVSampleFormat::AV_SAMPLE_FMT_FLT, 960) };
    // SAFETY: plain libavcodec encoding; everything allocated here is freed before returning
    unsafe {
        let codec = ff::avcodec_find_encoder_by_name(name.as_ptr());
        if codec.is_null() {
            eprintln!("this FFmpeg has no {name:?} encoder; skipped");
            return None;
        }
        let mut ctx = ff::avcodec_alloc_context3(codec);
        (*ctx).sample_rate = 48000;
        (*ctx).sample_fmt = format;
        (*ctx).bit_rate = 64000 * channels as i64;
        (*ctx).time_base = ff::AVRational { num: 1, den: 48000 };
        ff::av_channel_layout_default(&mut (*ctx).ch_layout, channels as i32);
        if ff::avcodec_open2(ctx, codec, ptr::null_mut()) < 0 {
            ff::avcodec_free_context(&mut ctx);
            eprintln!("the {name:?} encoder didn't open; skipped");
            return None;
        }
        let header = std::slice::from_raw_parts((*ctx).extradata, (*ctx).extradata_size as usize).to_vec();
        let mut frame = ff::av_frame_alloc();
        (*frame).nb_samples = samples as i32;
        (*frame).format = format as i32;
        (*frame).sample_rate = 48000;
        ff::av_channel_layout_default(&mut (*frame).ch_layout, channels as i32);
        ff::av_frame_get_buffer(frame, 0);
        let mut pkt = ff::av_packet_alloc();
        let mut out = Vec::new();
        // AAC's first packet is the encoder starting up, and its last sample comes a packet late
        for i in 0..count + usize::from(aac) {
            ff::av_frame_make_writable(frame);
            for channel in 0..channels {
                for n in 0..samples {
                    let (plane, at) = if aac { (channel, n) } else { (0, n * channels + channel) };
                    *((*frame).data[plane] as *mut f32).add(at) = sample(i * samples + n) as f32;
                }
            }
            (*frame).pts = (i * samples) as i64;
            ff::avcodec_send_frame(ctx, frame);
            while ff::avcodec_receive_packet(ctx, pkt) == 0 {
                if !aac || (*pkt).pts >= 0 {
                    out.push(std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec());
                }
                ff::av_packet_unref(pkt);
            }
        }
        ff::avcodec_send_frame(ctx, ptr::null());
        while ff::avcodec_receive_packet(ctx, pkt) == 0 {
            out.push(std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec());
            ff::av_packet_unref(pkt);
        }
        out.truncate(count);
        ff::av_packet_free(&mut pkt);
        ff::av_frame_free(&mut frame);
        ff::avcodec_free_context(&mut ctx);
        Some((out, header))
    }
}

/// A JPEG of a flat grey.
pub fn jpeg(value: u8, w: u32, h: u32) -> Vec<u8> {
    encode("mjpeg", &[value], (128, 128), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUVJ420P, &[]).and_then(|mut p| p.pop()).expect("FFmpeg always has its MJPEG encoder")
}

/// A 4:2:2 JPEG of a flat grey, which swscale has to convert.
pub fn jpeg_422(value: u8, w: u32, h: u32) -> Vec<u8> {
    encode("mjpeg", &[value], (128, 128), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUVJ422P, &[]).and_then(|mut p| p.pop()).expect("FFmpeg always has its MJPEG encoder")
}

/// One flat picture with these Y, U and V values as they are in the stream, saying in its headers what matrix
/// ("bt709") and range ("tv" or "pc") they are in. Framed as h264() is.
pub fn flat_yuv(standard: Standard, (y, u, v): (u8, u8, u8), w: u32, h: u32, matrix: &str, range: &str) -> Option<Vec<Vec<u8>>> {
    let (name, opts) = low_delay(standard);
    let packets = encode(name, &[y], (u, v), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P, &[&opts[..], &[("colorspace", matrix), ("color_range", range)]].concat())?;
    Some(ended(standard, packets))
}

/// flat_yuv() in H.264.
pub fn h264_yuv(y: u8, u: u8, v: u8, w: u32, h: u32, matrix: &str, range: &str) -> Option<Vec<Vec<u8>>> {
    flat_yuv(Standard::H264, (y, u, v), w, h, matrix, range)
}

/// A JPEG of a flat colour with these full-range Y, U and V values.
pub fn jpeg_yuv(y: u8, u: u8, v: u8, w: u32, h: u32) -> Vec<u8> {
    encode("mjpeg", &[y], (u, v), w, h, ff::AVPixelFormat::AV_PIX_FMT_YUVJ420P, &[]).and_then(|mut p| p.pop()).expect("FFmpeg always has its MJPEG encoder")
}

/// H.264 of upright stripes, a block wide each and as bright as these two in turn, framed as h264() is.
pub fn h264_stripes(luma: [u8; 2], count: usize, w: u32, h: u32) -> Option<Vec<Vec<u8>>> {
    let (name, opts) = low_delay(Standard::H264);
    let plane = |_: usize, plane: usize, pw: usize, ph: usize| (0..pw * ph).map(|i| if plane == 0 { luma[i % pw / 16 % 2] } else { 128 }).collect();
    Some(ended(Standard::H264, encode_with(name, count, w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P, &opts, &plane)?))
}

/// H.264 of greys with noise on them so frames span several datagrams, a keyframe every `gop`, framed as h264() is.
pub fn h264_noisy(values: &[u8], w: u32, h: u32, gop: u32) -> Option<Vec<Vec<u8>>> {
    let g = gop.to_string();
    let values = values.to_vec();
    let count = values.len();
    let plane = move |i: usize, plane: usize, pw: usize, ph: usize| -> Vec<u8> {
        if plane > 0 {
            return vec![128; pw * ph];
        }
        let base = (16.0 + values[i] as f64 * 219.0 / 255.0).round() as u32;
        let mut seed = i as u32 + 1;
        (0..pw * ph).map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (base + (seed >> 24) % 40).min(235) as u8
        }).collect()
    };
    let packets = encode_with("libx264", count, w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P,
                              &[("tune", "zerolatency"), ("g", &g), ("keyint_min", &g), ("bf", "0"), ("preset", "ultrafast")], &plane)?;
    Some(packets.into_iter().map(|p| [p, ACCESS_UNIT_DELIMITER.to_vec()].concat()).collect())
}

/// H.264 saying it is BT.709 in the limited range, as an HD phone stream does, of noisy colours that change every frame, framed as h264() is.
pub fn h264_hd(count: usize, w: u32, h: u32) -> Option<Vec<Vec<u8>>> {
    hd(Standard::H264, count, w, h, "bt709")
}

/// h264_hd() in either standard, saying it's in this matrix.
pub fn hd(standard: Standard, count: usize, w: u32, h: u32, matrix: &str) -> Option<Vec<Vec<u8>>> {
    let plane = |i: usize, plane: usize, pw: usize, ph: usize| -> Vec<u8> {
        let i = i as u32;
        let base = [40 + i * 7 % 150, 80 + i * 5 % 90, 170 - i * 3 % 90][plane];
        let mut seed = i * 3 + plane as u32 + 1;
        (0..pw * ph).map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (base + (seed >> 24) % 48) as u8
        }).collect()
    };
    let (name, opts) = low_delay(standard);
    let packets = encode_with(name, count, w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P, &[&opts[..], &[("colorspace", matrix), ("color_range", "tv")]].concat(), &plane)?;
    Some(ended(standard, packets))
}

/// H.264 packets (no delimiters) of a grey square moving right over a picture that changes completely every 6 frames, the
/// way the Mosher tests make their streams: no B-frames, no scene cuts, a keyframe every `gop` frames. profile: "high" or "baseline".
pub fn h264_moving(count: usize, w: u32, h: u32, gop: u32, profile: &str) -> Option<Vec<Vec<u8>>> {
    let g = gop.to_string();
    // Greys as BGR turn into YUV: the limited range
    let limited = |v: f64| (16.0 + v * 219.0 / 255.0).round() as u8;
    let plane = move |i: usize, plane: usize, pw: usize, ph: usize| -> Vec<u8> {
        if plane > 0 {
            return vec![128; pw * ph];
        }
        let background = limited(40.0 + 60.0 * (i / 6 % 3) as f64);
        let x0 = 4 + 3 * (i % 20);
        let mut out = vec![background; pw * ph];
        for y in 20..44.min(ph) {
            for x in x0..(x0 + 24).min(pw) {
                out[y * pw + x] = limited(230.0);
            }
        }
        out
    };
    encode_with("libx264", count, w, h, ff::AVPixelFormat::AV_PIX_FMT_YUV420P,
                &[("tune", "zerolatency"), ("g", &g), ("bf", "0"), ("profile", profile), ("x264-params", "scenecut=0")], &plane)
}
