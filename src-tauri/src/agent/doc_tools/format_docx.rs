// format_docx: styles an EXISTING .docx in place without touching its text.
// The package is opened as a ZIP, word/document.xml and word/styles.xml are
// parsed into a small DOM, the requested properties are applied (font family,
// body/table size, alignment, line spacing, paragraph spacing, page margins,
// table header shading/bold) and the package is written back atomically.
// Runs use the font/size via a complete w:rPr, document defaults and styles
// get the same font, so the formatting sticks across Word/Pages/LibreOffice.
use super::paths::{extension, resolve_target, write_atomic};
use super::style::{mm_to_twips, pt_to_half_points, pt_to_twips, DocStyle};
use super::super::harness_tools::{in_default_territory, resolve_path};
use super::super::result::{ToolErrorCode, ToolResult};
use super::super::tool::{PermissionPolicy, Tool, ToolClass, ToolCtx};
use crate::error::{AppError, Result};
use quick_xml::events::{BytesCData, BytesEnd, BytesRef, BytesStart, BytesText, Event};
use quick_xml::{Reader, XmlVersion};
use quick_xml::Writer;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};

pub struct FormatDocxTool {
    harness: bool,
}

impl FormatDocxTool {
    pub fn project() -> Self {
        FormatDocxTool { harness: false }
    }
    pub fn harness() -> Self {
        FormatDocxTool { harness: true }
    }
}

impl Tool for FormatDocxTool {
    fn name(&self) -> &str {
        "format_docx"
    }
    fn description(&self) -> &str {
        "Format an EXISTING .docx file in place without changing its text: font family, body/table font size (points), alignment (left|center|right|justify) for body paragraphs, line_spacing (multiplier), space_after (points), page margins_mm, table_header_fill (6-digit hex color for the first row), table_header_bold. Use it when the document already exists and its text must stay as-is (e.g. style an act with Arial 12). For a brand-new document use create_document. Pass at least one option; the file is rewritten atomically through a temp file."
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "font": { "type": "string" },
                "font_size": { "type": "number" },
                "table_font_size": { "type": "number" },
                "alignment": { "type": "string", "enum": ["left", "center", "right", "justify"] },
                "line_spacing": { "type": "number" },
                "space_after": { "type": "number" },
                "margins_mm": { "type": "number" },
                "table_header_fill": { "type": "string" },
                "table_header_bold": { "type": "boolean" }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }
    fn class(&self) -> ToolClass {
        ToolClass::Mutating
    }
    fn policy(&self) -> PermissionPolicy {
        if self.harness {
            PermissionPolicy::CheckConditional
        } else {
            PermissionPolicy::Skip
        }
    }
    fn danger_reason(&self, args: &Value, ctx: &ToolCtx) -> Option<String> {
        if !self.harness {
            return None;
        }
        let wd = ctx.scope.as_deref().or(ctx.working_dir.as_deref())?;
        let raw = args.get("path").and_then(Value::as_str)?;
        let path = resolve_path(raw, wd);
        (!in_default_territory(&path, wd, ctx.scope.is_some()))
            .then(|| "изменение файла .docx вне Harness/ и Projects/".to_string())
    }
    fn execute(&self, args: &Value, ctx: &ToolCtx) -> Result<ToolResult> {
        let wd = ctx.scope.clone().or_else(|| ctx.working_dir.clone()).ok_or(AppError::NotConfigured)?;
        let (label, path) = match resolve_target(args, ctx, &wd) {
            Ok(v) => v,
            Err(e) => {
                let code = if e.to_string().contains("not found") {
                    ToolErrorCode::NotFound
                } else {
                    ToolErrorCode::InvalidArgs
                };
                return Ok(ToolResult::err(code, e.to_string()));
            }
        };
        if extension(&path) != "docx" {
            return Ok(ToolResult::err(
                ToolErrorCode::InvalidArgs,
                "format_docx works on .docx files only",
            ));
        }
        if !path.is_file() {
            return Ok(ToolResult::err(
                ToolErrorCode::NotFound,
                format!("document not found: {}", path.display()),
            ));
        }
        let style = match DocStyle::from_args(args) {
            Ok(s) => s,
            Err(r) => return Ok(r),
        };
        if !style.has_docx_options() {
            return Ok(ToolResult::err(
                ToolErrorCode::InvalidArgs,
                "pass at least one formatting option: font, font_size, table_font_size, alignment, line_spacing, space_after, margins_mm, table_header_fill or table_header_bold",
            ));
        }
        let original = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => return Ok(ToolResult::err(ToolErrorCode::ExecutionError, e.to_string())),
        };
        match format_docx_bytes(&original, &style) {
            Ok(bytes) => match write_atomic(&path, &bytes) {
                Ok(written) => Ok(ToolResult::ok(json!({
                    "path": label,
                    "format": "docx",
                    "bytes": written,
                    "formatted": true,
                }))),
                Err(e) => Ok(ToolResult::err(ToolErrorCode::ExecutionError, e.to_string())),
            },
            Err(e) => Ok(ToolResult::err(ToolErrorCode::InvalidArgs, e.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal XML DOM (elements, raw text, CDATA, entity refs) for the two parts
// we edit. Everything unknown round-trips unchanged.

#[derive(Debug, Clone)]
enum Node {
    Element(Element),
    Text(String),
    CData(String),
    GeneralRef(String),
}

#[derive(Debug, Clone)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map(|(_, local)| local).unwrap_or(name)
}

fn prefix_of(name: &str) -> &str {
    name.rsplit_once(':').map(|(prefix, _)| prefix).unwrap_or("w")
}

impl Element {
    fn new(name: &str) -> Element {
        Element {
            name: name.to_string(),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }

    fn local(&self) -> &str {
        local_name(&self.name)
    }

    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn set_attr(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.attrs.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => self.attrs.push((key.to_string(), value)),
        }
    }

    fn remove_attr(&mut self, key: &str) {
        self.attrs.retain(|(k, _)| k != key);
    }

    fn element_children(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    fn find_child_mut(&mut self, local: &str) -> Option<&mut Element> {
        self.children.iter_mut().find_map(|n| match n {
            Node::Element(e) if e.local() == local => Some(e),
            _ => None,
        })
    }
}

fn parse_dom(xml: &str) -> Result<Element> {
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| AppError::Invalid(format!("malformed XML: {e}")))?;
        match event {
            Event::Start(e) => {
                stack.push(element_from_start(&e));
            }
            Event::Empty(e) => {
                let el = element_from_start(&e);
                match stack.last_mut() {
                    Some(parent) => parent.children.push(Node::Element(el)),
                    None => root = Some(el),
                }
            }
            Event::End(_) => {
                if let Some(el) = stack.pop() {
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(Node::Element(el)),
                        None => root = Some(el),
                    }
                }
            }
            Event::Text(e) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(e.into_inner().into_owned()));
                }
            }
            Event::CData(e) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::CData(e.into_inner().into_owned()));
                }
            }
            Event::GeneralRef(r) => {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::GeneralRef(r.into_inner().into_owned()));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    root.ok_or_else(|| AppError::Invalid("empty XML document".into()))
}

