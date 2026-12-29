use super::*;
use roblox_editor_core::character_audio::recorded_sound;

pub(super) enum Got {
    Ready(Arc<Pcm>),
    Pending(Load),
    Failed(String),
}

pub(super) enum GotLen {
    Ready(f64),
    Pending(SoundLoad),
    Failed,
}

#[cfg(not(target_arch = "wasm32"))]
enum DecodeInput {
    Bytes(Arc<Vec<u8>>),
    Path(std::path::PathBuf),
}

#[cfg(not(target_arch = "wasm32"))]
struct DecodeJob {
    id: String,
    input: DecodeInput,
    result: std::sync::mpsc::Sender<Result<Arc<Pcm>, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
struct ProbeJob {
    id: String,
    bytes: Arc<Vec<u8>>,
    result: std::sync::mpsc::Sender<Result<f64, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_jobs() -> &'static std::sync::mpsc::Sender<DecodeJob> {
    static JOBS: std::sync::OnceLock<std::sync::mpsc::Sender<DecodeJob>> = std::sync::OnceLock::new();
    JOBS.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<DecodeJob>();
        let rx = Arc::new(Mutex::new(rx));
        let workers = if cfg!(any(target_os = "ios", target_os = "android")) { 1 } else { 2 };
        // A place can load many SoundIds in one step. Bound the decoding
        // concurrency so a burst cannot spawn a worker per Sound.
        for _ in 0..workers {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let job = { rx.lock().unwrap().recv() };
                let Ok(job) = job else { break };
                let decoded = match pcm_cached(&job.id) {
                    Some(p) => Ok(p),
                    None => {
                        let bytes = match job.input {
                            DecodeInput::Bytes(b) => Ok(b),
                            DecodeInput::Path(path) => {
                                std::fs::read(&path).map(Arc::new).map_err(|e| e.to_string())
                            }
                        };
                        bytes
                            .and_then(|b| crate::audio::decode_pcm(&b))
                            .map(|p| {
                                let p = Arc::new(p);
                                pcm_store(&job.id, p.clone());
                                p
                            })
                            .or_else(|e| {
                                if let Some(pcm) = recorded_sound(&job.id)
                                    .and_then(|b| crate::audio::decode_pcm(&b).ok())
                                    .map(Arc::new)
                                {
                                    pcm_store(&job.id, pcm.clone());
                                    Ok(pcm)
                                } else {
                                    Err(e)
                                }
                            })
                    }
                };
                let _ = job.result.send(decoded);
            });
        }
        tx
    })
}

thread_local! {
    /// Compressed audio bytes decoded on this (the game) thread since the
    /// frame's media step began.
    static SYNC_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A new frame's game-thread decoding (`take_sync_decode`), at the start of
/// the media step.
pub(super) fn begin_frame_decodes() {
    SYNC_DECODED.with(|c| c.set(0));
}

/// Whether `len` more compressed bytes fit in this frame's game-thread
/// decoding (`mech::AUDIO_SYNC_DECODE_BYTES`); counts them when they do.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) fn take_sync_decode(len: usize) -> bool {
    SYNC_DECODED.with(|c| {
        let used = c.get() + len;
        let fits = used <= roblox_editor_core::mech::AUDIO_SYNC_DECODE_BYTES;
        if fits {
            c.set(used);
        }
        fits
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn probe_jobs() -> &'static std::sync::mpsc::Sender<ProbeJob> {
    static JOBS: std::sync::OnceLock<std::sync::mpsc::Sender<ProbeJob>> = std::sync::OnceLock::new();
    JOBS.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<ProbeJob>();
        let rx = Arc::new(Mutex::new(rx));
        let workers = if cfg!(any(target_os = "ios", target_os = "android")) { 1 } else { 2 };
        for _ in 0..workers {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let job = { rx.lock().unwrap().recv() };
                let Ok(job) = job else { break };
                let probed = match sound_len_cached(&job.id) {
                    Some(secs) => Ok(secs),
                    None => crate::audio::probe_duration_secs(&job.bytes).map(|secs| {
                        sound_len_store(&job.id, secs);
                        secs
                    }),
                };
                let _ = job.result.send(probed);
            });
        }
        tx
    })
}

