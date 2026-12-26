use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flate2::write::GzEncoder;
use flate2::Compression;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::Serialize;

#[derive(Serialize)]
struct RawLocaleBundle {
    s: BTreeMap<String, String>,
    p: BTreeMap<String, BTreeMap<String, String>>,
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let locales_dir = manifest_dir.join("../../assets/locales");
    println!("cargo:rerun-if-changed={}", locales_dir.display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let out_locales_dir = out_dir.join("locales");
    fs::create_dir_all(&out_locales_dir).expect("create OUT_DIR/locales");

    let mut xml_paths: Vec<PathBuf> = fs::read_dir(&locales_dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", locales_dir.display()))
        .filter_map(|entry| {
            let p = entry.ok()?.path();
            if p.extension().and_then(|e| e.to_str()) == Some("xml") {
                Some(p)
            } else {
                None
            }
        })
        .collect();
    xml_paths.sort();

    let mut compiled: Vec<(String, usize)> = Vec::new();
    let mut total_gz_bytes = 0usize;

    for xml_path in xml_paths {
        let tag = xml_path
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("valid locale filename")
            .to_owned();
        // Guard against legacy Android alias XMLs slipping back into assets/locales/.
        if tag == "iw" || tag == "in" {
            continue;
        }
        println!("cargo:rerun-if-changed={}", xml_path.display());

        let xml_bytes = fs::read(&xml_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", xml_path.display()));
        let bundle = parse_android_strings_xml(&xml_bytes, &tag);
        let json_bytes = serde_json::to_vec(&bundle).expect("serialize locale json");

        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&json_bytes).expect("gzip locale json");
        let gz_bytes = encoder.finish().expect("finish gzip locale json");
        let gz_len = gz_bytes.len();
        total_gz_bytes += gz_len;

        let out_file = out_locales_dir.join(format!("{tag}.json.gz"));
        fs::write(&out_file, &gz_bytes)
            .unwrap_or_else(|e| panic!("failed to write {}: {e}", out_file.display()));
        compiled.push((tag, gz_len));
    }

    assert!(
        !compiled.is_empty(),
        "no locale XML files found in {}",
        locales_dir.display()
    );

    let mut index_src = String::from("pub const LOCALE_BUNDLES: &[(&str, &[u8])] = &[\n");
    for (tag, _) in &compiled {
        index_src.push_str(&format!(
            "    (\"{tag}\", include_bytes!(concat!(env!(\"OUT_DIR\"), \"/locales/{tag}.json.gz\"))),\n"
        ));
    }
    index_src.push_str("];\n");
    index_src.push_str(&format!(
        "pub const TOTAL_COMPILED_GZIP_BYTES: usize = {total_gz_bytes};\n"
    ));

    fs::write(out_dir.join("locales_index.rs"), index_src).expect("write locales_index.rs");
}

fn parse_android_strings_xml(xml_bytes: &[u8], tag: &str) -> RawLocaleBundle {
    let mut reader = Reader::from_reader(xml_bytes);
    reader.config_mut().trim_text(false);

    let mut strings = BTreeMap::new();
    let mut plurals: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    let mut current_string_name: Option<String> = None;
    let mut current_plural_name: Option<String> = None;
    let mut current_item_qty: Option<String> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name_bytes = e.name();
                let elem = name_bytes.as_ref();
                if elem == b"string" {
                    current_string_name = attr_value(&e, b"name", &reader);
                    text_buf.clear();
                } else if elem == b"plurals" {
                    current_plural_name = attr_value(&e, b"name", &reader);
                } else if elem == b"item" && current_plural_name.is_some() {
                    current_item_qty = attr_value(&e, b"quantity", &reader);
                    text_buf.clear();
                }
            }
            Ok(Event::End(e)) => {
                let name_bytes = e.name();
                let elem = name_bytes.as_ref();
                if elem == b"string" {
                    if let Some(k) = current_string_name.take() {
                        strings.insert(k, unescape_android_xml(&text_buf));
                    }
                    text_buf.clear();
                } else if elem == b"item" && current_plural_name.is_some() {
                    if let (Some(pk), Some(qty)) =
                        (current_plural_name.as_deref(), current_item_qty.take())
                    {
                        plurals
                            .entry(pk.to_owned())
                            .or_default()
                            .insert(qty, unescape_android_xml(&text_buf));
                    }
                    text_buf.clear();
                } else if elem == b"plurals" {
                    current_plural_name = None;
                    current_item_qty = None;
                    text_buf.clear();
                }
            }
            Ok(Event::Text(e)) if current_string_name.is_some() || current_item_qty.is_some() => {
                let s = e
                    .unescape()
                    .unwrap_or_else(|err| panic!("locale {tag} text unescape error: {err}"));
                text_buf.push_str(&s);
            }
            Ok(Event::CData(e)) if current_string_name.is_some() || current_item_qty.is_some() => {
                let s = reader
                    .decoder()
                    .decode(e.as_ref())
                    .unwrap_or_else(|err| panic!("locale {tag} cdata error: {err}"));
                text_buf.push_str(&s);
            }
            Ok(Event::Eof) => break,
            Err(err) => panic!("XML error parsing locale {tag}: {err}"),
            _ => {}
        }
    }

    RawLocaleBundle {
        s: strings,
        p: plurals,
    }
}

fn attr_value(
    start: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
    reader: &Reader<&[u8]>,
) -> Option<String> {
    for attr in start.attributes().flatten() {
        if attr.key.as_ref() == key {
            return attr
                .decode_and_unescape_value(reader.decoder())
                .ok()
                .map(|c| c.into_owned());
        }
    }
    None
}

fn unescape_android_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\'') => out.push('\''),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let mut hex = String::with_capacity(4);
                for _ in 0..4 {
                    if let Some(&h) = chars.peek() {
                        if h.is_ascii_hexdigit() {
                            hex.push(chars.next().unwrap());
                        } else {
                            break;
                        }
                    }
                }
                if hex.len() == 4 {
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(decoded) = char::from_u32(code) {
                            out.push(decoded);
                            continue;
                        }
                    }
                }
                out.push_str("\\u");
                out.push_str(&hex);
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}