fn element_from_start(e: &BytesStart<'_>) -> Element {
    let name = e.name().as_ref().to_string();
    let mut attrs = Vec::new();
    for attr in e.attributes().with_checks(false).flatten() {
        let key = attr.key.as_ref().to_string();
        let value = attr
            .normalized_value(XmlVersion::Explicit1_0)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| attr.value.clone().into_owned());
        attrs.push((key, value));
    }
    Element {
        name,
        attrs,
        children: Vec::new(),
    }
}

fn write_node<W: Write>(w: &mut Writer<W>, node: &Node) -> std::io::Result<()> {
    match node {
        Node::Text(raw) => w.write_event(Event::Text(BytesText::from_escaped(raw.as_str()))),
        Node::CData(raw) => w.write_event(Event::CData(BytesCData::new(raw.as_str()))),
        Node::GeneralRef(raw) => w.write_event(Event::GeneralRef(BytesRef::new(raw.as_str()))),
        Node::Element(el) => {
            let mut start = BytesStart::new(el.name.as_str());
            for (k, v) in &el.attrs {
                start.push_attribute((k.as_str(), v.as_str()));
            }
            if el.children.is_empty() {
                w.write_event(Event::Empty(start))
            } else {
                w.write_event(Event::Start(start))?;
                for child in &el.children {
                    write_node(w, child)?;
                }
                w.write_event(Event::End(BytesEnd::new(el.name.as_str())))
            }
        }
    }
}

