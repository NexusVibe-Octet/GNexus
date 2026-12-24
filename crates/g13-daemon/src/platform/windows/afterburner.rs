//! What MSI Afterburner measures, read from the shared memory it offers to other
//! programs (`MAHMSharedMemory`: a header, then one fixed-size record per source).
//!
//! Only opened for reading, for the time of a copy. Afterburner runs elevated, but
//! the default rights of its objects let the programs of the same session read them.

use std::ffi::c_void;
use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE};
use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
use windows_sys::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
    VirtualQuery,
};

use crate::platform::{PlatformError, PlatformResult, Reading};

const NAME: &str = "MAHMSharedMemory";
/// `dwSignature` while the content is valid (`0xDEAD` when Afterburner is closing).
const SIGNATURE: u32 = u32::from_be_bytes(*b"MAHM");
/// Signature, version, header size, number of entries, entry size.
const HEADER: usize = 5 * 4;
/// Every text of an entry (name, unit, both translated, format) has this size.
const TEXT: usize = 260;
const DATA: usize = 5 * TEXT;
const FLAGS: usize = DATA + 3 * 4;
/// Entries of version 1 stop after the flags; version 2 adds these two.
const GPU: usize = FLAGS + 4;
const SOURCE: usize = GPU + 4;
/// "Show on the Logitech keyboard's LCD" is ticked for this source.
const SHOW_IN_LCD: u32 = 2;
/// Far above what Afterburner lists: a damaged header must not make us copy more.
const MAX_ENTRIES: usize = 1024;
const MAX_ENTRY: usize = 8192;

/// The current measurements, `None` when Afterburner is not running.
pub fn readings() -> PlatformResult<Option<Vec<Reading>>> {
    Ok(copy(NAME)?.as_deref().and_then(parse))
}

struct Mapping(HANDLE);

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: a handle we opened, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: a view we mapped, unmapped once.
        unsafe { UnmapViewOfFile(self.0) };
    }
}

/// The used part of the shared memory `name` (`None`: it does not exist).
fn copy(name: &str) -> PlatformResult<Option<Vec<u8>>> {
    let failed = || PlatformError::Os(io::Error::last_os_error().to_string());
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated name.
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
    if handle.is_null() {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
            return Ok(None);
        }
        return Err(PlatformError::Os(e.to_string()));
    }
    let map = Mapping(handle);
    // SAFETY: valid handle; the whole memory, read-only.
    let view = View(unsafe { MapViewOfFile(map.0, FILE_MAP_READ, 0, 0, 0) });
    if view.0.Value.is_null() {
        return Err(failed());
    }
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: address of our view, valid out-pointer of the size given.
    if unsafe { VirtualQuery(view.0.Value, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return Err(failed());
    }
    let head = words(view.0.Value, HEADER.min(info.RegionSize));
    let wanted = layout(&head).map_or(0, |(start, size, n)| start + size * n);
    Ok(Some(words(view.0.Value, wanted.min(info.RegionSize))))
}

