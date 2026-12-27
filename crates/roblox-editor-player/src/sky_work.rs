//! Skies prepared off the thread that draws: decoded, sized, turned, with their mips
//! and irradiance. Natively a thread does it, in the browser a decode worker
//! (`roblox_editor_core::offload`).
use crate::game_view::{ground_faces, prepare_sky, turn_sky, PreparedSky, SkyCube, SkyFaces};
use glam::Vec3;
use roblox_editor_render::render::{ground_reflection_bytes, ground_reflection_mips};
use roblox_editor_core::offload::{Reader, Writer};
use std::sync::{mpsc::{self, Sender}, Arc, Mutex};

type Files = Vec<Arc<Vec<u8>>>;

pub(crate) type SharedCube = (u32, Arc<Vec<u8>>, [Vec3; 6]);
type Answer = Option<(Arc<SkyFaces>, Vec3, SharedCube)>;

enum State<P = Option<PreparedSky>, R = Answer> {
    Waiting(mpsc::Receiver<P>),
    Ready(R),
}

impl<P, R: Clone> State<P, R> {
    fn result(&mut self, share: impl FnOnce(P) -> R) -> Result<R, mpsc::TryRecvError> {
        match self {
            Self::Ready(answer) => Ok(answer.clone()),
            Self::Waiting(rx) => {
                let answer = share(roblox_editor_core::sim_clock::job_recv(rx)?);
                *self = Self::Ready(answer.clone());
                Ok(answer)
            }
        }
    }
}

/// One pending decode or rotation. Only the views still waiting for this
/// result can retain its mips. The worker never takes the result lock.
pub(crate) struct Job {
    orient: Vec3,
    turning: bool,
    size: u32,
    state: Mutex<State>,
}

impl Job {
    pub(crate) fn start<'a>(
        files: &Files, base: Option<Arc<SkyFaces>>, orient: Vec3,
        mut peers: impl Iterator<Item = &'a Arc<Self>>,
    ) -> Arc<Self> {
        let size = base.as_ref().map_or_else(crate::game_view::max_sky, |b| b.size);
        let turning = base.is_some();
        if let Some(matching) = peers.find(|job| job.orient == orient && job.turning == turning && job.size == size) {
            return Arc::clone(matching);
        }
        let (tx, rx) = mpsc::channel();
        if let Some(base) = base {
            turn(base, orient, tx);
        } else {
            prepare(files.clone(), orient, size, tx);
        }
        Arc::new(Self { orient, turning, size, state: Mutex::new(State::Waiting(rx)) })
    }

    pub(crate) fn result(&self) -> Result<Answer, mpsc::TryRecvError> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).result(|answer| {
            answer.map(|(base, orient, (size, mips, irr))| (base, orient, (size, Arc::new(mips), irr)))
        })
    }
}

/// Ground is already world aligned. Share its prefilter across viewports
/// only after resolving each document's authorized files independently.
pub(crate) struct GroundJob {
    files: Files,
    legacy: bool,
    state: Mutex<State<Option<Vec<u8>>, Option<Arc<Vec<u8>>>>>,
}

impl GroundJob {
    pub(crate) fn start<'a>(
        files: Files, legacy: bool, mut peers: impl Iterator<Item = &'a Arc<Self>>,
    ) -> Arc<Self> {
        if let Some(same) = peers.find(|job| job.legacy == legacy && job.files == files) {
            return Arc::clone(same);
        }
        let (tx, rx) = mpsc::channel();
        let job = Arc::new(Self { files: files.clone(), legacy, state: Mutex::new(State::Waiting(rx)) });
        #[cfg(target_arch = "wasm32")]
        roblox_editor_core::task::spawn_local(async move {
            use roblox_editor_core::{mech::ENV_PREFILTER_SIZE, offload::kind::SKY};
            let result = match ask(SKY, || ground_request(&files, legacy), ENV_PREFILTER_SIZE).await {
                Some(Ok(levels)) if levels.len() == ground_reflection_bytes() => Some(levels),
                Some(Err(_)) => None,
                _ => ground(&files, legacy),
            };
            let _ = tx.send(result);
        });
        #[cfg(not(target_arch = "wasm32"))]
        if roblox_editor_core::task::spawn_named("sky-ground", move || {
            let _ = tx.send(ground(&files, legacy));
        }).is_err() {
            let result = ground(&job.files, legacy).map(Arc::new);
            *job.state.lock().unwrap_or_else(|e| e.into_inner()) = State::Ready(result);
        }
        job
    }

    pub(crate) fn result(&self) -> Result<Option<Arc<Vec<u8>>>, mpsc::TryRecvError> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).result(|answer| answer.map(Arc::new))
    }
}

