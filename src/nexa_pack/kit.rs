//! The download for Roblox Studio: one ZIP with the place, its files and an
//! opener that puts the files into Studio's `content/nexa` folder.
//!
//! `assets/studio-open/studio.ps1` is the one piece that places files. The
//! opener in the ZIP runs it, and the Desktop app and the Connector can run it
//! on the same folder.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use flate2::{write::DeflateEncoder, Compression, Crc};
use roblox_editor_core::doc::Document;
use roblox_editor_core::embedded_assets::pack::{self, Report, Source, Spill};
use sha2::{Digest, Sha256};

const PLACER: &str = include_str!("../../assets/studio-open/studio.ps1");
const OPENER: &str = include_str!("../../assets/studio-open/open.cmd");
const REMOVER: &str = include_str!("../../assets/studio-open/remove.cmd");
const README: &str = include_str!("../../assets/studio-open/README.txt");
const PLUGIN_FILE: &str = "nexa/NexaAssetPreview.rbxmx";

/// What the kit leaves out or cannot fix.
pub struct Kit {
    pub bytes: u64,
    /// Local ids that a script puts into an address by itself.
    pub loose: Vec<String>,
    /// What it shows in pieces, and how sharp the materials are in Roblox Studio.
    pub pieces: pack::Pieces,
}

/// A name Windows accepts, for the place inside the ZIP.
fn place_name(input: &Path) -> String {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let clean: String = stem.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(100).collect();
    let clean = clean.trim().trim_end_matches('.');
    let device = clean.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let number = |prefix: &str| device.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n != "0" && n.as_bytes()[0].is_ascii_digit());
    let reserved = matches!(device.as_str(), "" | "CON" | "PRN" | "AUX" | "NUL") || number("COM") || number("LPT");
    format!("{}{clean}.rbxl", if reserved { "Place " } else { "" })
}

/// MS-DOS time and date words (UTC) for ZIP headers; 1980-01-01 for clocks before it.
fn dos_time(unix_seconds: u64) -> (u16, u16) {
    let days = (unix_seconds / 86_400) as i64;
    let secs = unix_seconds % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    if !(1980..=2107).contains(&year) {
        return (0, (1 << 5) | 1);
    }
    let time = ((secs / 3_600) << 11) | (((secs % 3_600) / 60) << 5) | ((secs % 60) / 2);
    let date = (((year - 1980) as u64) << 9) | ((month as u64) << 5) | day as u64;
    (time as u16, date as u16)
}

/// Writes a ZIP one file at a time, each deflated when that makes it smaller.
struct Zip<W: Write> {
    out: W,
    at: u64,
    names: HashSet<String>,
    central: Vec<u8>,
    dated: (u16, u16),
}

