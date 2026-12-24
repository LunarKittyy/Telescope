//! Encoded sound to 48 kHz mono s16le, the PCM the phone's /v1/audio sends: Opus as WebRTC carries it (the Browser camera's mic), what Moblin
//! sends over USB and the AAC, Opus or G.711 of a network stream. What arrives is untrusted, so rates, channels and packet sizes have limits.

use ffmpeg_sys_next as ff;
use std::ffi::c_int;
use std::ptr;
use telescope_core::media::AudioDecoder;

const RATE: c_int = 48_000;
/// Senders pack a few hundred ms into one packet at most; this is far more.
const MAX_PACKET: usize = 64 * 1024;
const MAX_CHANNELS: c_int = 8;
/// An AudioSpecificConfig is two bytes, or a few more with extensions.
const MAX_AAC_CONFIG: usize = 64;
/// AAC-LC in the five bits an AudioSpecificConfig starts with.
const AAC_LC: u8 = 2;
const RATES: std::ops::RangeInclusive<c_int> = 4_000..=192_000;

/// The format the resampler was made for: sample format, rate, channels and which ones they are.
#[derive(Clone, Copy, PartialEq)]
struct Format(c_int, c_int, c_int, u64);

pub struct Sound {
    ctx: *mut ff::AVCodecContext,
    packet: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
    /// Cuts MPEG-TS payloads, which needn't line up with frames; null where packets are whole frames.
    parser: *mut ff::AVCodecParserContext,
    swr: *mut ff::SwrContext,
    format: Option<Format>,
}

// SAFETY: used from one thread at a time; FFmpeg contexts aren't tied to the thread that made them
unsafe impl Send for Sound {}

/// Whether a stream's sound in this codec can be played.
pub fn plays(id: ff::AVCodecID) -> bool {
    use ff::AVCodecID::*;
    matches!(id, AV_CODEC_ID_AAC | AV_CODEC_ID_OPUS | AV_CODEC_ID_PCM_MULAW | AV_CODEC_ID_PCM_ALAW)
}

impl Sound {
    /// Opus as WebRTC sends it.
    pub fn opus() -> Result<Sound, String> {
        // SAFETY: the context is freshly made and not open yet
        unsafe {
            Sound::open(ff::AVCodecID::AV_CODEC_ID_OPUS, |ctx| {
                // WebRTC always says opus/48000/2; a mono packet comes out on both channels
                (*ctx).sample_rate = RATE;
                ff::av_channel_layout_default(&mut (*ctx).ch_layout, 2);
                0
            })
        }
    }

