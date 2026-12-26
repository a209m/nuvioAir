use nuvio_core::AppError;

pub const MAX_SUBTITLE_FONT_BYTES: usize = 32 * 1024 * 1024;

const TTF_SIGNATURE: [u8; 4] = [0x00, 0x01, 0x00, 0x00];
const OTF_SIGNATURE: [u8; 4] = *b"OTTO";
const NAME_ID_FONT_FAMILY: u16 = 1;
const NAME_ID_TYPOGRAPHIC_FAMILY: u16 = 16;

/// Extracts the font family name from a TrueType (`.ttf`) or OpenType (`.otf`) `name` table.
/// Prefers `nameID = 16` (Typographic Family) over `nameID = 1` (Font Family), and Windows
/// UTF-16BE (`platformID = 3`) over Unicode (`platformID = 0`) and MacRoman (`platformID = 1`).
/// Safely rejects corrupt, truncated, or oversized (`> 32 MiB`) buffers without panicking.
pub fn parse_opentype_family_name(bytes: &[u8]) -> Result<String, AppError> {
    if bytes.len() < 12 {
        return Err(AppError::InvalidArgument("font buffer too small (< 12 bytes)".to_owned()));
    }
    if bytes.len() > MAX_SUBTITLE_FONT_BYTES {
        return Err(AppError::InvalidArgument(format!(
            "font buffer exceeds {MAX_SUBTITLE_FONT_BYTES} byte limit"
        )));
    }
    let sig = &bytes[..4];
    if sig != TTF_SIGNATURE && sig != OTF_SIGNATURE {
        return Err(AppError::InvalidArgument("unsupported sfnt font signature".to_owned()));
    }

    let table_count = read_u16_be(bytes, 4)? as usize;
    if table_count == 0 {
        return Err(AppError::InvalidArgument("font contains zero sfnt tables".to_owned()));
    }
    let dir_end = table_count
        .checked_mul(16)
        .and_then(|n| n.checked_add(12))
        .ok_or_else(|| AppError::InvalidArgument("font table directory overflow".to_owned()))?;
    if dir_end > bytes.len() {
        return Err(AppError::InvalidArgument("truncated sfnt table directory".to_owned()));
    }

    let mut name_table_range: Option<(usize, usize)> = None;
    for i in 0..table_count {
        let entry = 12 + i * 16;
        let tag = bytes
            .get(entry..entry + 4)
            .ok_or_else(|| AppError::InvalidArgument("truncated table record".to_owned()))?;
        let offset = read_u32_be(bytes, entry + 8)? as usize;
        let length = read_u32_be(bytes, entry + 12)? as usize;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| AppError::InvalidArgument("table bounds overflow".to_owned()))?;
        if end > bytes.len() {
            return Err(AppError::InvalidArgument("truncated sfnt table data".to_owned()));
        }
        if tag == b"name" {
            name_table_range = Some((offset, end));
        }
    }

    let (name_start, name_end) =
        name_table_range.ok_or_else(|| AppError::InvalidArgument("font missing 'name' table".to_owned()))?;
    let name_table = &bytes[name_start..name_end];
    if name_table.len() < 6 {
        return Err(AppError::InvalidArgument("truncated 'name' table header".to_owned()));
    }

    let record_count = read_u16_be(name_table, 2)? as usize;
    let string_offset = read_u16_be(name_table, 4)? as usize;
    let records_end = record_count
        .checked_mul(12)
        .and_then(|n| n.checked_add(6))
        .ok_or_else(|| AppError::InvalidArgument("name records overflow".to_owned()))?;
    if records_end > name_table.len() {
        return Err(AppError::InvalidArgument("truncated 'name' records".to_owned()));
    }
    if string_offset > name_table.len() {
        return Err(AppError::InvalidArgument("name string storage offset out of bounds".to_owned()));
    }
    let string_storage = &name_table[string_offset..];

    let mut records = Vec::with_capacity(record_count);
    for i in 0..record_count {
        let base = 6 + i * 12;
        let platform_id = read_u16_be(name_table, base)?;
        let name_id = read_u16_be(name_table, base + 6)?;
        let length = read_u16_be(name_table, base + 8)? as usize;
        let offset = read_u16_be(name_table, base + 10)? as usize;
        records.push((platform_id, name_id, offset, length));
    }

    find_name(&records, string_storage, NAME_ID_TYPOGRAPHIC_FAMILY)
        .or_else(|| find_name(&records, string_storage, NAME_ID_FONT_FAMILY))
        .ok_or_else(|| AppError::InvalidArgument("font 'name' table has no usable family name".to_owned()))
}

fn find_name(records: &[(u16, u16, usize, usize)], storage: &[u8], target_id: u16) -> Option<String> {
    let mut matches: Vec<(u8, usize, usize, u16)> = records
        .iter()
        .filter(|(_, name_id, _, _)| *name_id == target_id)
        .filter_map(|&(platform_id, _, offset, length)| {
            let priority = match platform_id {
                3 => 0, // Windows UTF-16BE
                0 => 1, // Unicode UTF-16BE
                1 => 2, // MacRoman
                _ => return None,
            };
            Some((priority, offset, length, platform_id))
        })
        .collect();
    matches.sort_by_key(|&(priority, _, _, _)| priority);

    for (_, offset, length, platform_id) in matches {
        let end = offset.checked_add(length)?;
        let slice = storage.get(offset..end)?;
        let decoded = decode_name_bytes(slice, platform_id)?;
        let trimmed = decoded.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn decode_name_bytes(slice: &[u8], platform_id: u16) -> Option<String> {
    match platform_id {
        3 | 0 => {
            if !slice.len().is_multiple_of(2) {
                return None;
            }
            encoding_rs::UTF_16BE
                .decode_without_bom_handling_and_without_replacement(slice)
                .map(std::borrow::Cow::into_owned)
        }
        1 => {
            let (text, _) = encoding_rs::MACINTOSH.decode_without_bom_handling(slice);
            Some(text.into_owned())
        }
        _ => None,
    }
}

fn read_u16_be(bytes: &[u8], offset: usize) -> Result<u16, AppError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| AppError::InvalidArgument("unexpected EOF reading u16".to_owned()))?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Result<u32, AppError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| AppError::InvalidArgument("unexpected EOF reading u32".to_owned()))?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}
