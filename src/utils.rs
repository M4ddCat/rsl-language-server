use tower_lsp::lsp_types::{Url, Position};
use std::path::PathBuf;
use ropey::Rope;

pub fn byte_pos_to_utf16_pos(content: &str, line_idx: usize, byte_col: usize) -> Position {
    let line_text = content.lines().nth(line_idx).unwrap_or("");
    let mut utf16_col = 0;
    let mut current_bytes = 0;

    for c in line_text.chars() {
        if current_bytes >= byte_col { break; }
        current_bytes += c.len_utf8();
        utf16_col += c.len_utf16();
    }
    
    Position::new(line_idx as u32, utf16_col as u32)
}

pub fn sanitize_url(uri: &Url) -> Url {
    let mut s = uri.as_str().replace("%5c", "/").replace("%5C", "/");
    if s.starts_with("file:////") {
        s = s.replace("file:////", "file://");
    } else if s.starts_with("file:///") && !s.chars().nth(9).map_or(false, |c| c == ':') {
        s = s.replace("file:///", "file://");
    }
    Url::parse(&s).unwrap_or_else(|_| uri.clone())
}

pub fn url_to_path(uri: &Url) -> PathBuf {
    let clean_uri = sanitize_url(uri);
    if let Ok(p) = clean_uri.to_file_path() { return p; }
    
    if let Some(host) = clean_uri.host_str() {
        let path_str = clean_uri.path().replace('/', "\\");
        return PathBuf::from(format!("\\\\{}{}", host, path_str));
    }

    let path_str = clean_uri.path().replace('/', "\\");
    if !path_str.starts_with("\\\\") {
        return PathBuf::from(format!("\\\\{}", path_str.trim_start_matches('\\')));
    }
    PathBuf::from(path_str)
}

pub fn path_to_url(path: &std::path::Path) -> Url {
    let s = path.to_string_lossy();
    if s.starts_with("\\\\") {
        let clean = s.trim_start_matches('\\').replace('\\', "/");
        return Url::parse(&format!("file://{}", clean)).unwrap();
    }
    Url::from_file_path(path).unwrap_or_else(|_| Url::parse("file:///error").unwrap())
}

pub fn decode_cp866(bytes: &[u8]) -> String {
    let (res, _, _) = encoding_rs::IBM866.decode(bytes);
    res.into_owned()
}

pub fn get_word_at_position(rope: &Rope, pos: Position) -> Option<String> {
    let line_idx = pos.line as usize;
    if line_idx >= rope.len_lines() { return None; }

    let line = rope.line(line_idx).to_string(); 
    let chars: Vec<char> = line.chars().collect();
    let cp = pos.character as usize;
    
    if cp >= chars.len() { return None; }
    let (mut s, mut e) = (cp, cp);
    while s > 0 && (chars[s-1].is_alphanumeric() || chars[s-1] == '_') { s -= 1; }
    while e < chars.len() && (chars[e].is_alphanumeric() || chars[e] == '_') { e += 1; }
    
    if s == e { None } else { Some(chars[s..e].iter().collect()) }
}

pub fn position_to_char_idx(rope: &Rope, pos: Position) -> Option<usize> {
    let line_idx = pos.line as usize;
    if line_idx >= rope.len_lines() {
        return None;
    }
    let line_start_char = rope.line_to_char(line_idx);
    Some(line_start_char + pos.character as usize)
}