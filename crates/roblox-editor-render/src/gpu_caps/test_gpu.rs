use std::ffi::OsStr;
use std::path::Path;
use std::sync::OnceLock;

use egui_wgpu::wgpu;

/// Selects hardware-only graphics tests (only the value `1`).
pub const HARDWARE_SWITCH: &str = "RUSTUDIO_TEST_GPU";
/// Set by tools/test-runner.sh for a test and everything it starts.
const SOFTWARE_MARK: &str = "RUSTUDIO_SOFTWARE_GPU";

/// Whether this process may only draw in software: a test, an example or a
/// program one of them started, without `RUSTUDIO_TEST_GPU=1`. Another
/// program may be working on the card, and a test that forgets to say
/// "software" must not disturb it. An installed editor or player and
/// `cargo run` are never held to it.
pub fn software_only() -> bool {
    static ONLY: OnceLock<bool> = OnceLock::new();
    *ONLY.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        #[cfg(target_os = "linux")]
        let parent = std::fs::read_link(format!("/proc/{}/exe", std::os::unix::process::parent_id())).ok();
        #[cfg(not(target_os = "linux"))]
        let parent: Option<std::path::PathBuf> = None;
        decide(
            std::env::var_os(HARDWARE_SWITCH).as_deref(),
            std::env::var_os(SOFTWARE_MARK).as_deref(),
            [exe.as_deref(), parent.as_deref()],
        )
    })
}

fn decide(switch: Option<&OsStr>, mark: Option<&OsStr>, programs: [Option<&Path>; 2]) -> bool {
    let is_one = |v: Option<&OsStr>| v.is_some_and(|v| v == "1");
    !is_one(switch) && (is_one(mark) || programs.into_iter().flatten().any(built_as_test))
}