impl<W: Write> Zip<W> {
    fn new(out: W) -> Self {
        let now = roblox_editor_core::time::SystemTime::now().duration_since(roblox_editor_core::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        Self { out, at: 0, names: HashSet::new(), central: Vec::new(), dated: dos_time(now) }
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.out.write_all(bytes).map_err(|e| e.to_string())?;
        self.at += bytes.len() as u64;
        // Offsets and sizes are 32-bit words without the ZIP64 extension.
        if self.at > u32::MAX as u64 {
            return Err("the Studio kit would be over 4 GiB".into());
        }
        Ok(())
    }

    fn add(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        self.add_deflated(name, data, &deflated(data)?)
    }

    /// Adds `data`, which `packed` holds deflated.
    fn add_deflated(&mut self, name: &str, data: &[u8], packed: &[u8]) -> Result<(), String> {
        let length = u16::try_from(name.len()).map_err(|_| "the Studio kit file name is too long")?;
        if self.names.len() >= usize::from(u16::MAX - 1) {
            return Err("the Studio kit has too many files".into());
        }
        // Studio opens the kit on Windows. Generated asset paths are ASCII.
        if !self.names.insert(name.to_ascii_lowercase()) {
            return Err(format!("duplicate file in the Studio kit: {name}"));
        }
        let mut crc = Crc::new();
        crc.update(data);
        let (method, body) = if packed.len() < data.len() { (8u16, packed) } else { (0, data) };
        let size = u32::try_from(data.len()).map_err(|_| format!("{name} is over 4 GiB"))?;
        // Shared by both headers: version, UTF-8 names, method, date, sizes, name length.
        let mut common = Vec::new();
        common.extend_from_slice(&20u16.to_le_bytes());
        common.extend_from_slice(&0x0800u16.to_le_bytes());
        common.extend_from_slice(&method.to_le_bytes());
        common.extend_from_slice(&self.dated.0.to_le_bytes());
        common.extend_from_slice(&self.dated.1.to_le_bytes());
        common.extend_from_slice(&crc.sum().to_le_bytes());
        common.extend_from_slice(&(body.len() as u32).to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&length.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        let offset = self.at as u32;
        self.central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        self.central.extend_from_slice(&20u16.to_le_bytes());
        self.central.extend_from_slice(&common);
        self.central.extend_from_slice(&[0u8; 10]);
        self.central.extend_from_slice(&offset.to_le_bytes());
        self.central.extend_from_slice(name.as_bytes());
        self.put(&0x0403_4b50u32.to_le_bytes())?;
        self.put(&common)?;
        self.put(name.as_bytes())?;
        self.put(body)
    }

    fn finish(mut self) -> Result<u64, String> {
        let start = self.at as u32;
        let central = std::mem::take(&mut self.central);
        self.put(&central)?;
        let mut end = 0x0605_4b50u32.to_le_bytes().to_vec();
        end.extend_from_slice(&[0u8; 4]);
        let count = self.names.len() as u16;
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&(central.len() as u32).to_le_bytes());
        end.extend_from_slice(&start.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        self.put(&end)?;
        self.out.flush().map_err(|e| e.to_string())?;
        Ok(self.at)
    }
}

fn deflated(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).map_err(|e| e.to_string())?;
    encoder.finish().map_err(|e| e.to_string())
}

fn crlf(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes()
}

/// What the person reads first; `{name}`, `{files}` and `{notes}` are filled in.
fn readme(name: &str, files: usize, report: &Report, loose: &[String], left_out: usize) -> Vec<u8> {
    let mut notes = String::new();
    if !report.missing.is_empty() {
        notes.push_str(&format!("- {} files that the place uses were not there when it was packed. They stay empty.\n", report.missing.len()));
    }
    if !loose.is_empty() {
        notes.push_str(&format!("- Scripts build the address of {} files by themselves. Those files may stay empty in Studio.\n", loose.len()));
    }
    if left_out > 0 {
        notes.push_str(&format!(
            "- {left_out} parts show their pictures at 1024 pixels here instead of full size, because the ZIP would be too large otherwise.\n"
        ));
    }
    crlf(&README.replace("{name}", name).replace("{files}", &files.to_string()).replace("{notes}", &notes))
}

/// Writes the kit for the packed place `doc`, turning it into the copy for
/// Studio. The files are read again one at a time, and must be the packed ones.
/// `spill` has the text of the place's modules. Over `maximum` bytes it leaves
/// out pieces of large pictures, those first that sharpen the least.
#[allow(clippy::too_many_arguments)]
pub fn write(
    out: impl Write,
    input: &Path,
    doc: &mut Document,
    sources: Vec<Source>,
    avatar_meshes: &std::collections::BTreeMap<u64, String>,
    report: &Report,
    spill: &Spill,
    maximum: Option<u64>,
) -> Result<Kit, String> {
    let name = place_name(input);
    let mut zip = Zip::new(out);
    let mut files = 0;
    let mut list = format!("{name}\n");
    let mut made = pack::write_studio_kit(&mut doc.dom, sources, avatar_meshes, Some(spill), |file| {
        zip.add(&format!("nexa/files/{}", file.name), &file.bytes)?;
        list.push_str(&format!("{}  {}\n", file.sha256(), file.name));
        files += 1;
        Ok(())
    })?;
    // Bind the opener to the complete manifest, including the place name.
    // A half-extracted or mixed kit must never be reported as verified.
    let manifest = crlf(&list);
    let opener = PLACER.replace("{manifest}", &roblox_editor_core::lower_hex(Sha256::digest(&manifest)));
    zip.add("nexa/files.txt", &manifest)?;
    zip.add("nexa/studio.ps1", &crlf(&opener))?;
    zip.add(PLUGIN_FILE, &pack::plugin_model()?)?;
    zip.add("Open in Roblox Studio.cmd", &crlf(OPENER))?;
    zip.add("Remove from Roblox Studio.cmd", &crlf(REMOVER))?;
    let most = maximum.unwrap_or(u64::MAX).min(u64::from(u32::MAX));
    loop {
        let mut place = Vec::new();
        pack::write_place(&doc.encode_all(false)?, false, spill, &mut place)?;
        let packed = deflated(&place)?;
        // What follows it: its headers, the README and the directory.
        let total = zip.at + zip.central.len() as u64 + packed.len().min(place.len()) as u64 + 16_384;
        let over = total.saturating_sub(most);
        // The place holds cut-outs as text, which the ZIP makes smaller again.
        if over > 0 && made.pieces.leave_out(&mut doc.dom, over + over / 3) {
            continue;
        }
        zip.add_deflated(&name, &place, &packed)?;
        break;
    }
    zip.add("README.txt", &readme(&name, files, report, &made.loose, made.pieces.left_out()))?;
    Ok(Kit { bytes: zip.finish()?, loose: made.loose, pieces: made.pieces })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_names_are_safe_on_windows() {
        let name = |s: &str| place_name(Path::new(s));
        assert_eq!(name("/x/City.rbxl"), "City.rbxl");
        assert_eq!(name("/x/A: \"b\"?.rbxl"), "A_ _b__.rbxl");
        assert_eq!(name("/x/con.rbxl"), "Place con.rbxl");
        assert_eq!(name("/x/COM1.old.rbxl"), "Place COM1.old.rbxl");
        assert_eq!(name("/x/Common.rbxl"), "Common.rbxl");
        assert_eq!(name("/x/ .rbxl"), "Place .rbxl");
    }

    #[test]
    fn zip_dates_are_dos_words() {
        assert_eq!(dos_time(0), (0, (1 << 5) | 1));
        let (time, date) = dos_time(1_797_557_582);
        assert_eq!(((date >> 9) + 1980, (date >> 5) & 15, date & 31), (2026, 12, 18));
        assert_eq!((time >> 11, (time >> 5) & 63, (time & 31) * 2), (1, 33, 2));
    }

    #[test]
    fn zip_rejects_duplicate_windows_paths_before_writing_another_entry() {
        let mut zip = Zip::new(Vec::new());
        zip.add("nexa/files/part.mesh", b"first").unwrap();
        let before = (zip.at, zip.central.len());
        for name in ["nexa/files/part.mesh", "nexa/files/PART.mesh"] {
            assert!(zip.add(name, b"second").unwrap_err().contains("duplicate"));
        }
        assert!(zip.add(&"a".repeat(65536), b"long name").is_err());
        assert_eq!((zip.at, zip.central.len()), before);
        assert_eq!(zip.names.len(), 1);
    }

    /// Reads the ZIP the way an unzip tool does: from the directory at its end
    /// to a local header with the same name, and the data behind it.
    #[test]
    fn zip_lists_its_files() {
        use std::io::Read;
        let long = b"mesh ".repeat(4000);
        let files: [(&str, &[u8]); 3] = [("a.txt", b"hello"), ("nexa/b", b""), ("c", &long)];
        let mut bytes = Vec::new();
        let mut zip = Zip::new(&mut bytes);
        for (name, data) in files {
            zip.add(name, data).unwrap();
        }
        assert_eq!(zip.finish().unwrap(), bytes.len() as u64);
        let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]) as usize;
        let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
        let end = bytes.len() - 22;
        assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
        assert_eq!(u16_at(end + 10), files.len());
        let mut entry = u32_at(end + 16);
        assert_eq!(entry + u32_at(end + 12), end);
        for (name, data) in files {
            assert_eq!(&bytes[entry..entry + 4], b"PK\x01\x02");
            assert_eq!(&bytes[entry + 46..entry + 46 + name.len()], name.as_bytes());
            let local = u32_at(entry + 42);
            assert_eq!(&bytes[local..local + 4], b"PK\x03\x04");
            assert_eq!(&bytes[local + 30..local + 30 + name.len()], name.as_bytes());
            let start = local + 30 + name.len();
            let body = &bytes[start..start + u32_at(local + 18)];
            let mut read = Vec::new();
            match u16_at(local + 8) {
                0 => read.extend_from_slice(body),
                _ => drop(flate2::read::DeflateDecoder::new(body).read_to_end(&mut read).unwrap()),
            }
            assert_eq!(read, data);
            let mut crc = Crc::new();
            crc.update(data);
            assert_eq!(u32_at(entry + 16), crc.sum() as usize);
            entry += 46 + name.len();
        }
        assert_eq!(entry, end);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn verify_studio_install_before_open() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/windows/test-studio-open.ps1");
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoLogo", "-NonInteractive", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(fixture)
            .status()
            .expect("Windows PowerShell");
        assert!(status.success());
    }

    /// The scripts are ASCII, because Windows PowerShell reads a file without
    /// a mark in the local code page, and the README has no gaps left.
    #[test]
    fn texts_are_ready_for_windows() {
        for text in [PLACER, OPENER, REMOVER, README] {
            assert!(text.is_ascii());
        }
        assert_eq!(crlf("one\r\ntwo\n"), b"one\r\ntwo\r\n");
        assert_eq!(PLACER.matches("{manifest}").count(), 1);
        let report = Report { assets: Vec::new(), missing: vec!["1".into()], dropped: Vec::new(), heavy: Vec::new() };
        let text = String::from_utf8(readme("City.rbxl", 7, &report, &[], 3)).unwrap();
        assert!(text.contains("City.rbxl") && text.contains("- 1 files") && text.contains("- 3 parts") && !text.contains('{'));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
    }
}