/// Copy the first `len` bytes (rounded down to whole words) of a mapped view.
fn words(view: *const c_void, len: usize) -> Vec<u8> {
    let p = view.cast::<u32>();
    // SAFETY: the caller stays within the view, which is page-aligned. Volatile: the
    // other program may write meanwhile (a value read halfway is right the next time).
    (0..len / 4).flat_map(|i| unsafe { p.add(i).read_volatile() }.to_le_bytes()).collect()
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Offset of the entries, their size and their number, if the header makes sense.
fn layout(b: &[u8]) -> Option<(usize, usize, usize)> {
    if u32_at(b, 0)? != SIGNATURE {
        return None;
    }
    let [start, n, size] = [u32_at(b, 8)? as usize, u32_at(b, 12)? as usize, u32_at(b, 16)? as usize];
    ((HEADER..=4096).contains(&start) && (GPU..=MAX_ENTRY).contains(&size)).then_some((start, size, n.min(MAX_ENTRIES)))
}

fn parse(b: &[u8]) -> Option<Vec<Reading>> {
    let (start, size, n) = layout(b)?;
    Some(b.get(start..)?.chunks_exact(size).take(n).filter_map(entry).collect())
}

fn entry(e: &[u8]) -> Option<Reading> {
    let text = |i: usize| ansi(&e[i * TEXT..(i + 1) * TEXT]);
    let value = f32::from_bits(u32_at(e, DATA)?);
    Some(Reading {
        // -1: a source of no particular kind / of no particular card
        source: u32_at(e, SOURCE).filter(|&s| s != u32::MAX),
        gpu: u32_at(e, GPU).filter(|&g| g != u32::MAX),
        name: text(0),
        unit: text(1),
        local_name: text(2),
        local_unit: text(3),
        decimals: decimals(&text(4)),
        // FLT_MAX: nothing to show for now
        value: (value.is_finite() && value != f32::MAX).then_some(value),
        on_lcd: u32_at(e, FLAGS)? & SHOW_IN_LCD != 0,
    })
}

/// Digits after the point of a C format (`"%.3f"` → 3), 0 when it does not say.
fn decimals(format: &str) -> usize {
    let digits = format.split_once('.').map_or("", |(_, d)| d);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse().unwrap_or(0).min(3)
}

/// Text in the system's code page, up to its NUL.
fn ansi(b: &[u8]) -> String {
    let b = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
    if b.is_ascii() {
        return String::from_utf8_lossy(b).trim().to_string();
    }
    let mut wide = vec![0u16; b.len()]; // never more characters than bytes
    // SAFETY: both buffers with their lengths.
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, b.as_ptr(), b.len() as i32, wide.as_mut_ptr(), wide.len() as i32) };
    String::from_utf16_lossy(&wide[..n.max(0) as usize]).trim().to_string()
}

