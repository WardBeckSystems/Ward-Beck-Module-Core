// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Reads the WAVE files that symphonia, the decoder library of the players, cannot read
//! (WardBeckSystems/WBSps.ca-Site-building-tools#143):
//!
//! - RF64 (EBU (European Broadcasting Union) Tech 3306) and BW64 (ITU-R (International Telecommunication Union,
//!   Radiocommunication Sector) BS.2088): a WAVE file whose sizes do not fit in 32 bits. They are in a chunk `ds64`.
//!   SPROCKETS makes RF64 when a recording passes 4 gigabytes.
//! - A WAVE file with more than 26 channels. SPROCKETS records up to 64 tracks in one file.
//!
//! `open` gives None for every other file: the caller gives that to symphonia, as before.
//!
//! A size in the file is never believed: it is compared with the length of the file. So a recording that is still growing,
//! or that a crash cut short, opens too.
//!
//! Why a crate of its own: the Cart Library, the Loop Player and the Paging Router each decode files, and a module may not
//! depend on another one.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// The most channels that symphonia 0.5 can name.
const MOST_ELSEWHERE: u16 = 26;
/// The size in a 32-bit field that says: the size is in the `ds64` chunk, or nobody knows it.
const SIZE_IS_ELSEWHERE: u32 = u32::MAX;
/// The number of frames that `read` gives at one time.
const FRAMES_AT_ONCE: u64 = 1 << 14;
/// The longest format chunk that is read. Why: a damaged size must not fill the memory.
const MOST_FORMAT: u64 = 1 << 10;

/// How one sample is stored.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Coding {
    /// Whole numbers without a sign, 8 bits.
    Unsigned,
    /// Whole numbers with a sign, of this many bytes.
    Signed(usize),
    Float,
    DoubleFloat,
}

impl Coding {
    fn of(tag: u16, bits: u16) -> Option<Coding> {
        match (tag, bits) {
            (1, 8) => Some(Coding::Unsigned),
            (1, 16 | 24 | 32) => Some(Coding::Signed(usize::from(bits / 8))),
            (3, 32) => Some(Coding::Float),
            (3, 64) => Some(Coding::DoubleFloat),
            _ => None,
        }
    }

    fn size(self) -> usize {
        match self {
            Coding::Unsigned => 1,
            Coding::Signed(size) => size,
            Coding::Float => 4,
            Coding::DoubleFloat => 8,
        }
    }

    /// Gives one sample as a number from -1 to 1.
    fn sample(self, bytes: &[u8]) -> f32 {
        match self {
            Coding::Unsigned => (f32::from(bytes[0]) - 128.0) / 128.0,
            Coding::Signed(size) => {
                // The bytes go to the top of the number, so that its sign is right.
                let mut whole = [0u8; 4];
                whole[4 - size..].copy_from_slice(bytes);
                (f64::from(i32::from_le_bytes(whole)) / 2_147_483_648.0) as f32
            }
            Coding::Float => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            Coding::DoubleFloat => f64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]) as f32,
        }
    }
}

/// What the format chunk says.
struct Format {
    coding: Coding,
    channel_count: u16,
    sample_rate: u32,
}

impl Format {
    fn read(bytes: &[u8]) -> Result<Format, String> {
        let short = |at: usize| bytes.get(at..at + 2).map_or(0, |bytes| u16::from_le_bytes([bytes[0], bytes[1]]));
        let long = |at: usize| u32::from(short(at)) | u32::from(short(at + 2)) << 16;
        // The extended form has the real tag at the start of its subformat.
        let tag = if short(0) == 0xFFFE { short(24) } else { short(0) };
        let (channel_count, sample_rate, frame_size, bits) = (short(2), long(4), short(12), short(14));
        let coding = Coding::of(tag, bits).ok_or_else(|| format!("format {tag} of {bits} bits is not read"))?;
        if channel_count == 0 || sample_rate == 0 || usize::from(channel_count) * coding.size() != usize::from(frame_size) {
            return Err("the format chunk is damaged".into());
        }
        Ok(Format { coding, channel_count, sample_rate })
    }

    fn frame_size(&self) -> u64 {
        u64::from(self.channel_count) * self.coding.size() as u64
    }
}

/// A WAVE file that is open at its first sample.
pub struct Wave<Source> {
    source: Source,
    format: Format,
    frame_count: u64,
    frames_left: u64,
    bytes: Vec<u8>,
    samples: Vec<f32>,
}

/// Opens the file at `path`. None: symphonia can read it, or it is not a WAVE file.
pub fn open_file(path: &Path) -> Result<Option<Wave<BufReader<File>>>, String> {
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    open(BufReader::new(file)).map_err(|error| format!("{}: {error}", path.display()))
}

