use std::path::Path;

/// Reads mono 16 kHz PCM16 RIFF, scaled by 1/32768 like the Java host tools.
#[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
pub fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = |what: &str| format!("{}: {what}", path.display());
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    if bytes.len() < 44 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad("expected RIFF WAV"));
    }
    let (mut offset, mut format, mut data) = (12, false, None);
    while offset + 8 <= bytes.len() {
        let (id, size) = (&bytes[offset..offset + 4], u32_at(offset + 4));
        let end = offset + 8 + size;
        if end > bytes.len() {
            return Err(bad("truncated chunk"));
        }
        if id == b"fmt " {
            if size < 16
                || u16_at(offset + 8) != 1
                || u16_at(offset + 10) != 1
                || u32_at(offset + 12) != 16_000
                || u16_at(offset + 22) != 16
            {
                return Err(bad("expected mono 16 kHz PCM16"));
            }
            format = true;
        } else if id == b"data" {
            data = Some(&bytes[offset + 8..end]);
        }
        offset = end + (size & 1);
    }
    let data = data.filter(|_| format).ok_or_else(|| bad("missing data"))?;
    Ok(data
        .chunks_exact(2)
        .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0)
        .collect())
}