/// Stands in for Afterburner: the same shared memory, filled with made-up values.
/// For the tests and `g13-lab afterburner fake`.
pub mod fake {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, PAGE_READWRITE};

    use super::*;

    const START: usize = 32;
    const SIZE: usize = SOURCE + 4;

    /// The bytes Afterburner would share for `readings` (texts must be ASCII or `°`).
    pub fn bytes(readings: &[Reading]) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [SIGNATURE, 0x0002_0000, START as u32, readings.len() as u32, SIZE as u32, 0, 0, 0] {
            b.extend(v.to_le_bytes());
        }
        for r in readings {
            let format = format!("%.{}f", r.decimals);
            for t in [&r.name, &r.unit, &r.local_name, &r.local_unit, &format] {
                let mut field = [0u8; TEXT];
                for (to, c) in field.iter_mut().zip(t.chars()) {
                    *to = c as u8; // Latin-1, like the Western code pages for `°`
                }
                b.extend(field);
            }
            for v in [r.value.unwrap_or(f32::MAX), 0.0, 100.0] {
                b.extend(v.to_le_bytes());
            }
            for v in [if r.on_lcd { SHOW_IN_LCD } else { 0 }, r.gpu.unwrap_or(u32::MAX), r.source.unwrap_or(u32::MAX)] {
                b.extend(v.to_le_bytes());
            }
        }
        b
    }

    /// Shared until dropped.
    pub struct Shared {
        view: View,
        _map: Mapping,
        len: usize,
    }

    impl Shared {
        /// Under Afterburner's own name; refused while the real one runs.
        pub fn new(len: usize) -> PlatformResult<Self> {
            Self::named(NAME, len)
        }

        pub(super) fn named(name: &str, len: usize) -> PlatformResult<Self> {
            let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
            // SAFETY: memory backed by the paging file, NUL-terminated name.
            let h = unsafe {
                CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, len as u32, wide.as_ptr())
            };
            let e = io::Error::last_os_error();
            if h.is_null() {
                return Err(PlatformError::Os(e.to_string()));
            }
            let map = Mapping(h);
            if e.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
                return Err(PlatformError::Os("MSI Afterburner is running".into()));
            }
            // SAFETY: valid handle; the whole memory.
            let view = View(unsafe { MapViewOfFile(map.0, FILE_MAP_WRITE, 0, 0, 0) });
            if view.0.Value.is_null() {
                return Err(PlatformError::Os(io::Error::last_os_error().to_string()));
            }
            Ok(Self { view, _map: map, len })
        }

        pub fn write(&mut self, bytes: &[u8]) {
            assert!(bytes.len() <= self.len);
            // SAFETY: within the view, which only this program writes to.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.view.0.Value.cast::<u8>(), bytes.len()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(name: &str, unit: &str, value: Option<f32>) -> Reading {
        Reading {
            source: Some(0x80),
            gpu: None,
            name: name.into(),
            unit: unit.into(),
            local_name: format!("{name} (fr)"),
            local_unit: unit.into(),
            decimals: 0,
            value,
            on_lcd: false,
        }
    }

    fn sample() -> Vec<Reading> {
        vec![
            Reading { gpu: Some(0), source: Some(0), on_lcd: true, ..reading("GPU temperature", "°C", Some(39.0)) },
            Reading { decimals: 3, ..reading("GPU voltage", "V", Some(1.025)) },
            Reading { source: None, ..reading("Framerate", "FPS", None) },
        ]
    }

    #[test]
    fn reads_what_another_program_shares() {
        let name = format!("G13Test-{}", std::process::id());
        assert_eq!(copy(&name), Ok(None), "nobody shares it yet");
        let bytes = fake::bytes(&sample());
        let mut shared = fake::Shared::named(&name, bytes.len()).unwrap();
        shared.write(&bytes);
        let got = copy(&name).unwrap().unwrap();
        assert_eq!(got, bytes, "only the used part is copied");
        assert_eq!(parse(&got), Some(sample()));
        assert!(fake::Shared::named(&name, 64).is_err(), "never written over another program's");
        // closing: marked as no longer valid, then gone
        shared.write(&0xDEAD_u32.to_le_bytes());
        assert_eq!(copy(&name).unwrap().as_deref().and_then(parse), None);
        drop(shared);
        assert_eq!(copy(&name), Ok(None));
    }

    #[test]
    fn entries_of_the_first_version_have_no_source() {
        let mut b = fake::bytes(&sample()[..1]);
        b.truncate(b.len() - 8); // no card, no source
        b[16..20].copy_from_slice(&(GPU as u32).to_le_bytes());
        let r = &parse(&b).unwrap()[0];
        assert_eq!((r.source, r.gpu, r.value, r.on_lcd), (None, None, Some(39.0), true));
    }

    #[test]
    fn a_damaged_memory_is_harmless() {
        let good = fake::bytes(&sample());
        // cut anywhere: whole entries only
        for len in (0..good.len()).step_by(7) {
            assert!(parse(&good[..len]).unwrap_or_default().len() <= 2);
        }
        // sizes and counts that make no sense
        for (at, v) in [(8, 0u32), (8, u32::MAX), (16, 0), (16, 12), (16, u32::MAX), (0, 0)] {
            let mut b = good.clone();
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
            assert_eq!(parse(&b), None, "{v} at {at}");
        }
        let mut b = good.clone();
        b[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse(&b).map(|r| r.len()), Some(3), "no more than what is there");
        // a text without its NUL
        let mut b = good;
        b[32..32 + TEXT].fill(b'A');
        assert_eq!(parse(&b).unwrap()[0].name.len(), TEXT);
    }

    #[test]
    fn decimals_of_a_format() {
        for (f, n) in [("%.0f", 0), ("%.3f", 3), ("%5.1f", 1), ("%d", 0), ("", 0), ("%.99f", 3), ("%.f", 0)] {
            assert_eq!(decimals(f), n, "{f}");
        }
    }
}
