//! Detects, decodes and re-encodes the text encodings files actually arrive in: UTF-8 (with or
//! without a BOM), UTF-16 (LE/BE, with or without a BOM) and legacy Windows code pages such as
//! Big5, GBK, Shift-JIS or Windows-1252.
//!
//! Legacy code pages are converted by Windows itself (`MultiByteToWideChar` and
//! `WideCharToMultiByte`), so MyMD carries no conversion tables of its own. Windows-1252 is
//! implemented here because it is the last-resort fallback (it accepts any byte) and must
//! behave the same on every platform.

/// How a document's text is stored on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
    /// A Windows code page, e.g. 950 (Big5) or 1252 (Western).
    CodePage(u32),
}

/// Text decoded from a file, with the encoding it was stored in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    pub encoding: TextEncoding,
    /// Whether the file started with a byte-order mark (UTF-8/UTF-16 only).
    pub bom: bool,
}

const WINDOWS_1252: u32 = 1252;
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const UTF16LE_BOM: &[u8] = &[0xFF, 0xFE];
const UTF16BE_BOM: &[u8] = &[0xFE, 0xFF];

impl TextEncoding {
    /// Short name for the status bar and menus.
    pub fn label(self) -> String {
        match self {
            Self::Utf8 => "UTF-8".to_owned(),
            Self::Utf16Le => "UTF-16 LE".to_owned(),
            Self::Utf16Be => "UTF-16 BE".to_owned(),
            Self::CodePage(cp) => match cp {
                950 => "Big5".to_owned(),
                936 => "GBK".to_owned(),
                932 => "Shift-JIS".to_owned(),
                949 => "EUC-KR".to_owned(),
                874 => "Windows-874".to_owned(),
                1250..=1258 => format!("Windows-{cp}"),
                437 => "OEM 437".to_owned(),
                850 => "OEM 850".to_owned(),
                _ => format!("CP{cp}"),
            },
        }
    }

    /// The label plus " BOM" when the file carries a byte-order mark.
    pub fn label_with_bom(self, bom: bool) -> String {
        if bom {
            format!("{} BOM", self.label())
        } else {
            self.label()
        }
    }

    /// True for UTF-8 and UTF-16, which can store any text.
    pub fn is_unicode(self) -> bool {
        matches!(self, Self::Utf8 | Self::Utf16Le | Self::Utf16Be)
    }

    /// Encodings offered by "Reopen with Encoding", the system's legacy code page first.
    pub fn choices() -> Vec<Self> {
        let mut out = vec![Self::Utf8, Self::Utf16Le, Self::Utf16Be];
        let system = system_code_page();
        let mut pages = vec![system];
        pages.extend([
            950, 936, 932, 949, 1252, 1250, 1251, 1253, 1254, 1255, 1256, 1257, 1258, 874,
        ]);
        for cp in pages {
            let enc = Self::CodePage(cp);
            if cp != 65001 && !out.contains(&enc) && code_page_available(cp) {
                out.push(enc);
            }
        }
        out
    }
}

/// Detects the encoding of `bytes` and decodes them. Never fails: Windows-1252 accepts any
/// byte sequence, so it is the last resort.
///
/// Order: byte-order mark, then UTF-16 without a BOM (only when the bytes contain NULs, since
/// ASCII stored as UTF-16 is also valid UTF-8), then UTF-8, then the system's legacy code page,
/// then Windows-1252.
pub fn detect_and_decode(bytes: &[u8]) -> Decoded {
    if let Some(rest) = bytes.strip_prefix(UTF8_BOM)
        && let Ok(text) = std::str::from_utf8(rest)
    {
        return Decoded {
            text: text.to_owned(),
            encoding: TextEncoding::Utf8,
            bom: true,
        };
    }
    for (bom, enc) in [
        (UTF16LE_BOM, TextEncoding::Utf16Le),
        (UTF16BE_BOM, TextEncoding::Utf16Be),
    ] {
        if let Some(rest) = bytes.strip_prefix(bom)
            && let Some(text) = decode_utf16(rest, enc == TextEncoding::Utf16Le)
        {
            return Decoded {
                text,
                encoding: enc,
                bom: true,
            };
        }
    }
    if bytes.contains(&0)
        && let Some(little_endian) = utf16_without_bom(bytes)
        && let Some(text) = decode_utf16(bytes, little_endian)
    {
        return Decoded {
            text,
            encoding: if little_endian {
                TextEncoding::Utf16Le
            } else {
                TextEncoding::Utf16Be
            },
            bom: false,
        };
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Decoded {
            text: text.to_owned(),
            encoding: TextEncoding::Utf8,
            bom: false,
        };
    }
    let system = system_code_page();
    if system != WINDOWS_1252
        && system != 65001
        && let Some(text) = decode_code_page(bytes, system)
    {
        return Decoded {
            text,
            encoding: TextEncoding::CodePage(system),
            bom: false,
        };
    }
    Decoded {
        text: decode_1252(bytes),
        encoding: TextEncoding::CodePage(WINDOWS_1252),
        bom: false,
    }
}