fn serialize_dom(root: &Element) -> String {
    let mut out: Vec<u8> = b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n".to_vec();
    {
        let mut w = Writer::new(&mut out);
        let _ = write_node(&mut w, &Node::Element(root.clone()));
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// OOXML child-order tables (ECMA-376): property elements must appear in
// schema order or Word may ignore or "repair" the file.

const PPR_ORDER: &[&str] = &[
    "pStyle", "keepNext", "keepLines", "pageBreakBefore", "framePr", "widowControl", "numPr",
    "suppressLineNumbers", "pBdr", "shd", "tabs", "suppressAutoHyphens", "kinsoku", "wordWrap",
    "overflowPunct", "topLinePunct", "autoSpaceDE", "autoSpaceDN", "bidi", "adjustRightInd",
    "snapToGrid", "spacing", "ind", "contextualSpacing", "mirrorIndents", "suppressOverlap", "jc",
    "textDirection", "textAlignment", "textboxTightWrap", "outlineLvl", "divId", "cnfStyle",
    "rPr", "sectPr", "pPrChange",
];
const RPR_ORDER: &[&str] = &[
    "rStyle", "rFonts", "b", "bCs", "i", "iCs", "caps", "smallCaps", "strike", "dstrike",
    "outline", "shadow", "emboss", "imprint", "noProof", "snapToGrid", "vanish", "webHidden",
    "color", "spacing", "w", "kern", "position", "sz", "szCs", "highlight", "u", "effect", "bdr",
    "shd", "fitText", "vertAlign", "rtl", "cs", "em", "lang", "eastAsianLayout", "specVanish",
    "oMath",
];
const SECTPR_ORDER: &[&str] = &[
    "headerReference", "footerReference", "footnotePr", "endnotePr", "type", "pgSz", "pgMar",
    "paperSrc", "pgBorders", "lnNumType", "pgNumType", "cols", "formProt", "vAlign", "noEndnote",
    "titlePg", "textDirection", "bidi", "rtlGutter", "docGrid", "printerSettings", "sectPrChange",
];
const TCPR_ORDER: &[&str] = &[
    "cnfStyle", "tcW", "gridSpan", "hMerge", "vMerge", "tcBorders", "shd", "noWrap", "tcMar",
    "textDirection", "tcFitText", "vAlign", "hideMark", "headers", "cellIns", "cellDel",
    "cellMerge", "tcPrChange",
];
const STYLE_ORDER: &[&str] = &[
    "name", "aliases", "basedOn", "next", "link", "autoRedefine", "hidden", "uiPriority",
    "semiHidden", "unhideWhenUsed", "qFormat", "locked", "personal", "personalCompose",
    "personalReply", "rsid", "pPr", "rPr", "tblPr", "trPr", "tcPr", "tblStylePr",
];

fn rank_of(order: &[&str], local: &str) -> usize {
    order
        .iter()
        .position(|n| *n == local)
        .unwrap_or(order.len())
}

// Inserts `el` into `parent` at its schema position.
fn insert_ordered(parent: &mut Element, el: Element, order: &[&str]) {
    let new_rank = rank_of(order, el.local());
    let pos = parent
        .children
        .iter()
        .position(|n| match n {
            Node::Element(e) => rank_of(order, e.local()) > new_rank,
            _ => false,
        })
        .unwrap_or(parent.children.len());
    parent.children.insert(pos, Node::Element(el));
}

// Returns the child element with this local name, creating it at its schema
// position when absent.
fn get_or_create_ordered<'a>(
    parent: &'a mut Element,
    local: &str,
    order: &[&str],
) -> &'a mut Element {
    let name = format!("{}:{}", prefix_of(&parent.name), local);
    if let Some(pos) = parent
        .children
        .iter()
        .position(|n| matches!(n, Node::Element(e) if e.local() == local))
    {
        return match &mut parent.children[pos] {
            Node::Element(e) => e,
            _ => unreachable!(),
        };
    }
    insert_ordered(parent, Element::new(&name), order);
    match parent
        .children
        .iter_mut()
        .find(|n| matches!(n, Node::Element(e) if e.local() == local))
    {
        Some(Node::Element(e)) => e,
        _ => unreachable!(),
    }
}

// pPr / rPr / tcPr must be the first child of their parent element.
fn ensure_first_child<'a>(parent: &'a mut Element, local: &str) -> &'a mut Element {
    let name = format!("{}:{}", prefix_of(&parent.name), local);
    if !matches!(parent.children.first(), Some(Node::Element(e)) if e.local() == local) {
        parent.children.insert(0, Node::Element(Element::new(&name)));
    }
    match &mut parent.children[0] {
        Node::Element(e) => e,
        _ => unreachable!(),
    }
}

