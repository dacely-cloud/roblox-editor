//! How long an audio file lasts, read from its headers without decoding it:
//! the browser decodes in the page, long after a game asks for TimeLength.

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Seconds of a WAV, Ogg (Vorbis, Opus), FLAC or MP3 file.
pub fn seconds(bytes: &[u8]) -> Option<f64> {
    let seconds = match bytes.get(..4)? {
        b"RIFF" => wav(bytes),
        b"OggS" => ogg(bytes),
        b"fLaC" => flac(bytes),
        _ => mp3(bytes),
    }?;
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

fn wav(b: &[u8]) -> Option<f64> {
    let (mut at, mut rate) = (12, None);
    loop {
        let size = le32(b, at + 4)? as usize;
        match b.get(at..at + 4)? {
            b"fmt " => rate = Some(le32(b, at + 16)?).filter(|r| *r > 0),
            // (a stream's length may be left at its maximum)
            b"data" => return Some(size.min(b.len() - at - 8) as f64 / rate? as f64),
            _ => {}
        }
        at = at.checked_add(8 + size + (size & 1))?;
    }
}

fn ogg(b: &[u8]) -> Option<f64> {
    let head = b.get(..512.min(b.len()))?;
    let find = |tag: &[u8]| head.windows(tag.len()).position(|w| w == tag);
    let (rate, skip) = match (find(b"\x01vorbis"), find(b"OpusHead")) {
        (Some(i), _) => (le32(b, i + 12)?, 0),
        (_, Some(i)) => (48000, u16::from_le_bytes(b.get(i + 10..i + 12)?.try_into().ok()?) as u64),
        _ => return None,
    };
    let last = b.windows(4).rposition(|w| w == b"OggS")?;
    let end = u64::from_le_bytes(b.get(last + 6..last + 14)?.try_into().ok()?);
    (rate > 0 && end != u64::MAX).then(|| end.saturating_sub(skip) as f64 / rate as f64)
}

fn flac(b: &[u8]) -> Option<f64> {
    let v = u64::from_be_bytes(b.get(18..26)?.try_into().ok()?);
    let (rate, samples) = (v >> 44, v & 0xf_ffff_ffff);
    (rate > 0).then(|| samples as f64 / rate as f64)
}

/// Bytes, samples and rate of the MPEG layer III frame at the start of `b`.
fn mp3_frame(b: &[u8]) -> Option<(usize, u32, u32)> {
    const V1: [u32; 16] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
    const V2: [u32; 16] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];
    let h = u32::from_be_bytes(b.get(..4)?.try_into().ok()?);
    let (version, layer) = (h >> 19 & 3, h >> 17 & 3);
    if h >> 21 != 0x7ff || version == 1 || layer != 1 || h >> 10 & 3 == 3 {
        return None;
    }
    let one = version == 3;
    let kbps = (if one { V1 } else { V2 })[(h >> 12 & 15) as usize];
    let rate = [44100, 48000, 32000][(h >> 10 & 3) as usize] >> match version { 3 => 0, 2 => 1, _ => 2 };
    let samples = if one { 1152 } else { 576 };
    (kbps > 0).then(|| ((samples / 8 * kbps * 1000 / rate + (h >> 9 & 1)) as usize, samples, rate))
}

fn mp3(b: &[u8]) -> Option<f64> {
    let mut at = 0;
    if b.starts_with(b"ID3") {
        let size = b.get(6..10)?.iter().fold(0, |n, x| n << 7 | (*x & 127) as usize);
        at = 10 + size;
    }
    // Two frames in a row: one sync word alone can be chance.
    at += b.get(at..)?.windows(4).take(1 << 16).enumerate().position(|(i, w)| {
        w[0] == 0xff
            && mp3_frame(&b[at + i..]).is_some_and(|(n, ..)| {
                at + i + n >= b.len() || mp3_frame(&b[at + i + n..]).is_some()
            })
    })?;
    // An encoder's note in the first frame: that frame is silent, and so are
    // the samples it names at both ends.
    let mut unheard = 0.0;
    let (size, samples, rate) = mp3_frame(&b[at..])?;
    let first = &b[at..(at + size).min(b.len())];
    if let Some(i) = first.windows(4).take(48).position(|w| w == b"Xing" || w == b"Info") {
        let ends = first.get(i + 141..i + 144).map_or(0, |e| u32::from_be_bytes([0, e[0], e[1], e[2]]));
        unheard = (samples + (ends >> 12) + (ends & 0xfff)) as f64 / rate as f64;
    }
    let mut seconds = -unheard;
    while let Some((size, samples, rate)) = b.get(at..).and_then(mp3_frame) {
        seconds += samples as f64 / rate as f64;
        at += size;
    }
    Some(seconds)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Arc;

    /// Each container's headers say what the decoder finds.
    #[test]
    fn the_headers_give_the_decoded_length() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/audio");
        for (name, slack) in [("tone.wav", 0.001), ("tone.ogg", 0.005), ("tone.flac", 0.001), ("tone.mp3", 0.06), ("tone-vbr.mp3", 0.06)] {
            let bytes = Arc::new(std::fs::read(dir.join(name)).unwrap());
            let pcm = crate::audio::decode_pcm(&bytes).unwrap();
            let got = super::seconds(&bytes).unwrap();
            assert!((got - pcm.len_secs()).abs() < slack, "{name}: {got} for {}", pcm.len_secs());
        }
        assert_eq!(super::seconds(b"not an audio file at all"), None);
    }
}