pub(super) fn decode(id: &str, bytes: Arc<Vec<u8>>, eager: bool) -> Got {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = eager;
        return match crate::audio::decode_pcm(&bytes) {
            Ok(p) => {
                let pcm = Arc::new(p);
                pcm_store(id, pcm.clone());
                Got::Ready(pcm)
            }
            Err(_) => Got::Pending(Load::Page(crate::audio::request_decode(&bytes))),
        };
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
    // An AudioPlayer's cached asset is ready in the frame it is parented
    // while this frame's decoding on the game thread stays within
    // AUDIO_SYNC_DECODE_BYTES; the rest decode on the workers and arrive a
    // few frames later (a streamed AudioPlayer's 1-2 MB mp3 took 150-200 ms
    // to decode on the game thread, in one frame). Roblox doesn't decode
    // there either: an AudioPlayer's load is handed off and the call
    // returns [verified: matches Roblox]. Legacy Sound readiness is polled
    // by the frame loop.
    // --fixed-dt decodes here so a run repeats frame for frame.
    let sim = roblox_editor_core::sim_clock::on();
    if sim && !eager && bytes.len() < 1 << 21 {
        return match crate::audio::decode_pcm(&bytes) {
            Ok(p) => {
                let p = Arc::new(p);
                pcm_store(id, p.clone());
                Got::Pending(Load::NextFrame(p))
            }
            Err(e) => Got::Failed(e),
        };
    }
    let sync = if sim { bytes.len() < 1 << 21 } else { eager && take_sync_decode(bytes.len()) };
    if sync {
        return match crate::audio::decode_pcm(&bytes) {
            Ok(p) => {
                let p = Arc::new(p);
                pcm_store(id, p.clone());
                Got::Ready(p)
            }
            Err(e) => Got::Failed(e),
        };
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let job = DecodeJob { id: id.to_owned(), input: DecodeInput::Bytes(bytes), result: tx };
    match decode_jobs().send(job) {
        Ok(()) => Got::Pending(Load::Decode(rx)),
        Err(_) => Got::Failed("decoder stopped".into()),
    }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_path(id: &str, path: std::path::PathBuf) -> Got {
    let (tx, rx) = std::sync::mpsc::channel();
    let job = DecodeJob { id: id.to_owned(), input: DecodeInput::Path(path), result: tx };
    match decode_jobs().send(job) {
        Ok(()) => Got::Pending(Load::Decode(rx)),
        Err(_) => Got::Failed("decoder stopped".into()),
    }
}

/// Audio is script-readable (GetWaveformAsync, AudioAnalyzer), and a
/// runtime means scripts run: Roblox content only, unless
/// ROBLOX_EDITOR_ALLOW_LOCAL_CONTENT=1 (assets::place_content_allowed). Asked
/// before the PCM cache so cached samples never bypass it (#16).
pub(super) fn audio_allowed(id: &str) -> bool {
    roblox_editor_core::assets::place_content_allowed(id, true)
}

pub(super) fn start_load(id: &str, eager: bool) -> Got {
    if !audio_allowed(id) {
        return Got::Failed("Invalid Asset identifier or not found".into());
    }
    if let Some(p) = pcm_cached(id) {
        return Got::Ready(p);
    }
    if let Some(b) = roblox_editor_core::studio_vfs::read_uri(id) {
        let got = decode(id, b, eager);
        if !matches!(got, Got::Failed(_)) {
            return got;
        }
    }
    if let Some(a) = roblox_editor_core::assets::asset_ref(id) {
        return poll_fetch(id, a.id, eager);
    }
    #[cfg(target_arch = "wasm32")]
    if id.starts_with("rbxasset://") || id.starts_with("rbxlocaltheme://") {
        if roblox_editor_core::studio_vfs::awaiting_bundle() {
            return Got::Pending(Load::Vfs(eager));
        }
        if id.starts_with("rbxasset://sounds/") && roblox_editor_core::studio_vfs::ensure_sounds_loading() {
            return Got::Pending(Load::Vfs(eager));
        }
        if let Some(b) = recorded_sound(id) {
            return decode(id, b, eager);
        }
        return Got::Failed(format!("{id}: not in loaded web Studio bundle"));
    }
    if let Some(path) = roblox_editor_core::assets::resolve(id, None) {
        #[cfg(not(target_arch = "wasm32"))]
        if !eager && !roblox_editor_core::sim_clock::on() && path.is_file() {
            return decode_path(id, path);
        }
        if let Ok(b) = std::fs::read(&path) {
            let got = decode(id, Arc::new(b), eager);
            if !matches!(got, Got::Failed(_)) {
                return got;
            }
        }
    }
    if let Some(b) = recorded_sound(id) {
        return decode(id, b, eager);
    }
    Got::Failed("Invalid Asset identifier or not found".into())
}

fn poll_fetch(id: &str, asset: u64, eager: bool) -> Got {
    match roblox_editor_core::assets::public_prefetch(asset) {
        roblox_editor_core::assets::Fetch::Ready(b) => decode(id, b, eager),
        roblox_editor_core::assets::Fetch::Pending => Got::Pending(Load::Fetch(asset, eager)),
        roblox_editor_core::assets::Fetch::Unavailable(e) => match roblox_editor_core::studio_vfs::preview_wait(asset) {
            Some(wait) => Got::Pending(Load::Preview(wait, asset, eager)),
            None => Got::Failed(e),
        },
    }
}

pub(super) fn poll_load(id: &str, l: Load) -> Got {
    match l {
        Load::Preview(wait, asset, eager) => {
            if wait.ready() { poll_fetch(id, asset, eager) } else { Got::Pending(Load::Preview(wait, asset, eager)) }
        }
        Load::Fetch(a, eager) => poll_fetch(id, a, eager),
        Load::NextFrame(p) => Got::Ready(p),
        Load::Decode(rx) => match rx.try_recv() {
            Ok(Ok(p)) => Got::Ready(p),
            Ok(Err(e)) => Got::Failed(e),
            Err(std::sync::mpsc::TryRecvError::Empty) => Got::Pending(Load::Decode(rx)),
            Err(_) => Got::Failed("decoder stopped".into()),
        },
        #[cfg(target_arch = "wasm32")]
        Load::Page(ticket) => match crate::audio::take_decoded(ticket) {
            Some(Ok(p)) => {
                let p = Arc::new(p);
                pcm_store(id, p.clone());
                Got::Ready(p)
            }
            Some(Err(e)) => Got::Failed(e),
            None => Got::Pending(Load::Page(ticket)),
        },
        #[cfg(target_arch = "wasm32")]
        Load::Vfs(eager) => {
            if let Some(b) = roblox_editor_core::studio_vfs::read_uri(id) {
                decode(id, b, eager)
            } else if roblox_editor_core::studio_vfs::awaiting_bundle() {
                Got::Pending(Load::Vfs(eager))
            } else if let Some(b) = recorded_sound(id) {
                decode(id, b, eager)
            } else {
                Got::Failed(format!("{id}: not in loaded web Studio bundle"))
            }
        }
    }
}

pub(super) fn probe_len(id: &str, bytes: Arc<Vec<u8>>, eager: bool) -> GotLen {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = eager;
        return match crate::audio::probe_duration_secs(&bytes) {
            Ok(secs) => {
                sound_len_store(id, secs);
                GotLen::Ready(secs)
            }
            Err(_) => GotLen::Failed,
        };
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if (eager || roblox_editor_core::sim_clock::on()) && bytes.len() < 1 << 21 {
            return match crate::audio::probe_duration_secs(&bytes) {
                Ok(secs) => {
                    sound_len_store(id, secs);
                    GotLen::Ready(secs)
                }
                Err(_) => GotLen::Failed,
            };
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let job = ProbeJob { id: id.to_owned(), bytes, result: tx };
        match probe_jobs().send(job) {
            Ok(()) => GotLen::Pending(SoundLoad::Probe(rx)),
            Err(_) => GotLen::Failed,
        }
    }
}

pub(super) fn start_sound_len(id: &str, eager: bool) -> GotLen {
    if !audio_allowed(id) {
        return GotLen::Failed;
    }
    if let Some(secs) = sound_len_cached(id) {
        return GotLen::Ready(secs);
    }
    if let Some(b) = roblox_editor_core::studio_vfs::read_uri(id) {
        return probe_len(id, b, eager);
    }
    if let Some(a) = roblox_editor_core::assets::asset_ref(id) {
        return poll_sound_fetch(id, a.id, eager);
    }
    #[cfg(target_arch = "wasm32")]
    if id.starts_with("rbxasset://") || id.starts_with("rbxlocaltheme://") {
        if roblox_editor_core::studio_vfs::awaiting_bundle() {
            return GotLen::Pending(SoundLoad::Vfs(eager));
        }
        if id.starts_with("rbxasset://sounds/") && roblox_editor_core::studio_vfs::ensure_sounds_loading() {
            return GotLen::Pending(SoundLoad::Vfs(eager));
        }
        if let Some(b) = recorded_sound(id) {
            return probe_len(id, b, eager);
        }
        return GotLen::Failed;
    }
    if let Some(path) = roblox_editor_core::assets::resolve(id, None) {
        if let Ok(b) = std::fs::read(&path) {
            return probe_len(id, Arc::new(b), eager);
        }
    }
    match recorded_sound(id) {
        Some(b) => probe_len(id, b, eager),
        None => GotLen::Failed,
    }
}

fn poll_sound_fetch(id: &str, asset: u64, eager: bool) -> GotLen {
    match roblox_editor_core::assets::public_prefetch(asset) {
        roblox_editor_core::assets::Fetch::Ready(b) => probe_len(id, b, eager),
        roblox_editor_core::assets::Fetch::Pending => GotLen::Pending(SoundLoad::Fetch(asset, eager)),
        roblox_editor_core::assets::Fetch::Unavailable(_) => match roblox_editor_core::studio_vfs::preview_wait(asset) {
            Some(wait) => GotLen::Pending(SoundLoad::Preview(wait, asset, eager)),
            None => GotLen::Failed,
        },
    }
}

pub(super) fn poll_sound_len(id: &str, l: SoundLoad) -> GotLen {
    match l {
        SoundLoad::Preview(wait, asset, eager) => {
            if wait.ready() {
                poll_sound_fetch(id, asset, eager)
            } else {
                GotLen::Pending(SoundLoad::Preview(wait, asset, eager))
            }
        }
        SoundLoad::Fetch(a, eager) => poll_sound_fetch(id, a, eager),
        SoundLoad::Probe(rx) => match rx.try_recv() {
            Ok(Ok(secs)) => GotLen::Ready(secs),
            Ok(Err(_)) => GotLen::Failed,
            Err(std::sync::mpsc::TryRecvError::Empty) => GotLen::Pending(SoundLoad::Probe(rx)),
            Err(_) => GotLen::Failed,
        },
        #[cfg(target_arch = "wasm32")]
        SoundLoad::Vfs(eager) => {
            if let Some(b) = roblox_editor_core::studio_vfs::read_uri(id) {
                probe_len(id, b, eager)
            } else if roblox_editor_core::studio_vfs::awaiting_bundle() {
                GotLen::Pending(SoundLoad::Vfs(eager))
            } else if let Some(b) = recorded_sound(id) {
                probe_len(id, b, eager)
            } else {
                GotLen::Failed
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod character_sound_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// Studio's movement sounds: name, sample rate, samples (measured in its content).
    const BUILT_IN: [(&str, u32, usize); 8] = [
        ("action_footsteps_plastic.mp3", 44100, 109440),
        ("uuhhh.mp3", 44100, 14654),
        ("action_get_up.mp3", 44100, 25344),
        ("action_swim.mp3", 44100, 215424),
        ("action_jump.mp3", 44100, 14976),
        ("action_jump_land.mp3", 44100, 11520),
        ("impact_water.mp3", 44100, 104832),
        ("action_falling.ogg", 44100, 441000),
    ];

    /// The movement sounds are licensed recordings, never generated tones: each
    /// shipped file is listed with its source pages and checksum, is no thin
    /// low-rate copy, does not clip, and lasts one to five times the built-in
    /// sound, so that a loop holds many different steps.
    #[test]
    fn character_sounds_are_listed_recordings() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/sounds");
        let list = std::fs::read_to_string(dir.join("files.tsv")).unwrap();
        let mut listed = Vec::new();
        for row in list.lines().skip(1) {
            let c: Vec<&str> = row.split('\t').collect();
            let [file, uri, source, author, licence, edits, sum] = c[..] else { panic!("bad row: {row}") };
            assert_eq!(licence, "CC0-1.0", "{file}");
            assert!(source.split(' ').all(|s| s.starts_with("https://")) && !edits.is_empty(), "{file}");
            assert_eq!(source.split(' ').count(), author.split(", ").count(), "{file}");
            let bytes = std::fs::read(dir.join(file)).unwrap();
            assert_eq!(roblox_editor_core::lower_hex(Sha256::digest(&bytes)), sum, "{file} is not the listed file");
            assert_eq!(*recorded_sound(uri).unwrap(), bytes, "{uri} plays another file");
            let pcm = crate::audio::decode_pcm(&Arc::new(bytes)).unwrap();
            assert!(pcm.rate >= 44100, "{file}");
            assert!(pcm.chans[0].iter().all(|v| v.abs() < 0.9), "{file} is close to clipping");
            let (_, rate, samples) = BUILT_IN.iter().find(|b| uri.ends_with(b.0)).unwrap();
            let times = pcm.chans[0].len() as f64 / pcm.rate as f64 / (*samples as f64 / *rate as f64);
            assert!((times - times.round()).abs() < 1e-4 && (1.0..5.5).contains(&times), "{file} {times}");
            listed.push(file.to_owned());
        }
        let mut shipped: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n != "files.tsv")
            .collect();
        shipped.sort();
        listed.sort();
        assert_eq!(shipped, listed);
        assert_eq!(listed.len(), BUILT_IN.len());
    }

    /// RbxCharacterSounds loops the fall from 2 to 9 s, a bare Sound from end to
    /// start: neither jump may be larger than the wind's own steps, or it clicks.
    #[test]
    fn loops_have_no_click() {
        for (name, regions) in [
            ("action_falling.ogg", &[(2.0, 9.0), (0.0, 10.0)][..]),
            ("action_swim.mp3", &[(0.0, f64::MAX)]),
            ("action_footsteps_plastic.mp3", &[(0.0, f64::MAX)]),
        ] {
            let pcm = crate::audio::decode_pcm(&recorded_sound(&format!("rbxasset://sounds/{name}")).unwrap()).unwrap();
            let x = &pcm.chans[0];
            let mut steps: Vec<f32> = x.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
            steps.sort_by(f32::total_cmp);
            let usual = steps[steps.len() * 99 / 100];
            for (from, to) in regions {
                let end = ((to * pcm.rate as f64) as usize).min(x.len());
                let jump = (x[(from * pcm.rate as f64) as usize] - x[end - 1]).abs();
                assert!(jump <= usual, "{name} {from}: {jump} > {usual}");
            }
        }
    }
}