/// Decodes `bytes` as `encoding`, for "Reopen with Encoding". A BOM matching the encoding is
/// removed. Fails when the bytes are not valid in that encoding.
pub fn decode_with(bytes: &[u8], encoding: TextEncoding) -> Result<Decoded, String> {
    let fail = || format!("The file can't be read as {}.", encoding.label());
    let (text, bom) = match encoding {
        TextEncoding::Utf8 => {
            let (rest, bom) = match bytes.strip_prefix(UTF8_BOM) {
                Some(rest) => (rest, true),
                None => (bytes, false),
            };
            (std::str::from_utf8(rest).map_err(|_| fail())?.to_owned(), bom)
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let le = encoding == TextEncoding::Utf16Le;
            let bom_bytes = if le { UTF16LE_BOM } else { UTF16BE_BOM };
            let (rest, bom) = match bytes.strip_prefix(bom_bytes) {
                Some(rest) => (rest, true),
                None => (bytes, false),
            };
            (decode_utf16(rest, le).ok_or_else(fail)?, bom)
        }
        TextEncoding::CodePage(WINDOWS_1252) => (decode_1252(bytes), false),
        TextEncoding::CodePage(cp) => (decode_code_page(bytes, cp).ok_or_else(fail)?, false),
    };
    Ok(Decoded {
        text,
        encoding,
        bom,
    })
}

/// Encodes `text` as `encoding`, writing a BOM first when `bom` is set (UTF-8/UTF-16 only).
/// Fails with the first character the encoding can't store.
pub fn encode(text: &str, encoding: TextEncoding, bom: bool) -> Result<Vec<u8>, char> {
    match encoding {
        TextEncoding::Utf8 => {
            let mut out = Vec::with_capacity(text.len() + 3);
            if bom {
                out.extend_from_slice(UTF8_BOM);
            }
            out.extend_from_slice(text.as_bytes());
            Ok(out)
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let le = encoding == TextEncoding::Utf16Le;
            let mut out = Vec::with_capacity(text.len() * 2 + 2);
            if bom {
                out.extend_from_slice(if le { UTF16LE_BOM } else { UTF16BE_BOM });
            }
            for unit in text.encode_utf16() {
                out.extend_from_slice(&if le {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            Ok(out)
        }
        TextEncoding::CodePage(WINDOWS_1252) => encode_1252(text),
        TextEncoding::CodePage(cp) => match encode_code_page(text, cp) {
            Some(bytes) => Ok(bytes),
            None => Err(first_unencodable(text, |s| encode_code_page(s, cp).is_some())),
        },
    }
}

/// The first character of `text` that `encoding` can't store, if any.
pub fn first_unrepresentable(text: &str, encoding: TextEncoding) -> Option<char> {
    if encoding.is_unicode() || text.is_ascii() {
        return None;
    }
    encode(text, encoding, false).err()
}

/// Whether the start of a file looks like text in some encoding rather than binary data:
/// a UTF-16 BOM or pattern, or no NUL bytes and almost no control characters.
pub fn looks_like_text(probe: &[u8]) -> bool {
    for bom in [UTF16LE_BOM, UTF16BE_BOM] {
        if let Some(rest) = probe.strip_prefix(bom)
            && rest.len().is_multiple_of(2)
        {
            return true;
        }
    }
    if probe.contains(&0) {
        return utf16_without_bom(probe).is_some();
    }
    let controls = probe
        .iter()
        .filter(|&&b| (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B)) || b == 0x7F)
        .count();
    controls * 50 <= probe.len()
}

// ---------------------------------------------------------------------------------------------
// UTF-16
// ---------------------------------------------------------------------------------------------

/// `Some(little_endian)` when `bytes` look like UTF-16 without a BOM: most characters are
/// ASCII-range, so one byte of each pair is NUL.
fn utf16_without_bom(bytes: &[u8]) -> Option<bool> {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    let pairs = sample.len() / 2;
    let zero_even = sample.iter().step_by(2).filter(|&&b| b == 0).count();
    let zero_odd = sample.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
    if zero_odd * 10 >= pairs * 3 && zero_even * 20 <= pairs {
        Some(true)
    } else if zero_even * 10 >= pairs * 3 && zero_odd * 20 <= pairs {
        Some(false)
    } else {
        None
    }
}

/// Strict UTF-16 decoding: odd lengths and unpaired surrogates fail.
fn decode_utf16(bytes: &[u8], little_endian: bool) -> Option<String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units = pairs.iter().map(|pair| {
        if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        }
    });
    char::decode_utf16(units).collect::<Result<String, _>>().ok()
}

