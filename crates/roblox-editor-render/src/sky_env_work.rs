//! The sky's blurred reflections (`prefilter_env_mips`) made off the thread that draws:
//! on a thread natively, on a decode worker in the browser.
use super::{mip_levels, prefilter_env_mips, Globals};

/// `prefilter_env_mips` on a thread; false if none starts.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn start(
    base_raw: std::sync::Arc<Vec<u8>>,
    base_size: u32,
    atmos: Option<Globals>,
    done: impl FnOnce(Vec<(u32, Vec<u8>)>) + Send + 'static,
) -> bool {
    std::thread::Builder::new()
        .name("roblox-editor-sky-env".into())
        .spawn(move || done(prefilter_env_mips(&base_raw, base_size, atmos.as_ref())))
        .is_ok()
}

/// `prefilter_env_mips` on a decode worker; here if it breaks.
#[cfg(target_arch = "wasm32")]
pub(super) fn start(
    base_raw: std::sync::Arc<Vec<u8>>,
    base_size: u32,
    atmos: Option<Globals>,
    done: impl FnOnce(Vec<(u32, Vec<u8>)>) + 'static,
) -> bool {
    use roblox_editor_core::offload::{kind, run, Outcome, Slot};
    roblox_editor_core::task::spawn_local(async move {
        let _slot = Slot::acquire().await;
        let sent = request(&base_raw, base_size, atmos.as_ref());
        done(match run(kind::SKY_REFLECTIONS, &sent, 0).await {
            Outcome::Done(answer) => split(&answer, base_size),
            _ => prefilter_env_mips(&base_raw, base_size, atmos.as_ref()),
        });
    });
    true
}

#[cfg(any(test, target_arch = "wasm32"))]
fn request(base_raw: &[u8], base_size: u32, atmos: Option<&Globals>) -> Vec<u8> {
    let mut out = roblox_editor_core::offload::Writer::default();
    out.u32(base_size);
    out.bytes(atmos.map_or(&[], bytemuck::bytes_of));
    out.bytes(base_raw);
    out.0
}

/// A decode worker's part of `start`: the levels one after another.
pub(crate) fn offloaded(request: &[u8]) -> Result<Vec<u8>, String> {
    let mut from = roblox_editor_core::offload::Reader::new(request);
    let (base_size, atmos, base_raw) = (from.u32()?, from.bytes()?, from.bytes()?);
    let atmos: Option<Globals> = match atmos {
        [] => None,
        bytes => Some(bytemuck::try_pod_read_unaligned(bytes).map_err(|_| "sky: no such light")?),
    };
    let levels = prefilter_env_mips(base_raw, base_size, atmos.as_ref());
    if levels.is_empty() {
        return Err("sky: the faces aren't their size".into());
    }
    Ok(levels.into_iter().flat_map(|(_, level)| level).collect())
}

/// The levels `offloaded` strung together, each half as wide as the last.
#[cfg(any(test, target_arch = "wasm32"))]
fn split(mut levels: &[u8], base_size: u32) -> Vec<(u32, Vec<u8>)> {
    (0..mip_levels(base_size, base_size))
        .map_while(|level| {
            let width = (base_size >> level).max(1);
            let (level, smaller) = levels.split_at_checked(6 * (width * width * 4) as usize)?;
            levels = smaller;
            Some((width, level.to_vec()))
        })
        .collect()
}

#[test]
fn a_worker_makes_the_same_sky_reflections() {
    let raw: Vec<u8> = (0..6 * 32 * 32 * 4).map(|i| (i * 7 % 251) as u8).collect();
    let mut light: Globals = bytemuck::Zeroable::zeroed();
    light.sky_grad = [[0.4; 4], [0.8; 4]];
    light.atmos_sky = [-0.3, 0.5, 0.2, 0.0];
    light.sun_dir = [0.0, 1.0, 0.0, 1.0];
    light.sun_color = [1.0; 4];
    light.atmos_glare = [4.0; 4];
    for atmos in [None, Some(&light)] {
        let answer = offloaded(&request(&raw, 32, atmos)).unwrap();
        assert!(split(&answer, 32) == prefilter_env_mips(&raw, 32, atmos));
    }
    assert!(offloaded(&request(&raw, 64, None)).is_err());
}
