//! The parent already authorized each batch. This pipe can extend the current
//! snapshot only. EOF leaves the window usable by standalone launchers.

use roblox_editor_player::preview::MAX_BYTES;
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver};

pub(super) struct Update {
    pub(super) count: usize,
    pub(super) bytes: Vec<u8>,
}

fn read(input: &mut impl Read) -> io::Result<Update> {
    let mut header = [0u8; 8];
    input.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
    // The length includes the count, followed by NEXAPAK1 entry records of at
    // least 13 bytes each. A batch may carry any number of them.
    if !(17..=MAX_BYTES).contains(&length) || !(1..=(length - 4) / 13).contains(&count) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length - 4];
    input.read_exact(&mut bytes)?;
    Ok(Update { count, bytes })
}

pub(super) fn listen(context: egui::Context) -> Receiver<Update> {
    let (send, receive) = mpsc::sync_channel(1);
    let _ = std::thread::Builder::new()
        .name("preview-assets".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            while let Ok(update) = read(&mut input) {
                if send.send(update).is_err() {
                    break;
                }
                context.request_repaint();
            }
        });
    receive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_one_bounded_batch_at_a_time() {
        let mut frame = Vec::new();
        frame.extend(17u32.to_le_bytes());
        frame.extend(1u32.to_le_bytes());
        frame.extend(42u64.to_le_bytes());
        frame.extend(1u32.to_le_bytes());
        frame.push(7);
        for end in 0..frame.len() {
            assert!(read(&mut &frame[..end]).is_err());
        }
        let frames = frame.repeat(2);
        let mut input = frames.as_slice();
        let update = read(&mut input).unwrap();
        assert_eq!(update.count, 1);
        assert_eq!(update.bytes, frame[8..]);
        assert_eq!(input, frame);
        for (size, count) in [(17, 0), (17, 129), (16, 1), (MAX_BYTES as u32 + 1, 1)] {
            frame[..4].copy_from_slice(&size.to_le_bytes());
            frame[4..8].copy_from_slice(&u32::to_le_bytes(count));
            assert!(read(&mut frame.as_slice()).is_err());
        }
    }
}