    /// AAC-LC as its AudioSpecificConfig describes it.
    pub fn aac(config: &[u8]) -> Result<Sound, String> {
        if !(2..=MAX_AAC_CONFIG).contains(&config.len()) || config[0] >> 3 != AAC_LC {
            return Err("the sound isn't described as AAC-LC".into());
        }
        // SAFETY: the context is freshly made and frees the copy, which has FFmpeg's padding behind it
        unsafe {
            Sound::open(ff::AVCodecID::AV_CODEC_ID_AAC, |ctx| {
                let copy = ff::av_mallocz(config.len() + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
                if copy.is_null() {
                    return -1;
                }
                ptr::copy_nonoverlapping(config.as_ptr(), copy, config.len());
                (*ctx).extradata = copy;
                (*ctx).extradata_size = config.len() as c_int;
                0
            })
        }
    }

    /// A stream's sound track. `cut`: its packets needn't be whole frames.
    ///
    /// # Safety
    /// par is a valid AVCodecParameters.
    pub unsafe fn of_stream(par: *const ff::AVCodecParameters, cut: bool) -> Result<Sound, String> {
        let mut sound = Sound::open((*par).codec_id, |ctx| ff::avcodec_parameters_to_context(ctx, par))?;
        if cut {
            sound.parser = ff::av_parser_init((*par).codec_id as c_int);
        }
        Ok(sound)
    }

    unsafe fn open(id: ff::AVCodecID, set_up: impl FnOnce(*mut ff::AVCodecContext) -> c_int) -> Result<Sound, String> {
        let codec = ff::avcodec_find_decoder(id);
        if codec.is_null() {
            return Err("this FFmpeg has no decoder for the sound".into());
        }
        let s = Sound {
            ctx: ff::avcodec_alloc_context3(codec), packet: ff::av_packet_alloc(), frame: ff::av_frame_alloc(), parser: ptr::null_mut(), swr: ptr::null_mut(), format: None,
        };
        if s.ctx.is_null() || s.packet.is_null() || s.frame.is_null() {
            return Err("out of memory opening a sound decoder".into());
        }
        if set_up(s.ctx) < 0 || ff::avcodec_open2(s.ctx, codec, ptr::null_mut()) < 0 {
            return Err("couldn't open the sound decoder".into());
        }
        Ok(s)
    }

    /// Decodes a packet as the demuxer read it, with the new configuration it may carry.
    ///
    /// # Safety
    /// packet is a valid packet of this track.
    pub unsafe fn decode_packet(&mut self, packet: *mut ff::AVPacket) -> Vec<u8> {
        let size = (*packet).size.max(0) as usize;
        if (*packet).data.is_null() || size == 0 || size > MAX_PACKET {
            return Vec::new();
        }
        if self.parser.is_null() {
            let mut out = Vec::new();
            self.send(packet, &mut out);
            return out;
        }
        self.decode(std::slice::from_raw_parts((*packet).data, size))
    }

    unsafe fn send(&mut self, packet: *const ff::AVPacket, out: &mut Vec<u8>) {
        if ff::avcodec_send_packet(self.ctx, packet) < 0 {
            return;
        }
        while ff::avcodec_receive_frame(self.ctx, self.frame) >= 0 {
            self.convert(out);
            ff::av_frame_unref(self.frame);
        }
    }

    /// Sends bytes that have FFmpeg's padding behind them.
    unsafe fn send_bytes(&mut self, data: *mut u8, size: c_int, out: &mut Vec<u8>) {
        (*self.packet).data = data;
        (*self.packet).size = size;
        let packet = self.packet;
        self.send(packet, out);
        (*self.packet).data = ptr::null_mut();
        (*self.packet).size = 0;
    }

    /// Adds the frame just decoded, mixed to one channel at 48 kHz.
    unsafe fn convert(&mut self, out: &mut Vec<u8>) {
        let frame = &mut *self.frame;
        if frame.ch_layout.order == ff::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
            let channels = frame.ch_layout.nb_channels;
            ff::av_channel_layout_default(&mut frame.ch_layout, channels);
        }
        let channels = frame.ch_layout.nb_channels;
        if !RATES.contains(&frame.sample_rate) || !(1..=MAX_CHANNELS).contains(&channels) || frame.nb_samples <= 0 {
            return;
        }
        let format = Format(frame.format, frame.sample_rate, channels, frame.ch_layout.u.mask);
        if self.format != Some(format) {
            self.format = None;
            let mut mono: ff::AVChannelLayout = std::mem::zeroed();
            ff::av_channel_layout_default(&mut mono, 1);
            let input = std::mem::transmute::<c_int, ff::AVSampleFormat>(frame.format);
            let code = ff::swr_alloc_set_opts2(&mut self.swr, &mono, ff::AVSampleFormat::AV_SAMPLE_FMT_S16, RATE, &frame.ch_layout, input, frame.sample_rate, 0, ptr::null_mut());
            if code < 0 || ff::swr_init(self.swr) < 0 {
                return;
            }
            self.format = Some(format);
        }
        let room = ff::swr_get_out_samples(self.swr, frame.nb_samples).max(0);
        let start = out.len();
        out.resize(start + room as usize * 2, 0);
        let mut to = out[start..].as_mut_ptr();
        let made = ff::swr_convert(self.swr, &mut to as *mut *mut u8 as _, room, frame.extended_data as _, frame.nb_samples).max(0);
        out.truncate(start + made as usize * 2);
    }
}

