use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Image,
}

impl ClipKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ClipKind::Text => "text",
            ClipKind::Image => "image",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "image" => ClipKind::Image,
            _ => ClipKind::Text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipCategory {
    Image,
    Url,
    Code,
    ColorHex([u8; 3]),
    Text,
}

impl ClipCategory {
    pub fn label(&self) -> &'static str {
        match self {
            ClipCategory::Image => "IMG",
            ClipCategory::Url => "URL",
            ClipCategory::Code => "CMD",
            ClipCategory::ColorHex(_) => "HEX",
            ClipCategory::Text => "TXT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter {
    All,
    Text,
    Images,
    Pinned,
}

#[derive(Debug, Clone)]
pub struct ClipEntry {
    pub id: i64,
    pub kind: ClipKind,
    pub content_text: Option<String>,
    pub ocr_text: Option<String>,
    pub image_path: Option<PathBuf>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub source_app: Option<String>,
    #[allow(dead_code)]
    pub content_hash: String,
    pub pinned: bool,
    pub created_at: i64,
}

impl ClipEntry {
    pub fn category(&self) -> ClipCategory {
        if self.kind == ClipKind::Image {
            return ClipCategory::Image;
        }
        let raw = self.content_text.as_deref().unwrap_or("").trim();
        if let Some(rgb) = parse_hex_color(raw) {
            return ClipCategory::ColorHex(rgb);
        }
        if looks_like_url(raw) {
            return ClipCategory::Url;
        }
        if looks_like_code_or_cmd(raw) {
            return ClipCategory::Code;
        }
        ClipCategory::Text
    }

    pub fn preview_title(&self, max_chars: usize) -> String {
        match self.kind {
            ClipKind::Text => {
                let raw = self.content_text.as_deref().unwrap_or("");
                let first_line = raw
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("(empty text)");
                truncate_chars(first_line, max_chars)
            }
            ClipKind::Image => {
                if let Some(ocr) = self.ocr_text.as_deref() {
                    let line = ocr
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or("");
                    if !line.is_empty() {
                        return truncate_chars(line, max_chars);
                    }
                }
                match (self.image_width, self.image_height) {
                    (Some(w), Some(h)) => format!("Screenshot  {w}×{h}"),
                    _ => "Screenshot".to_string(),
                }
            }
        }
    }

    pub fn char_count(&self) -> usize {
        self.content_text
            .as_deref()
            .map(|t| t.chars().count())
            .unwrap_or(0)
    }

    pub fn line_count(&self) -> usize {
        self.content_text
            .as_deref()
            .map(|t| t.lines().count().max(1))
            .unwrap_or(0)
    }
}

fn looks_like_url(s: &str) -> bool {
    !s.contains('\n')
        && !s.contains(' ')
        && (s.starts_with("http://") || s.starts_with("https://") || s.starts_with("www."))
}

fn looks_like_code_or_cmd(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let cmd_prefixes = [
        "cargo ", "rustup ", "git ", "npm ", "pnpm ", "python ", "pip ", "winget ", "cd ",
        "ls ", "ps ", "curl ", "docker ", "kubectl ", "sudo ", "fn ", "pub fn ", "const ",
        "let ", "import ", "def ", "class ", "select ", "insert ", "update ", "delete ",
    ];
    if cmd_prefixes.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    let structural_hits = ['{', '}', ';', '=', '<', '>', '\\']
        .iter()
        .filter(|ch| s.contains(**ch))
        .count();
    s.contains("->") || s.contains("::") || structural_hits >= 3
}

fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#')?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some([r, g, b])
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some([r, g, b])
        }
        _ => None,
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}