fn ground(files: &Files, legacy: bool) -> Option<Vec<u8>> {
    let faces = ground_faces(files)?;
    let levels = ground_reflection_mips(&faces, legacy);
    (levels.len() == ground_reflection_bytes()).then_some(levels)
}

#[cfg(any(test, target_arch = "wasm32"))]
fn ground_request(files: &Files, legacy: bool) -> Vec<u8> {
    let mut out = Writer(files_request(files, Vec3::ZERO));
    out.u32(u32::from(legacy));
    out.0
}

/// Prepares the sky of six files, turned by `orient`.
fn prepare(files: Files, orient: Vec3, max: u32, done: Sender<Option<PreparedSky>>) {
    #[cfg(target_arch = "wasm32")]
    roblox_editor_core::task::spawn_local(async move {
        use roblox_editor_core::offload::kind::SKY;
        let sky = match ask(SKY, || files_request(&files, orient), max).await {
            Some(answer) => answer.and_then(|answer| read_prepared(&answer, orient)).ok(),
            None => prepare_sky(&files, orient, max),
        };
        let _ = done.send(sky);
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = roblox_editor_core::task::spawn_named("sky-prepare", move || {
        let _ = done.send(prepare_sky(&files, orient, max));
    });
}

/// Turns prepared faces by `orient`.
fn turn(base: Arc<SkyFaces>, orient: Vec3, done: Sender<Option<PreparedSky>>) {
    #[cfg(target_arch = "wasm32")]
    roblox_editor_core::task::spawn_local(async move {
        use roblox_editor_core::offload::kind::SKY_TURN;
        let turned = match ask(SKY_TURN, || turn_request(&base, orient), base.size).await {
            Some(answer) => answer.and_then(|answer| read_cube(&mut Reader::new(&answer), base.size)).ok(),
            None => Some(turn_sky(&base, orient)),
        };
        // (without an answer the sky on screen stays, until the next turn)
        if let Some(sky) = turned {
            let _ = done.send(Some((base, orient, sky)));
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = roblox_editor_core::task::spawn_named("sky-turn", move || {
        let sky = turn_sky(&base, orient);
        let _ = done.send(Some((base, orient, sky)));
    });
}

/// A decode worker's answer to a request. None: no worker, so the job is done here.
#[cfg(target_arch = "wasm32")]
async fn ask(kind: u32, request: impl FnOnce() -> Vec<u8>, args: u32) -> Option<Result<Vec<u8>, String>> {
    use roblox_editor_core::offload::{available, run, Outcome, Slot};
    if !available() {
        return None;
    }
    let _slot = Slot::acquire().await;
    match run(kind, &request(), args).await {
        Outcome::Done(answer) => Some(Ok(answer)),
        Outcome::Failed(error) => Some(Err(error)),
        Outcome::Unavailable | Outcome::Died => None,
    }
}

/// The decode worker's side of [`prepare`] (`kind::SKY`).
pub fn prepared(request: &[u8], max: u32) -> Result<Vec<u8>, String> {
    let mut from = Reader::new(request);
    let orient = Vec3::from_array(from.f32s()?);
    let files = (0..6).map(|_| Ok(Arc::new(from.bytes()?.to_vec()))).collect::<Result<Files, String>>()?;
    // A final transfer flag requests world-space ground mips only. The
    // ordinary Sky request ends immediately after its six files.
    if !from.done() {
        let legacy = from.u32()?;
        if !from.done() || legacy > 1 {
            return Err("sky: invalid ground transfer".into());
        }
        return ground(&files, legacy != 0).ok_or_else(|| "sky: ground does not decode".into());
    }
    let (base, _, sky) = prepare_sky(&files, orient, max).ok_or("sky: a face does not decode")?;
    let mut out = Writer(Vec::with_capacity(base.cube.len() * base.cube[0].len() + sky.1.len() + 128));
    out.u32(base.size);
    for face in &base.cube {
        out.bytes(face);
    }
    write_cube(&mut out, &sky);
    Ok(out.0)
}

/// The decode worker's side of [`turn`] (`kind::SKY_TURN`).
pub fn turned(request: &[u8], size: u32) -> Result<Vec<u8>, String> {
    let mut from = Reader::new(request);
    let orient = Vec3::from_array(from.f32s()?);
    let base = SkyFaces { size, cube: read_faces(&mut from, size)? };
    let mut out = Writer::default();
    write_cube(&mut out, &turn_sky(&base, orient));
    Ok(out.0)
}

#[cfg(any(test, target_arch = "wasm32"))]
fn files_request(files: &Files, orient: Vec3) -> Vec<u8> {
    let mut out = Writer(Vec::with_capacity(files.iter().map(|file| file.len() + 4).sum::<usize>() + 16));
    out.f32s(&orient.to_array());
    for file in files {
        out.bytes(file);
    }
    out.0
}

#[cfg(any(test, target_arch = "wasm32"))]
fn turn_request(base: &SkyFaces, orient: Vec3) -> Vec<u8> {
    let mut out = Writer(Vec::with_capacity(6 * (base.cube[0].len() + 4) + 12));
    out.f32s(&orient.to_array());
    for face in &base.cube {
        out.bytes(face);
    }
    out.0
}

#[cfg(any(test, target_arch = "wasm32"))]
fn read_prepared(answer: &[u8], orient: Vec3) -> Result<PreparedSky, String> {
    let mut from = Reader::new(answer);
    let size = from.u32()?;
    let base = SkyFaces { size, cube: read_faces(&mut from, size)? };
    Ok((Arc::new(base), orient, read_cube(&mut from, size)?))
}

fn read_faces(from: &mut Reader, size: u32) -> Result<[Vec<u8>; 6], String> {
    let mut cube: [Vec<u8>; 6] = Default::default();
    for face in &mut cube {
        let bytes = from.bytes()?;
        if size == 0 || bytes.len() as u64 != u64::from(size) * u64::from(size) * 4 {
            return Err("sky: a face isn't its size".into());
        }
        *face = bytes.to_vec();
    }
    Ok(cube)
}

fn write_cube(out: &mut Writer, (_, mipped, irradiance): &SkyCube) {
    for side in irradiance {
        out.f32s(&side.to_array());
    }
    out.bytes(mipped);
}

#[cfg(any(test, target_arch = "wasm32"))]
fn read_cube(from: &mut Reader, size: u32) -> Result<SkyCube, String> {
    let mut irradiance = [Vec3::ZERO; 6];
    for side in &mut irradiance {
        *side = Vec3::from_array(from.f32s()?);
    }
    let mipped = from.bytes()?.to_vec();
    from.done().then_some((size, mipped, irradiance)).ok_or_else(|| "sky: damaged answer".into())
}

#[test]
fn a_worker_prepares_and_turns_the_same_sky() {
    let files: Files = (0..6u8)
        .map(|face| {
            let img = image::RgbaImage::from_fn(160, 160, |x, y| image::Rgba([x as u8, y as u8, face * 40, 255]));
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).unwrap();
            Arc::new(png.into_inner())
        })
        .collect();
    let (from, to) = (Vec3::new(0.0, 10.0, 0.0), Vec3::new(5.0, 40.0, 0.0));
    let here = prepare_sky(&files, from, 128).unwrap();
    let there = read_prepared(&prepared(&files_request(&files, from), 128).unwrap(), from).unwrap();
    assert!(here == there);
    let answer = turned(&turn_request(&here.0, to), here.0.size).unwrap();
    assert!(read_cube(&mut Reader::new(&answer), here.0.size).unwrap() == turn_sky(&here.0, to));
    assert!(turned(&turn_request(&here.0, to), 64).is_err());
    assert!(prepared(&[0; 40], 128).is_err());
    for legacy in [false, true] {
        let size = roblox_editor_core::mech::ENV_PREFILTER_SIZE;
        let there = prepared(&ground_request(&files, legacy), size).unwrap();
        assert_eq!(there.len(), ground_reflection_bytes());
        assert!(there == ground(&files, legacy).unwrap());
    }
}