/// Cargo's own places for tests and examples: `deps/name-<16 hex digits>`
/// and `examples/name`, below a profile's directory with its fingerprints.
fn built_as_test(program: &Path) -> bool {
    let Some(dir) = program.parent() else { return false };
    let in_target = || dir.parent().is_some_and(|profile| profile.join(".fingerprint").is_dir());
    if dir.ends_with("examples") {
        return in_target();
    }
    let hash = program.file_stem().and_then(OsStr::to_str).and_then(|n| n.rsplit_once('-'));
    dir.ends_with("deps") && hash.is_some_and(|(_, h)| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The instance and adapter a test draws with, from `descriptor`'s backends.
/// None with `RUSTUDIO_TEST_GPU=1` when no hardware adapter is available.
///
/// # Panics
/// When the test may only draw in software and there is no software adapter:
/// it must neither take the card nor pass without having drawn.
pub fn test_adapter(mut descriptor: wgpu::InstanceDescriptor) -> Option<(wgpu::Instance, wgpu::Adapter)> {
    // A descriptor with explicit backends (including the DX12-only test)
    // need not have read the compiler setting used by the editor it launches.
    if cfg!(target_os = "windows") && software_only() {
        let compiler = &mut descriptor.backend_options.dx12.shader_compiler;
        if matches!(compiler, wgpu::Dx12Compiler::Auto) {
            *compiler = wgpu::Dx12Compiler::default().with_env();
        }
    }
    if software_only() && descriptor.backends.contains(wgpu::Backends::VULKAN) {
        // Listing Vulkan's adapters leaves a card alone; OpenGL makes a
        // context on each one just to list it.
        descriptor.backends -= wgpu::Backends::GL;
    }
    let backends = descriptor.backends;
    let instance = wgpu::Instance::new(descriptor);
    let adapters = super::block_on(instance.enumerate_adapters(backends));
    // A headless Windows host can enumerate just the Basic Render Driver.
    // A hardware run must never fall through to WARP or another CPU device.
    let hardware = std::env::var_os(HARDWARE_SWITCH).is_some_and(|v| v == "1");
    let adapter = super::rank_adapters(&adapters, None)
        .into_iter()
        .find(|a| !hardware || !super::is_software(&a.get_info()));
    if hardware && adapter.is_none() {
        eprintln!("{HARDWARE_SWITCH}=1, no hardware graphics adapter for {backends:?}");
    }
    assert!(
        adapter.is_some() || !software_only(),
        "no software graphics adapter for {backends:?} here (Linux: Mesa's llvmpipe, package \
         mesa-vulkan-drivers; Windows: WARP). Tests don't take the graphics card unless {HARDWARE_SWITCH}=1 is set"
    );
    adapter.map(|a| (instance, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tests_and_what_they_start_are_held_to_software() {
        let dir = std::env::temp_dir().join(format!("rustudio-test-gpu-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".fingerprint")).unwrap();
        let (one, zero) = (Some(OsStr::new("1")), Some(OsStr::new("0")));
        let test = dir.join("deps/roblox_editor_render-0123456789abcdef");
        let example = dir.join("examples/dof_regression");
        let shipped = [
            dir.join("roblox-editor"),
            "/usr/bin/roblox-editor".into(),
            "/opt/deps/roblox-editor".into(),
            "/opt/examples/roblox-editor-player".into(),
        ];
        for p in [&test, &example] {
            assert!(decide(None, None, [Some(p), None]), "{p:?}");
            assert!(decide(zero, None, [Some(p), None]), "{p:?}: only 1 switches");
            assert!(!decide(one, one, [Some(p), None]), "{p:?} with the switch");
        }
        for p in &shipped {
            assert!(!decide(None, None, [Some(p), None]), "{p:?} keeps the card");
            assert!(decide(None, one, [Some(p), None]), "{p:?} started below the runner");
            assert!(decide(None, None, [Some(p), Some(&test)]), "{p:?} started by a test");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_adapter_respects_the_requested_device_type() {
        let found = test_adapter(wgpu::InstanceDescriptor::new_without_display_handle());
        if software_only() {
            let info = found.expect("an adapter").1.get_info();
            assert!(super::super::is_software(&info), "{info:?}");
        } else {
            assert!(std::env::var_os(HARDWARE_SWITCH).is_some_and(|v| v == "1"));
            if let Some((_, adapter)) = found {
                let info = adapter.get_info();
                assert!(!super::super::is_software(&info), "{info:?}");
            }
        }
    }

    /// The runner hides the cards' drivers from tests and what they start,
    /// and leaves other programs and the switch alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_runner_sets_up_tests_only() {
        use std::os::unix::fs::PermissionsExt;
        let runner = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/test-runner.sh");
        let dir = std::env::temp_dir().join(format!("rustudio-runner-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("deps")).unwrap();
        let run = |program: &str, switch: Option<&str>| {
            let path = dir.join(program);
            std::fs::write(&path, "#!/bin/sh\necho \"$RUSTUDIO_SOFTWARE_GPU|$VK_DRIVER_FILES|$1\"\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut c = std::process::Command::new(&runner);
            c.arg(&path).arg("a b").env_remove(SOFTWARE_MARK).env_remove("VK_DRIVER_FILES").env_remove(HARDWARE_SWITCH);
            if let Some(v) = switch {
                c.env(HARDWARE_SWITCH, v);
            }
            String::from_utf8(c.output().unwrap().stdout).unwrap()
        };
        let test = run("deps/t", None);
        assert!(test.starts_with("1|/") && test.ends_with(".json|a b\n"), "{test}");
        assert_eq!(run("deps/t", Some("1")), "||a b\n");
        assert_eq!(run("editor", None), "||a b\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Nothing picks an adapter past this file and `rank_adapters`.
    #[test]
    fn no_code_asks_for_an_adapter_by_itself() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut dirs = vec![root.join("src"), root.join("tests"), root.join("crates")];
        let mut found = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("gpu_caps/test_gpu.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let asks = |l: &str| l.contains(".request_adapter(") || l.contains(".enumerate_adapters(");
                    found.extend(text.lines().enumerate().filter(|(_, l)| asks(l)).map(|(i, _)| format!("{}:{}", path.display(), i + 1)));
                }
            }
        }
        assert!(found.is_empty(), "use gpu_caps::test_adapter: {found:#?}");
    }
}
