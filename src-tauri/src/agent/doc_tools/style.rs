// Shared document styling options for the native writers (create_document)
// and the in-place DOCX formatter (format_docx). Everything is optional:
// an absent field keeps the writer's previous output exactly as it was.
use super::super::result::{ToolErrorCode, ToolResult};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocAlign {
    Left,
    Center,
    Right,
    Justify,
}

impl DocAlign {
    fn parse(raw: &str) -> Option<DocAlign> {
        match raw {
            "left" => Some(DocAlign::Left),
            "center" => Some(DocAlign::Center),
            "right" => Some(DocAlign::Right),
            "justify" => Some(DocAlign::Justify),
            _ => None,
        }
    }

    // OOXML w:jc value.
    pub(super) fn ooxml(self) -> &'static str {
        match self {
            DocAlign::Left => "left",
            DocAlign::Center => "center",
            DocAlign::Right => "right",
            DocAlign::Justify => "both",
        }
    }

    pub(super) fn css(self) -> &'static str {
        match self {
            DocAlign::Left => "left",
            DocAlign::Center => "center",
            DocAlign::Right => "right",
            DocAlign::Justify => "justify",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct DocStyle {
    pub font: Option<String>,
    pub font_size: Option<f32>,
    pub alignment: Option<DocAlign>,
    pub line_spacing: Option<f32>,
    pub space_after: Option<f32>,
    pub margins_mm: Option<f32>,
    pub table_header_fill: Option<String>,
    pub table_header_bold: bool,
    pub table_font_size: Option<f32>,
}

fn invalid(msg: impl Into<String>) -> ToolResult {
    ToolResult::err(ToolErrorCode::InvalidArgs, msg)
}

// Six hex digits, an optional leading '#' stripped.
fn parse_hex_color(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches('#');
    (s.len() == 6 && s.chars().all(|c| c.is_ascii_hexdigit())).then(|| s.to_uppercase())
}

impl DocStyle {
    // Reads the style keys off the tool arguments. Absent keys stay None;
    // out-of-range or malformed values come back as an invalid_args envelope.
    pub(super) fn from_args(args: &Value) -> std::result::Result<DocStyle, ToolResult> {
        let mut style = DocStyle::default();
        if let Some(raw) = args.get("font").filter(|v| !v.is_null()) {
            let font = raw
                .as_str()
                .map(str::trim)
                .filter(|f| !f.is_empty() && f.chars().count() <= 64 && !f.chars().any(|c| c.is_control()))
                .ok_or_else(|| invalid("font must be a non-empty font family name (up to 64 chars)"))?;
            style.font = Some(font.to_string());
        }
        let size = |key: &str, min: f32, max: f32| -> std::result::Result<Option<f32>, ToolResult> {
            match args.get(key).filter(|v| !v.is_null()) {
                None => Ok(None),
                Some(v) => {
                    let n = v
                        .as_f64()
                        .ok_or_else(|| invalid(format!("{key} must be a number")))? as f32;
                    if !(min..=max).contains(&n) {
                        return Err(invalid(format!("{key} must be between {min} and {max} points")));
                    }
                    Ok(Some(n))
                }
            }
        };
        style.font_size = size("font_size", 6.0, 96.0)?;
        style.table_font_size = size("table_font_size", 6.0, 96.0)?;
        if let Some(raw) = args.get("alignment").filter(|v| !v.is_null()) {
            let s = raw.as_str().unwrap_or_default();
            style.alignment = Some(DocAlign::parse(s).ok_or_else(|| {
                invalid("alignment must be one of: left, center, right, justify")
            })?);
        }
        if let Some(raw) = args.get("line_spacing").filter(|v| !v.is_null()) {
            let n = raw
                .as_f64()
                .ok_or_else(|| invalid("line_spacing must be a number"))? as f32;
            if !(0.5..=3.0).contains(&n) {
                return Err(invalid("line_spacing must be between 0.5 and 3.0"));
            }
            style.line_spacing = Some(n);
        }
        if let Some(raw) = args.get("space_after").filter(|v| !v.is_null()) {
            let n = raw
                .as_f64()
                .ok_or_else(|| invalid("space_after must be a number"))? as f32;
            if !(0.0..=72.0).contains(&n) {
                return Err(invalid("space_after must be between 0 and 72 points"));
            }
            style.space_after = Some(n);
        }
        if let Some(raw) = args.get("margins_mm").filter(|v| !v.is_null()) {
            let n = raw
                .as_f64()
                .ok_or_else(|| invalid("margins_mm must be a number"))? as f32;
            if !(5.0..=60.0).contains(&n) {
                return Err(invalid("margins_mm must be between 5 and 60 mm"));
            }
            style.margins_mm = Some(n);
        }
        if let Some(raw) = args.get("table_header_fill").filter(|v| !v.is_null()) {
            let s = raw.as_str().unwrap_or_default();
            style.table_header_fill = Some(
                parse_hex_color(s)
                    .ok_or_else(|| invalid("table_header_fill must be a 6-digit hex color like D9D9D9"))?,
            );
        }
        style.table_header_bold = args
            .get("table_header_bold")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(style)
    }

    // True when no style option was passed at all.
    pub(super) fn has_docx_options(&self) -> bool {
        self.font.is_some()
            || self.font_size.is_some()
            || self.alignment.is_some()
            || self.line_spacing.is_some()
            || self.space_after.is_some()
            || self.margins_mm.is_some()
            || self.table_header_fill.is_some()
            || self.table_header_bold
            || self.table_font_size.is_some()
    }
}

// Millimetres to OOXML twips (1 mm = 56.6929 twips).
pub(super) fn mm_to_twips(mm: f32) -> i32 {
    (mm * 56.6929).round() as i32
}

// Points to half-points (w:sz units).
pub(super) fn pt_to_half_points(pt: f32) -> usize {
    (pt * 2.0).round().max(1.0) as usize
}

// Points to twips (w:spacing before/after units).
pub(super) fn pt_to_twips(pt: f32) -> u32 {
    (pt * 20.0).round().max(0.0) as u32
}