// ---------------------------------------------------------------------------------------------
// Windows-1252
// ---------------------------------------------------------------------------------------------

/// 0x80–0x9F in Windows-1252. The five undefined bytes map to the C1 controls of the same
/// value, as Windows does, so every byte round-trips.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn decode_1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
            _ => char::from(b),
        })
        .collect()
}

fn encode_1252(text: &str) -> Result<Vec<u8>, char> {
    text.chars()
        .map(|ch| {
            let code = ch as u32;
            if code < 0x80 || (0xA0..=0xFF).contains(&code) {
                Ok(code as u8)
            } else {
                CP1252_HIGH
                    .iter()
                    .position(|&c| c == ch)
                    .map(|i| 0x80 + i as u8)
                    .ok_or(ch)
            }
        })
        .collect()
}

/// Finds the first character `fits` rejects, testing each distinct non-ASCII character alone.
fn first_unencodable(text: &str, fits: impl Fn(&str) -> bool) -> char {
    let mut seen = std::collections::HashSet::new();
    let mut buf = [0u8; 4];
    for ch in text.chars().filter(|c| !c.is_ascii()) {
        if seen.insert(ch) && !fits(ch.encode_utf8(&mut buf)) {
            return ch;
        }
    }
    // Every character fits on its own; report the first non-ASCII one.
    text.chars().find(|c| !c.is_ascii()).unwrap_or('?')
}

// ---------------------------------------------------------------------------------------------
// Windows code pages
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetACP() -> u32;
        fn IsValidCodePage(code_page: u32) -> i32;
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            src: *const u8,
            src_len: i32,
            dst: *mut u16,
            dst_len: i32,
        ) -> i32;
        fn WideCharToMultiByte(
            code_page: u32,
            flags: u32,
            src: *const u16,
            src_len: i32,
            dst: *mut u8,
            dst_len: i32,
            default_char: *const u8,
            used_default: *mut i32,
        ) -> i32;
    }

    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
    const WC_NO_BEST_FIT_CHARS: u32 = 0x0000_0400;

    pub fn system_code_page() -> u32 {
        // SAFETY: no arguments; returns the ANSI code page id.
        unsafe { GetACP() }
    }

    pub fn is_valid(code_page: u32) -> bool {
        // SAFETY: plain value argument.
        unsafe { IsValidCodePage(code_page) != 0 }
    }

    /// Strict decode: invalid byte sequences fail instead of becoming U+FFFD.
    pub fn decode(bytes: &[u8], code_page: u32) -> Option<String> {
        if bytes.is_empty() {
            return Some(String::new());
        }
        let len = i32::try_from(bytes.len()).ok()?;
        // SAFETY: `bytes` is valid for `len` bytes; a null output buffer asks for the size.
        let needed = unsafe {
            MultiByteToWideChar(
                code_page,
                MB_ERR_INVALID_CHARS,
                bytes.as_ptr(),
                len,
                std::ptr::null_mut(),
                0,
            )
        };
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        // SAFETY: `wide` holds exactly `needed` units, as measured above.
        let written = unsafe {
            MultiByteToWideChar(
                code_page,
                MB_ERR_INVALID_CHARS,
                bytes.as_ptr(),
                len,
                wide.as_mut_ptr(),
                needed,
            )
        };
        if written != needed {
            return None;
        }
        String::from_utf16(&wide).ok()
    }

    /// Strict encode: `None` when any character has no exact equivalent in the code page.
    pub fn encode(text: &str, code_page: u32) -> Option<Vec<u8>> {
        if text.is_empty() {
            return Some(Vec::new());
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let len = i32::try_from(wide.len()).ok()?;
        let mut used_default = 0i32;
        // SAFETY: `wide` is valid for `len` units; a null output buffer asks for the size.
        let needed = unsafe {
            WideCharToMultiByte(
                code_page,
                WC_NO_BEST_FIT_CHARS,
                wide.as_ptr(),
                len,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                &mut used_default,
            )
        };
        if needed <= 0 || used_default != 0 {
            return None;
        }
        let mut out = vec![0u8; needed as usize];
        // SAFETY: `out` holds exactly `needed` bytes, as measured above.
        let written = unsafe {
            WideCharToMultiByte(
                code_page,
                WC_NO_BEST_FIT_CHARS,
                wide.as_ptr(),
                len,
                out.as_mut_ptr(),
                needed,
                std::ptr::null(),
                &mut used_default,
            )
        };
        (written == needed && used_default == 0).then_some(out)
    }
}