impl AudioDecoder for Sound {
    fn decode(&mut self, packet: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if packet.is_empty() || packet.len() > MAX_PACKET {
            return out;
        }
        let mut data = packet.to_vec();
        data.resize(packet.len() + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize, 0);
        let mut rest = data.as_mut_ptr();
        let mut left = packet.len() as c_int;
        // SAFETY: rest and left stay inside the padded copy, and the parser's output is padded and lives until its next call
        unsafe {
            if self.parser.is_null() {
                self.send_bytes(rest, left, &mut out);
                return out;
            }
            while left > 0 {
                let (mut unit, mut size) = (ptr::null_mut(), 0);
                let used = ff::av_parser_parse2(self.parser, self.ctx, &mut unit, &mut size, rest, left, ff::AV_NOPTS_VALUE, ff::AV_NOPTS_VALUE, 0);
                if used < 0 || (used == 0 && size == 0) {
                    break;
                }
                rest = rest.add(used as usize);
                left -= used;
                if size > 0 {
                    self.send_bytes(unit, size, &mut out);
                }
            }
        }
        out
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        // SAFETY: each was allocated by this one (or is null) and is freed once
        unsafe {
            ff::swr_free(&mut self.swr);
            ff::av_parser_close(self.parser);
            ff::av_frame_free(&mut self.frame);
            ff::av_packet_free(&mut self.packet);
            ff::avcodec_free_context(&mut self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_comes_out_as_20_ms_of_mono_pcm() {
        let mut opus = Sound::opus().unwrap();
        // The silence browsers send while the mic is quiet: one 20 ms CELT frame
        let pcm = opus.decode(&[0xF8, 0xFF, 0xFE]);
        assert_eq!(pcm.len(), 960 * 2);
        assert!(opus.decode(b"").is_empty());
    }

    #[test]
    fn aac_comes_out_as_mono_pcm_and_only_low_complexity_is_taken() {
        let Some((packets, config)) = crate::testenc::sound(true, 2, 50, &|n| (n as f64 / 8.0).sin() * 0.5) else { return };
        let mut aac = Sound::aac(&config).unwrap();
        let pcm: Vec<u8> = packets.iter().flat_map(|packet| aac.decode(packet)).collect();
        assert_eq!(pcm.len(), 50 * 1024 * 2);
        let loudest = pcm.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).max().unwrap();
        assert!((14_000..=19_000).contains(&loudest), "{loudest}");
        for config in [&[][..], &[0x11], &[0x2b, 0x11, 0x88], &[0x11; MAX_AAC_CONFIG + 1]] {
            assert!(Sound::aac(config).is_err(), "{config:?}");
        }
    }

    #[test]
    fn broken_aac_gives_little_or_nothing_and_the_next_packet_still_plays() {
        let Some((packets, config)) = crate::testenc::sound(true, 2, 20, &|n| (n as f64 / 8.0).sin() * 0.5) else { return };
        let mut aac = Sound::aac(&config).unwrap();
        let mut random = 1u32;
        for n in 0..5_000 {
            let mut packet = packets[n % packets.len()].clone();
            for _ in 0..4 {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (random >> 8) as usize % packet.len();
                packet[at] = random as u8;
            }
            packet.truncate(1 + (random >> 4) as usize % packet.len());
            assert!(aac.decode(&packet).len() <= 64 * 1024);
        }
        assert!(packets.iter().any(|packet| !aac.decode(packet).is_empty()));
    }

    /// A G.711 track as a camera describes it.
    fn g711(rate: c_int, channels: c_int) -> Sound {
        // SAFETY: the parameters are made and freed here
        unsafe {
            let mut par = ff::avcodec_parameters_alloc();
            (*par).codec_type = ff::AVMediaType::AVMEDIA_TYPE_AUDIO;
            (*par).codec_id = ff::AVCodecID::AV_CODEC_ID_PCM_MULAW;
            (*par).sample_rate = rate;
            ff::av_channel_layout_default(&mut (*par).ch_layout, channels);
            let sound = Sound::of_stream(par, false);
            ff::avcodec_parameters_free(&mut par);
            sound.unwrap()
        }
    }

    #[test]
    fn a_cheap_cameras_8_khz_comes_out_at_48() {
        let mut sound = g711(8000, 1);
        // 0x80 is the loudest positive sample; a second of it in 20 ms packets
        let pcm: Vec<u8> = (0..50).flat_map(|_| sound.decode(&[0x80; 160])).collect();
        let samples: Vec<i16> = pcm.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        assert!((47_000..=48_000).contains(&samples.len()), "{}", samples.len());
        assert!((31_000..=32_767).contains(&samples[24_000]), "{}", samples[24_000]);
    }

    #[test]
    fn both_channels_are_mixed_into_one() {
        let mut sound = g711(48_000, 2);
        let pcm = sound.decode(&[0x80, 0xff].repeat(480));
        assert_eq!(pcm.len(), 960);
        let first = i16::from_le_bytes([pcm[0], pcm[1]]);
        assert!((15_500..=16_500).contains(&first), "loud on the left, silent on the right: {first}");
    }

    #[test]
    fn a_packet_too_big_to_be_sound_is_dropped() {
        assert!(g711(8000, 1).decode(&vec![0x80; MAX_PACKET + 1]).is_empty());
    }
}
