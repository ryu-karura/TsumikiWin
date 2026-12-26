//! 子プロセス出力の文字コード判定（設計書 7.3 節、V-03）。UTF-8 が既定、UTF-16LE を検出したら変換。

/// バイト列を文字列にする。BOM 付き UTF-8/UTF-16、または NUL 交互の UTF-16LE を検出する。
pub fn decode_output(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16le(rest);
    }
    if looks_utf16le(bytes) {
        return utf16le(bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn looks_utf16le(b: &[u8]) -> bool {
    let n = b.len().min(256) & !1;
    if n < 4 {
        return false;
    }
    let nul_odd = b[..n].chunks(2).filter(|c| c[1] == 0 && c[0] != 0).count();
    nul_odd * 10 >= (n / 2) * 8 && !b[..n].chunks(2).any(|c| c[0] == 0 && c[1] == 0)
}

fn utf16le(b: &[u8]) -> String {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_plain_and_bom() {
        assert_eq!(decode_output("日本語".as_bytes()), "日本語");
        assert_eq!(decode_output(b"\xEF\xBB\xBFabc"), "abc");
    }

    #[test]
    fn utf16_with_and_without_bom() {
        let mut v = vec![0xFF, 0xFE];
        v.extend("{\"a\":1}".encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert_eq!(decode_output(&v), "{\"a\":1}");
        let v: Vec<u8> = "hello world".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_output(&v), "hello world");
    }

    #[test]
    fn short_or_empty() {
        assert_eq!(decode_output(b""), "");
        assert_eq!(decode_output(b"ab"), "ab");
    }
}