fn for_each_element_mut(el: &mut Element, f: &mut impl FnMut(&mut Element)) {
    f(el);
    for node in &mut el.children {
        if let Node::Element(child) = node {
            for_each_element_mut(child, f);
        }
    }
}

fn find_descendant_mut<'a>(el: &'a mut Element, local: &str) -> Option<&'a mut Element> {
    if el.local() == local {
        return Some(el);
    }
    for node in &mut el.children {
        if let Node::Element(child) = node {
            if let Some(found) = find_descendant_mut(child, local) {
                return Some(found);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// document.xml formatting

fn set_page_margins(sect_pr: &mut Element, twips: i32) {
    let m = twips.to_string();
    let pg_mar = get_or_create_ordered(sect_pr, "pgMar", SECTPR_ORDER);
    pg_mar.set_attr("w:top", m.clone());
    pg_mar.set_attr("w:right", m.clone());
    pg_mar.set_attr("w:bottom", m.clone());
    pg_mar.set_attr("w:left", m.clone());
    for (key, default) in [("w:header", "720"), ("w:footer", "720"), ("w:gutter", "0")] {
        if pg_mar.attr(key).is_none() {
            pg_mar.set_attr(key, default);
        }
    }
}

// Applies the font, size, bold and paragraph properties to one run (w:r).
// Heading/Title paragraphs keep their own sizes (their runs are not resized).
fn format_run(run: &mut Element, style: &DocStyle, in_table: bool, in_header: bool, in_heading: bool) {
    let size = if in_heading {
        None
    } else if in_table {
        style.table_font_size.or(style.font_size)
    } else {
        style.font_size
    };
    let bold = in_header && style.table_header_bold;
    if style.font.is_none() && size.is_none() && !bold {
        return;
    }
    let rpr = ensure_first_child(run, "rPr");
    if let Some(font) = style.font.as_deref() {
        let fonts = get_or_create_ordered(rpr, "rFonts", RPR_ORDER);
        for theme in [
            "w:asciiTheme",
            "w:hAnsiTheme",
            "w:eastAsiaTheme",
            "w:csTheme",
        ] {
            fonts.remove_attr(theme);
        }
        for slot in ["w:ascii", "w:hAnsi", "w:eastAsia", "w:cs"] {
            fonts.set_attr(slot, font);
        }
    }
    if let Some(pt) = size {
        let val = pt_to_half_points(pt).to_string();
        for key in ["sz", "szCs"] {
            let el = get_or_create_ordered(rpr, key, RPR_ORDER);
            el.set_attr("w:val", val.clone());
        }
    }
    if bold {
        for key in ["b", "bCs"] {
            let el = get_or_create_ordered(rpr, key, RPR_ORDER);
            el.remove_attr("w:val");
        }
    }
}

// Runs live inside w:p directly or under wrappers (w:hyperlink, w:ins, ...).
fn format_runs_under(el: &mut Element, style: &DocStyle, in_table: bool, in_header: bool, in_heading: bool) {
    for node in &mut el.children {
        let Node::Element(child) = node else {
            continue;
        };
        match child.local() {
            "pPr" | "rPr" | "tbl" => {}
            "r" => format_run(child, style, in_table, in_header, in_heading),
            _ => format_runs_under(child, style, in_table, in_header, in_heading),
        }
    }
}

// Heading1..Heading6 / Title paragraph styles keep their own run sizes.
fn paragraph_is_heading(p: &Element) -> bool {
    let style_id = p
        .element_children()
        .find(|e| e.local() == "pPr")
        .and_then(|ppr| ppr.element_children().find(|e| e.local() == "pStyle"))
        .and_then(|ps| ps.attr("w:val"))
        .unwrap_or_default();
    style_id == "Title" || style_id.starts_with("Heading")
}

// Body paragraphs get alignment, line spacing and space-after; table-cell
// paragraphs keep their own alignment.
fn format_paragraph(p: &mut Element, style: &DocStyle, in_table: bool) {
    if !in_table && (style.alignment.is_some() || style.line_spacing.is_some() || style.space_after.is_some())
    {
        let ppr = ensure_first_child(p, "pPr");
        if let Some(align) = style.alignment {
            let jc = get_or_create_ordered(ppr, "jc", PPR_ORDER);
            jc.set_attr("w:val", align.ooxml());
        }
        if style.line_spacing.is_some() || style.space_after.is_some() {
            let spacing = get_or_create_ordered(ppr, "spacing", PPR_ORDER);
            if let Some(mult) = style.line_spacing {
                spacing.set_attr("w:line", ((240.0 * mult).round() as i32).to_string());
                spacing.set_attr("w:lineRule", "auto");
            }
            if let Some(after) = style.space_after {
                spacing.remove_attr("w:afterLines");
                spacing.remove_attr("w:afterAutospacing");
                spacing.set_attr("w:after", pt_to_twips(after).to_string());
            }
        }
    }
}

fn format_cell(cell: &mut Element, style: &DocStyle, in_header: bool) {
    if in_header {
        if let Some(fill) = style.table_header_fill.as_deref() {
            let tcpr = ensure_first_child(cell, "tcPr");
            if let Some(old) = tcpr.find_child_mut("shd") {
                old.attrs.clear();
            } else {
                insert_ordered(tcpr, Element::new("w:shd"), TCPR_ORDER);
            }
            let shd = get_or_create_ordered(tcpr, "shd", TCPR_ORDER);
            shd.set_attr("w:val", "clear");
            shd.set_attr("w:color", "auto");
            shd.set_attr("w:fill", fill);
        }
    }
    for node in &mut cell.children {
        let Node::Element(child) = node else {
            continue;
        };
        match child.local() {
            "tcPr" => {}
            "p" => {
                format_paragraph(child, style, true);
                let heading = paragraph_is_heading(child);
                format_runs_under(child, style, true, in_header, heading);
            }
            "tbl" => format_table(child, style),
            _ => format_block(child, style),
        }
    }
}

fn format_table(tbl: &mut Element, style: &DocStyle) {
    let mut row_index = 0usize;
    for node in &mut tbl.children {
        let Node::Element(tr) = node else {
            continue;
        };
        if tr.local() != "tr" {
            continue;
        }
        let in_header = row_index == 0;
        for cell in &mut tr.children {
            if let Node::Element(tc) = cell {
                if tc.local() == "tc" {
                    format_cell(tc, style, in_header);
                }
            }
        }
        row_index += 1;
    }
}

fn format_block(el: &mut Element, style: &DocStyle) {
    match el.local() {
        "tbl" => {
            format_table(el, style);
            return;
        }
        "p" => {
            format_paragraph(el, style, false);
            let heading = paragraph_is_heading(el);
            format_runs_under(el, style, false, false, heading);
            return;
        }
        "sectPr" => {
            if let Some(mm) = style.margins_mm {
                set_page_margins(el, mm_to_twips(mm));
            }
        }
        _ => {}
    }
    for node in &mut el.children {
        if let Node::Element(child) = node {
            format_block(child, style);
        }
    }
}

fn format_document_xml(xml: &str, style: &DocStyle) -> Result<String> {
    let mut root = parse_dom(xml)?;
    format_block(&mut root, style);
    Ok(serialize_dom(&root))
}

// ---------------------------------------------------------------------------
// styles.xml: document defaults and every style get the font family (theme
// font references are dropped so the explicit name wins); the Normal style
// also gets the body size.

fn apply_rpr_font_size(rpr: &mut Element, font: Option<&str>, size: Option<f32>) {
    if let Some(font) = font {
        let fonts = get_or_create_ordered(rpr, "rFonts", RPR_ORDER);
        for theme in [
            "w:asciiTheme",
            "w:hAnsiTheme",
            "w:eastAsiaTheme",
            "w:csTheme",
        ] {
            fonts.remove_attr(theme);
        }
        for slot in ["w:ascii", "w:hAnsi", "w:eastAsia", "w:cs"] {
            fonts.set_attr(slot, font);
        }
    }
    if let Some(pt) = size {
        let val = pt_to_half_points(pt).to_string();
        for key in ["sz", "szCs"] {
            let el = get_or_create_ordered(rpr, key, RPR_ORDER);
            el.set_attr("w:val", val.clone());
        }
    }
}

fn format_styles_xml(xml: &str, style: &DocStyle) -> Result<String> {
    if style.font.is_none() && style.font_size.is_none() {
        return Ok(xml.to_string());
    }
    let mut root = parse_dom(xml)?;
    if let Some(dd) = find_descendant_mut(&mut root, "docDefaults") {
        // docDefaults children: rPrDefault, pPrDefault (in that order).
        let rpr_default = get_or_create_ordered(dd, "rPrDefault", &["rPrDefault", "pPrDefault"]);
        let rpr_name = format!("{}:rPr", prefix_of(&rpr_default.name));
        if !matches!(rpr_default.children.first(), Some(Node::Element(e)) if e.local() == "rPr") {
            rpr_default.children.insert(0, Node::Element(Element::new(&rpr_name)));
        }
        if let Some(Node::Element(rpr)) = rpr_default.children.first_mut() {
            apply_rpr_font_size(rpr, style.font.as_deref(), style.font_size);
        }
    }
    for_each_element_mut(&mut root, &mut |el| {
        if el.local() != "style" {
            return;
        }
        let is_normal = el
            .attr("w:styleId")
            .map(|id| id == "Normal" || id == "a")
            .unwrap_or(false);
        let name = format!("{}:rPr", prefix_of(&el.name));
        let pos = el
            .children
            .iter()
            .position(|n| matches!(n, Node::Element(e) if e.local() == "rPr"));
        let rpr = match pos {
            Some(i) => match &mut el.children[i] {
                Node::Element(e) => e,
                _ => unreachable!(),
            },
            None => {
                insert_ordered(el, Element::new(&name), STYLE_ORDER);
                match el
                    .children
                    .iter_mut()
                    .find(|n| matches!(n, Node::Element(e) if e.local() == "rPr"))
                {
                    Some(Node::Element(e)) => e,
                    _ => unreachable!(),
                }
            }
        };
        apply_rpr_font_size(
            rpr,
            style.font.as_deref(),
            if is_normal { style.font_size } else { None },
        );
    });
    Ok(serialize_dom(&root))
}

// ---------------------------------------------------------------------------
// Package rewrite

fn zip_err(e: zip::result::ZipError) -> AppError {
    AppError::Invalid(format!("docx package error: {e}"))
}

fn format_docx_bytes(original: &[u8], style: &DocStyle) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(original.to_vec()))
        .map_err(|e| AppError::Invalid(format!("not a valid .docx (zip): {e}")))?;
    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(zip_err)?;
        let name = file.name().to_string();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        entries.push((name, bytes));
    }
    let mut edits: HashMap<String, Vec<u8>> = HashMap::new();
    for (name, bytes) in &entries {
        let changed = match name.as_str() {
            "word/document.xml" => {
                let xml = std::str::from_utf8(bytes)
                    .map_err(|_| AppError::Invalid("word/document.xml is not valid UTF-8".into()))?;
                Some(format_document_xml(xml, style)?)
            }
            "word/styles.xml" => {
                let xml = std::str::from_utf8(bytes)
                    .map_err(|_| AppError::Invalid("word/styles.xml is not valid UTF-8".into()))?;
                Some(format_styles_xml(xml, style)?)
            }
            _ => None,
        };
        if let Some(xml) = changed {
            edits.insert(name.clone(), xml.into_bytes());
        }
    }
    if !edits.contains_key("word/document.xml") {
        return Err(AppError::Invalid(
            "docx has no word/document.xml (not a Word document?)".into(),
        ));
    }
    let opts = zip::write::FileOptions::<()>::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in &entries {
        writer.start_file(name.as_str(), opts).map_err(zip_err)?;
        let data = edits
            .get(name.as_str())
            .map(|v| v.as_slice())
            .unwrap_or(bytes.as_slice());
        writer.write_all(data)?;
    }
    let cursor = writer.finish().map_err(zip_err)?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::doc_tools::CreateDocumentTool;
    use crate::agent::tool::Tool;
    use crate::onboarding::temp_test_dir;
    use serde_json::json;
    use std::fs;

    const MD: &str = "# Заголовок\n\nПервый абзац текста.\n\n- пункт один\n- пункт два\n\n| Товар | Цена |\n| --- | --- |\n| Альфа | 100 |\n| Бета | 200 |\n";

    fn make_docx(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let wd = dir.to_path_buf();
        let ctx = ToolCtx {
            working_dir: Some(wd.clone()),
            ..Default::default()
        };
        let path = dir.join("Harness").join(name);
        let r = CreateDocumentTool::harness()
            .execute(
                &json!({ "path": path.display().to_string(), "format": "docx", "markdown": MD }),
                &ctx,
            )
            .unwrap();
        assert!(r.ok, "{:?}", r.error);
        path
    }

    fn read_zip_text(path: &std::path::Path, entry: &str) -> String {
        let bytes = fs::read(path).unwrap();
        let mut ar = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut f = ar.by_name(entry).unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn format_docx_applies_font_size_alignment_margins_and_header_fill_without_touching_text() {
        let wd = temp_test_dir("fmt-docx");
        fs::create_dir_all(wd.join("Harness")).unwrap();
        let path = make_docx(&wd, "act.docx");
        let before = crate::extract::extract_text(&path, 100_000).unwrap();

        let ctx = ToolCtx {
            working_dir: Some(wd.clone()),
            ..Default::default()
        };
        let r = FormatDocxTool::harness()
            .execute(
                &json!({
                    "path": path.display().to_string(),
                    "font": "Arial",
                    "font_size": 12,
                    "table_font_size": 11,
                    "alignment": "justify",
                    "line_spacing": 1.15,
                    "space_after": 8,
                    "margins_mm": 20,
                    "table_header_fill": "D9D9D9",
                    "table_header_bold": true
                }),
                &ctx,
            )
            .unwrap();
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.data.unwrap()["formatted"], true);

        let doc = read_zip_text(&path, "word/document.xml");
        // Font family on runs, theme refs gone.
        assert!(doc.contains("w:ascii=\"Arial\""), "{doc}");
        assert!(doc.contains("w:hAnsi=\"Arial\""));
        // Body size 12pt = 24 half-points, table 11pt = 22.
        assert!(doc.contains("w:sz w:val=\"24\""));
        assert!(doc.contains("w:sz w:val=\"22\""));
        // Alignment + spacing on body paragraphs.
        assert!(doc.contains("w:jc w:val=\"both\""));
        assert!(doc.contains("w:line=\"276\""), "{doc}");
        assert!(doc.contains("w:lineRule=\"auto\""));
        assert!(doc.contains("w:after=\"160\""));
        // Page margins 20 mm = 1134 twips.
        assert!(doc.contains("w:pgMar"), "{doc}");
        assert!(doc.contains("w:top=\"1134\""));
        // Table header shading + bold, only for the first row.
        assert!(doc.contains("w:fill=\"D9D9D9\""), "{doc}");
        assert_eq!(doc.matches("w:fill=\"D9D9D9\"").count(), 2, "two header cells");
        assert!(doc.contains("<w:b />") || doc.contains("<w:b/>"), "{doc}");
        // Styles get the same font and Normal size.
        let styles = read_zip_text(&path, "word/styles.xml");
        assert!(styles.contains("Arial"), "{styles}");
        assert!(styles.contains("w:sz w:val=\"24\""), "{styles}");
        // Text is untouched.
        let after = crate::extract::extract_text(&path, 100_000).unwrap();
        assert_eq!(before, after);
        fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn format_docx_tool_rejects_bad_input() {
        let wd = temp_test_dir("fmt-docx-bad");
        fs::create_dir_all(wd.join("Harness")).unwrap();
        let ctx = ToolCtx {
            working_dir: Some(wd.clone()),
            ..Default::default()
        };
        let tool = FormatDocxTool::harness();
        let not_docx = wd.join("note.md");
        fs::write(&not_docx, "x").unwrap();
        let r = tool
            .execute(&json!({ "path": not_docx.display().to_string(), "font": "Arial" }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");

        let missing = wd.join("Harness/ghost.docx");
        let r = tool
            .execute(&json!({ "path": missing.display().to_string(), "font": "Arial" }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "not_found");

        let path = make_docx(&wd, "act.docx");
        // No formatting option at all.
        let r = tool
            .execute(&json!({ "path": path.display().to_string() }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");
        // Out-of-range / malformed style values.
        let r = tool
            .execute(&json!({ "path": path.display().to_string(), "font_size": 500 }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");
        let r = tool
            .execute(&json!({ "path": path.display().to_string(), "table_header_fill": "red" }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");
        // Outside Harness/ and Projects/ asks for confirmation.
        let outside = wd.join("outside.docx");
        fs::copy(&path, &outside).unwrap();
        assert!(tool
            .danger_reason(&json!({ "path": outside.display().to_string() }), &ctx)
            .is_some());
        assert!(tool
            .danger_reason(&json!({ "path": path.display().to_string() }), &ctx)
            .is_none());
        fs::remove_dir_all(&wd).unwrap();
    }
}