/// Opens `source` at its start. None: symphonia can read it, or it is not a WAVE file.
pub fn open<Source: Read + Seek>(mut source: Source) -> Result<Option<Wave<Source>>, String> {
    let fail = |error: std::io::Error| error.to_string();
    let end = source.seek(SeekFrom::End(0)).map_err(fail)?;
    source.seek(SeekFrom::Start(0)).map_err(fail)?;
    let mut form = [0u8; 12];
    if source.read_exact(&mut form).is_err() || &form[8..] != b"WAVE" {
        return Ok(None);
    }
    let is_long = matches!(&form[..4], b"RF64" | b"BW64");
    if !is_long && &form[..4] != b"RIFF" {
        return Ok(None);
    }
    let (mut position, mut long_size, mut format) = (12u64, None, None);
    loop {
        let mut header = [0u8; 8];
        source.seek(SeekFrom::Start(position)).map_err(fail)?;
        source.read_exact(&mut header).map_err(|_| "no audio in the file".to_string())?;
        let (size, start) = (u32::from_le_bytes([header[4], header[5], header[6], header[7]]), position + 8);
        match &header[..4] {
            b"ds64" if is_long => long_size = Some(audio_size_in(&mut source).map_err(fail)?),
            b"fmt " => {
                let mut bytes = Vec::new();
                source.by_ref().take(u64::from(size).min(MOST_FORMAT)).read_to_end(&mut bytes).map_err(fail)?;
                format = Some(bytes);
            }
            b"data" => {
                let bytes = format.ok_or("no format chunk before the audio")?;
                if !is_long && u16::from_le_bytes([*bytes.get(2).unwrap_or(&0), *bytes.get(3).unwrap_or(&0)]) <= MOST_ELSEWHERE {
                    return Ok(None);
                }
                let format = Format::read(&bytes)?;
                let stated = if size == SIZE_IS_ELSEWHERE { long_size } else { Some(u64::from(size)) };
                let present = end.saturating_sub(start);
                let frame_count = stated.map_or(present, |stated| stated.min(present)) / format.frame_size();
                source.seek(SeekFrom::Start(start)).map_err(fail)?;
                return Ok(Some(Wave { source, format, frame_count, frames_left: frame_count, bytes: Vec::new(), samples: Vec::new() }));
            }
            _ => {}
        }
        position = start + u64::from(size) + u64::from(size % 2);
    }
}

/// Reads the size of the audio in a `ds64` chunk: its second number of 64 bits.
fn audio_size_in(source: &mut impl Read) -> std::io::Result<u64> {
    let mut sizes = [0u8; 16];
    source.read_exact(&mut sizes)?;
    Ok(u64::from_le_bytes([sizes[8], sizes[9], sizes[10], sizes[11], sizes[12], sizes[13], sizes[14], sizes[15]]))
}

impl<Source: Read> Wave<Source> {
    pub fn channel_count(&self) -> usize {
        usize::from(self.format.channel_count)
    }

    pub fn sample_rate(&self) -> u32 {
        self.format.sample_rate
    }

    /// The number of frames in the file. A frame is one sample of every channel.
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// The length of the audio in seconds.
    pub fn seconds(&self) -> f64 {
        self.frame_count as f64 / f64::from(self.format.sample_rate)
    }

