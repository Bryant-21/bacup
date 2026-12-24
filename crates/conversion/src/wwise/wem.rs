//! Native Starfield PCM `.wem` writer (`docs/RE/wwise_native_spec.md` §2.1): RIFF/WAVE with Wwise's 24-byte
//! `0xFFFE` `fmt `, an optional `smpl` loop, and a `JUNK` pad that puts the `data` payload on a 16-byte offset.

use audio_native::xwma::Pcm;

pub struct Wem {
    pub bytes: Vec<u8>,
    pub payload_offset: usize,
}

impl Wem {
    /// The Sound object's in-memory media size for streamed PCM: the header plus the first 100 ms.
    pub fn in_memory_size(&self, pcm: &Pcm) -> u32 {
        let first_read = self.payload_offset + pcm.sample_rate as usize * usize::from(pcm.channels) * 2 / 10;
        first_read.min(self.bytes.len()) as u32
    }
}

fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
}

/// Mono or stereo s16 PCM; `loop_frames` = inclusive `(start, end)` frame range of a loop region that is not
/// the whole file (whole-file loops need no `smpl`).
pub fn pcm_wem(pcm: &Pcm, loop_frames: Option<(u32, u32)>) -> Wem {
    let channels = pcm.channels;
    assert!(matches!(channels, 1 | 2), "PCM wem takes mono or stereo, not {channels} channels");
    let block_align = channels * 2;
    let speaker_mask: u32 = if channels == 1 { 0x4 } else { 0x3 };
    let mut fmt = Vec::with_capacity(24);
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&pcm.sample_rate.to_le_bytes());
    fmt.extend_from_slice(&(pcm.sample_rate * u32::from(block_align)).to_le_bytes());
    fmt.extend_from_slice(&block_align.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    fmt.extend_from_slice(&6u16.to_le_bytes());
    fmt.extend_from_slice(&0u16.to_le_bytes());
    fmt.extend_from_slice(&(u32::from(channels) | 1 << 8 | speaker_mask << 12).to_le_bytes());

    let mut out = Vec::with_capacity(128 + pcm.samples.len() * 2);
    out.extend_from_slice(b"RIFF\0\0\0\0WAVE");
    chunk(&mut out, b"fmt ", &fmt);
    if let Some((start, end)) = loop_frames {
        let mut smpl = Vec::with_capacity(60);
        for v in [0, 0, pcm.sample_rate, 0, 0, 0, 0, 1, 0, 0, 0, start, end, 0, 0] {
            smpl.extend_from_slice(&u32::to_le_bytes(v));
        }
        chunk(&mut out, b"smpl", &smpl);
    }
    let junk = (16 - (out.len() + 16) % 16) % 16;
    chunk(&mut out, b"JUNK", &vec![0; junk]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&((pcm.samples.len() * 2) as u32).to_le_bytes());
    let payload_offset = out.len();
    pcm.samples.iter().for_each(|s| out.extend_from_slice(&s.to_le_bytes()));
    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Wem { bytes: out, payload_offset }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::starfield_sounds::wem_to_pcm;


    #[test]
    fn pcm_wem_round_trips_through_the_wem_decoder() {
        for channels in [1u16, 2] {
            let pcm = Pcm { sample_rate: 44_100, channels, samples: (0..882).map(|i| (i * 37 - 16_000) as i16).collect() };
            let wem = pcm_wem(&pcm, None);
            assert_eq!(wem.payload_offset % 16, 0);
            assert_eq!(&wem.bytes[44..48], b"JUNK");
            let back = wem_to_pcm(&wem.bytes, None).unwrap();
            assert_eq!((back.sample_rate, back.channels, back.samples), (pcm.sample_rate, channels, pcm.samples.clone()));
            assert_eq!(wem.in_memory_size(&pcm) as usize, wem.bytes.len().min(64 + 4410 * usize::from(channels)));
        }
        let looped = pcm_wem(&Pcm { sample_rate: 48_000, channels: 1, samples: vec![0; 100] }, Some((10, 90)));
        assert_eq!((&looped.bytes[44..48], &looped.bytes[112..116], looped.payload_offset), (&b"smpl"[..], &b"JUNK"[..], 128));
    }

    #[test]
    fn rebuilds_vanilla_pcm_wems() {
        for (name, loop_frames) in [("1000019965.wem", None), ("1000239927.wem", None), ("1003632809.wem", Some((14_323, 352_183)))] {
            let Some(bytes) = crate::wwise::vanilla_soundbank_file(name) else {
                eprintln!("skipped: no extracted {name}");
                return;
            };
            let pcm = wem_to_pcm(&bytes, None).unwrap();
            assert_eq!(pcm_wem(&pcm, loop_frames).bytes, bytes, "{name}");
        }
    }
}