fn system_code_page() -> u32 {
    #[cfg(windows)]
    {
        win::system_code_page()
    }
    #[cfg(not(windows))]
    {
        WINDOWS_1252
    }
}

fn code_page_available(code_page: u32) -> bool {
    if code_page == WINDOWS_1252 {
        return true;
    }
    #[cfg(windows)]
    {
        win::is_valid(code_page)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn decode_code_page(bytes: &[u8], code_page: u32) -> Option<String> {
    if code_page == WINDOWS_1252 {
        return Some(decode_1252(bytes));
    }
    #[cfg(windows)]
    {
        win::decode(bytes, code_page)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn encode_code_page(text: &str, code_page: u32) -> Option<Vec<u8>> {
    if code_page == WINDOWS_1252 {
        return encode_1252(text).ok();
    }
    #[cfg(windows)]
    {
        win::encode(text, code_page)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_with_and_without_bom() {
        let d = detect_and_decode("héllo".as_bytes());
        assert_eq!((d.text.as_str(), d.encoding, d.bom), ("héllo", TextEncoding::Utf8, false));
        let d = detect_and_decode(b"\xEF\xBB\xBFhi");
        assert_eq!((d.text.as_str(), d.encoding, d.bom), ("hi", TextEncoding::Utf8, true));
        assert_eq!(encode("hi", TextEncoding::Utf8, true).unwrap(), b"\xEF\xBB\xBFhi");
    }

    #[test]
    fn utf16_with_bom_and_without_round_trips() {
        let text = "a,b\r\n中文\n";
        for (enc, bom) in [
            (TextEncoding::Utf16Le, true),
            (TextEncoding::Utf16Be, true),
            (TextEncoding::Utf16Le, false),
            (TextEncoding::Utf16Be, false),
        ] {
            let bytes = encode(text, enc, bom).unwrap();
            let d = detect_and_decode(&bytes);
            assert_eq!((d.text.as_str(), d.encoding, d.bom), (text, enc, bom), "{enc:?} {bom}");
        }
    }

    #[test]
    fn windows_1252_round_trips_every_byte() {
        let all: Vec<u8> = (0u8..=255).collect();
        let text = decode_with(&all, TextEncoding::CodePage(1252)).unwrap().text;
        assert_eq!(text.chars().count(), 256);
        assert!(text.contains('€') && text.contains('“'));
        assert_eq!(encode(&text, TextEncoding::CodePage(1252), false).unwrap(), all);
        assert_eq!(encode("中", TextEncoding::CodePage(1252), false), Err('中'));
    }

    #[test]
    fn invalid_utf8_falls_back_to_a_legacy_code_page() {
        // "café" in Windows-1252: not UTF-8, and not valid Big5 either (0xE9 needs a trail byte).
        let d = detect_and_decode(b"caf\xE9");
        assert!(matches!(d.encoding, TextEncoding::CodePage(_)));
        assert!(!d.bom);
        if d.encoding == TextEncoding::CodePage(1252) {
            assert_eq!(d.text, "café");
        }
    }

    #[cfg(windows)]
    #[test]
    fn big5_decodes_and_encodes_through_windows() {
        // "中文" in Big5.
        let big5 = [0xA4, 0xA4, 0xA4, 0xE5];
        let d = decode_with(&big5, TextEncoding::CodePage(950)).unwrap();
        assert_eq!(d.text, "中文");
        assert_eq!(encode("中文", TextEncoding::CodePage(950), false).unwrap(), big5);
        assert_eq!(first_unrepresentable("中文😀", TextEncoding::CodePage(950)), Some('😀'));
        assert_eq!(first_unrepresentable("中文", TextEncoding::CodePage(950)), None);
        // Invalid Big5 is refused rather than turned into replacement characters.
        assert!(decode_with(&[0xA4], TextEncoding::CodePage(950)).is_err());
    }

    #[test]
    fn text_versus_binary_probe() {
        assert!(looks_like_text(b"plain text\r\n"));
        assert!(looks_like_text(b"caf\xE9 \xA4\xA4"));
        assert!(looks_like_text(&encode("utf16 text", TextEncoding::Utf16Le, false).unwrap()));
        assert!(!looks_like_text(b"hello\0world"));
        assert!(!looks_like_text(&[1, 2, 3, 4, 5, 0xFF]));
    }

    #[test]
    fn choices_start_with_unicode_and_have_no_duplicates() {
        let choices = TextEncoding::choices();
        assert_eq!(&choices[..3], &[TextEncoding::Utf8, TextEncoding::Utf16Le, TextEncoding::Utf16Be]);
        assert!(choices.contains(&TextEncoding::CodePage(1252)));
        let unique: std::collections::HashSet<_> = choices.iter().collect();
        assert_eq!(unique.len(), choices.len());
    }
}