    /// Reads the next frames, as numbers from -1 to 1, one channel beside the other. Empty: the end.
    pub fn read(&mut self) -> std::io::Result<&[f32]> {
        let frames = self.frames_left.min(FRAMES_AT_ONCE);
        self.bytes.resize((frames * self.format.frame_size()) as usize, 0);
        self.source.read_exact(&mut self.bytes)?;
        self.frames_left -= frames;
        self.samples.clear();
        let coding = self.format.coding;
        self.samples.extend(self.bytes.chunks_exact(coding.size()).map(|bytes| coding.sample(bytes)));
        Ok(&self.samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// The sizes that a test file says.
    struct Sizes {
        form: &'static [u8; 4],
        data: u32,
        long: Option<u64>,
    }

    /// Makes a WAVE file with a chunk that nobody knows, of odd length, before its format.
    fn wave(sizes: &Sizes, tag: u16, channel_count: u16, bits: u16, audio: &[u8]) -> Vec<u8> {
        let mut file = sizes.form.to_vec();
        file.extend(u32::MAX.to_le_bytes());
        file.extend(b"WAVE");
        if let Some(long) = sizes.long {
            file.extend(b"ds64\x1c\0\0\0");
            for number in [long + 100, long, 0] {
                file.extend(number.to_le_bytes());
            }
            file.extend([0u8; 4]);
        }
        file.extend(b"note\x03\0\0\0abc\0");
        file.extend(b"fmt \x10\0\0\0");
        file.extend(tag.to_le_bytes());
        file.extend(channel_count.to_le_bytes());
        file.extend(48_000u32.to_le_bytes());
        file.extend((48_000 * u32::from(channel_count * bits / 8)).to_le_bytes());
        file.extend((channel_count * bits / 8).to_le_bytes());
        file.extend(bits.to_le_bytes());
        file.extend(b"data");
        file.extend(sizes.data.to_le_bytes());
        file.extend(audio);
        file
    }

    /// Gives the number of frames that the file says, and all its samples.
    fn all(file: Vec<u8>) -> (u64, Vec<f32>) {
        let mut wave = open(Cursor::new(file)).unwrap().unwrap();
        let mut samples = Vec::new();
        loop {
            let more = wave.read().unwrap();
            if more.is_empty() {
                return (wave.frame_count(), samples);
            }
            samples.extend_from_slice(more);
        }
    }

    #[test]
    fn both_long_forms_are_read_and_a_chunk_after_the_audio_is_not_audio() {
        let audio = [0, 0, 0x40, 0, 0, 0xC0, 0xFF, 0xFF, 0x7F, 0, 0, 0x80];
        for form in [b"RF64", b"BW64"] {
            let mut file = wave(&Sizes { form, data: u32::MAX, long: Some(12) }, 1, 2, 24, &audio);
            file.extend(b"axml\x04\0\0\0abcd");
            let (frame_count, samples) = all(file);
            assert_eq!(frame_count, 2);
            assert_eq!(samples, [0.5, -0.5, 8_388_607.0 / 8_388_608.0, -1.0]);
        }
    }

    #[test]
    fn a_long_file_whose_audio_says_its_own_size_is_read() {
        // A crash between the two writes of the change to RF64 leaves this.
        let file = wave(&Sizes { form: b"RF64", data: 4, long: Some(8) }, 1, 1, 16, &[0; 8]);
        assert_eq!(all(file).0, 2);
    }

    #[test]
    fn a_file_that_is_cut_short_goes_to_its_end_in_whole_frames() {
        let file = wave(&Sizes { form: b"RF64", data: u32::MAX, long: Some(5_000_000_000) }, 1, 2, 16, &[0; 11]);
        assert_eq!(all(file).0, 2);
        let file = wave(&Sizes { form: b"RIFF", data: u32::MAX, long: None }, 1, 64, 24, &[0; 64 * 3 * 5 + 1]);
        assert_eq!(all(file).0, 5, "a recording above 4 gigabytes from before RF64");
    }

    #[test]
    fn many_channels_are_read_and_few_are_left_to_the_other_decoder() {
        let audio: Vec<u8> = (0..64i16).flat_map(|channel| (channel * 256).to_le_bytes()).collect();
        let sizes = Sizes { form: b"RIFF", data: 128, long: None };
        let (frame_count, samples) = all(wave(&sizes, 1, 64, 16, &audio));
        assert_eq!((frame_count, samples[63]), (1, 63.0 / 128.0));
        assert!(open(Cursor::new(wave(&sizes, 1, 26, 16, &audio))).unwrap().is_none());
        assert!(open(Cursor::new(b"this is not a wave file".to_vec())).unwrap().is_none());
        assert!(open(Cursor::new(Vec::new())).unwrap().is_none());
    }

    #[test]
    fn every_coding_gives_the_same_half() {
        let long = |audio: &[u8], tag, bits| all(wave(&Sizes { form: b"RF64", data: u32::MAX, long: Some(audio.len() as u64) }, tag, 1, bits, audio)).1;
        assert_eq!(long(&[192], 1, 8), [0.5]);
        assert_eq!(long(&(1i32 << 30).to_le_bytes(), 1, 32), [0.5]);
        assert_eq!(long(&0.5f32.to_le_bytes(), 3, 32), [0.5]);
        assert_eq!(long(&0.5f64.to_le_bytes(), 3, 64), [0.5]);
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let sizes = Sizes { form: b"RF64", data: u32::MAX, long: Some(2) };
        assert!(open(Cursor::new(wave(&sizes, 1, 0, 16, &[0; 2]))).is_err());
        assert!(open(Cursor::new(wave(&sizes, 7, 1, 16, &[0; 2]))).is_err());
        assert!(open(Cursor::new(b"RF64\xff\xff\xff\xffWAVE".to_vec())).is_err());
    }
}
