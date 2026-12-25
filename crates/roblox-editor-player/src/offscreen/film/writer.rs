//! The film's files: the silent H.264 clip, the mean of a frame's pictures
//! and the sound. All of them are new files in the caller's private folder.
use roblox_editor_engine::audio::export::RATE;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;

pub(super) fn new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    File::create_new(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("writing {}: {e}", path.display()))
}

/// 16-bit stereo PCM as a WAV file.
pub(super) fn wav(path: &Path, pcm: &[u8]) -> Result<(), String> {
    let len = u32::try_from(pcm.len()).map_err(|_| "the sound is too long for a WAV file")?;
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(len + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(pcm);
    new_file(path, &out)
}

pub(super) struct Writer {
    path: PathBuf,
    /// Bytes of a row, and rows.
    row: usize,
    rows: usize,
    child: Child,
    written: u32,
    keep: bool,
}

impl Writer {
    /// The colours are converted and marked as BT.709, which is what players
    /// take a picture of this size for.
    pub(super) fn start(path: &Path, size: [u32; 2], fps: u32, format: &str) -> Result<Self, String> {
        let gop = fps.to_string();
        let picture = [
            "-vf", "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format=yuv420p",
            "-c:v", "libx264", "-threads", "2", "-preset", "veryfast", "-crf", "14", "-bf", "0", "-g", &gop,
            "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv",
            "-movflags", "+frag_keyframe+empty_moov+default_base_moof", "-f", "mp4",
        ];
        Self::encode(path, size, fps, (format, 4), &picture)
    }

    /// Distances of 16 bits (`depth_shot::code`), kept without loss.
    pub(super) fn depth(path: &Path, size: [u32; 2], fps: u32) -> Result<Self, String> {
        Self::encode(path, size, fps, ("gray16le", 2), &["-c:v", "ffv1", "-level", "3", "-slices", "4", "-f", "matroska"])
    }

    /// Pictures of a pixel `format` with so many bytes each, encoded by ffmpeg.
    fn encode(path: &Path, [w, h]: [u32; 2], fps: u32, (format, bytes): (&str, usize), codec: &[&str]) -> Result<Self, String> {
        let file = File::create_new(path).map_err(|e| format!("creating {}: {e}", path.display()))?;
        let child = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pixel_format", format])
            .args(["-video_size", &format!("{w}x{h}"), "-framerate", &fps.to_string(), "-i", "pipe:0"])
            .arg("-an")
            .args(codec)
            .arg("pipe:1")
            .stdin(Stdio::piped())
            .stdout(file)
            .spawn()
            .map_err(|e| format!("starting ffmpeg: {e}"))?;
        Ok(Self { path: path.into(), row: w as usize * bytes, rows: h as usize, child, written: 0, keep: false })
    }

    /// How many pictures the clip has so far.
    pub(super) fn written(&self) -> u32 {
        self.written
    }

    /// One picture, its rows `stride` bytes apart.
    pub(super) fn frame(&mut self, bytes: &[u8], stride: usize) -> Result<(), String> {
        let row = self.row;
        if stride < row || stride.checked_mul(self.rows) != Some(bytes.len()) {
            return Err("unexpected film frame or GPU readback size".into());
        }
        let pipe = self.child.stdin.as_mut().ok_or("ffmpeg input closed")?;
        let sent = if stride == row {
            pipe.write_all(bytes)
        } else {
            bytes.chunks_exact(stride).try_for_each(|line| pipe.write_all(&line[..row]))
        };
        sent.map_err(|e| format!("writing frame {} to ffmpeg: {e}", self.written))?;
        self.written += 1;
        Ok(())
    }

    /// Closes the clip and counts its frames again from the file.
    pub(super) fn finish(mut self, frames: u32) -> Result<(), String> {
        if self.written != frames {
            return Err(format!("the shot ended after {} of {frames} frames", self.written));
        }
        let status = self.child.wait().map_err(|e| format!("waiting for ffmpeg: {e}"))?;
        if !status.success() {
            return Err(format!("ffmpeg failed with {status}"));
        }
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-count_packets", "-select_streams", "v:0"])
            .args(["-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"])
            .arg(&self.path)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("starting ffprobe: {e}"))?;
        let counted = String::from_utf8_lossy(&probe.stdout);
        if !probe.status.success() || counted.trim() != frames.to_string() {
            return Err(format!("the clip holds {:?} of {frames} frames", counted.trim()));
        }
        self.keep = true;
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.keep {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// sRGB bytes as linear light, 0 to 65535, and back.
static LINEAR: LazyLock<[u16; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let c = i as f64 / 255.0;
        let l = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        (l * 65535.0).round() as u16
    })
});
static ENCODED: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|i| {
            let l = f64::from(i) / 65535.0;
            let c = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
            (c * 255.0).round() as u8
        })
        .collect()
});

/// The mean of a frame's pictures, in linear light as on film.
pub(super) struct Mean {
    size: [u32; 2],
    sum: Vec<u32>,
    out: Vec<u8>,
    count: u32,
}

impl Mean {
    pub(super) fn new(size: [u32; 2]) -> Self {
        Self { size, sum: Vec::new(), out: Vec::new(), count: 0 }
    }

    /// Adds a picture and returns how many there are.
    pub(super) fn add(&mut self, bytes: &[u8], stride: usize) -> Result<u32, String> {
        let row = self.size[0] as usize * 4;
        if stride < row || stride.checked_mul(self.size[1] as usize) != Some(bytes.len()) {
            return Err("unexpected film frame or GPU readback size".into());
        }
        self.sum.resize(row * self.size[1] as usize, 0);
        let linear = &*LINEAR;
        for (sums, line) in self.sum.chunks_exact_mut(row).zip(bytes.chunks_exact(stride)) {
            for (sum, byte) in sums.iter_mut().zip(line) {
                *sum += u32::from(linear[usize::from(*byte)]);
            }
        }
        self.count += 1;
        Ok(self.count)
    }

    pub(super) fn take(&mut self, layers: u32) -> &[u8] {
        let encoded = &*ENCODED;
        self.out.resize(self.sum.len(), 0);
        for (out, sum) in self.out.iter_mut().zip(&mut self.sum) {
            *out = encoded[((std::mem::take(sum) + layers / 2) / layers) as usize];
        }
        self.count = 0;
        &self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_picture_is_its_own_mean() {
        let picture: Vec<u8> = (0..16 * 16 * 4).map(|i| (i % 256) as u8).collect();
        let mut mean = Mean::new([16, 16]);
        for n in 1..=5 {
            assert_eq!(mean.add(&picture, 64).unwrap(), n);
        }
        assert_eq!(mean.take(5), picture);
        // The next frame starts from nothing.
        assert_eq!(mean.add(&picture, 64).unwrap(), 1);
        assert_eq!(mean.take(1), picture);
    }

    #[test]
    fn black_and_white_mix_as_light_does() {
        let mut mean = Mean::new([16, 16]);
        mean.add(&[0; 1024], 64).unwrap();
        mean.add(&[255; 1024], 64).unwrap();
        assert_eq!(mean.take(2)[0], 188);
    }
}
