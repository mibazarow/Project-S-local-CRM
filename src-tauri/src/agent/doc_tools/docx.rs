// DOCX writer (docx-rs): renders the Markdown blocks into an OOXML package.
// Optional DocStyle applies a uniform font family, body/table size,
// alignment, line spacing and page margins; the table header row can get a
// shading fill and bold text. Without style options the output is unchanged.
use super::markdown::Block;
use super::style::{pt_to_half_points, DocAlign, DocStyle};
use crate::error::{AppError, Result};
use docx_rs::{
    AlignmentType, Docx, LineSpacing, LineSpacingType, PageMargin, Paragraph, Run, RunFonts,
    Section, Shading, Table, TableCell, TableRow,
};
use std::cell::RefCell;
use std::io::{Seek, SeekFrom, Write};
use std::rc::Rc;

// docx-rs pack() consumes the writer, so keep the buffer behind a shared
// handle to read the finished ZIP bytes back out.
#[derive(Clone, Default)]
struct SharedCursor(Rc<RefCell<std::io::Cursor<Vec<u8>>>>);

impl Write for SharedCursor {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.borrow_mut().flush()
    }
}

impl Seek for SharedCursor {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0.borrow_mut().seek(pos)
    }
}

fn heading_size_halfpoints(level: usize) -> usize {
    match level {
        1 => 32,
        2 => 28,
        3 => 26,
        _ => 24,
    }
}

fn fonts_for(font: &str) -> RunFonts {
    RunFonts::new()
        .ascii(font)
        .hi_ansi(font)
        .east_asia(font)
        .cs(font)
}

fn docx_alignment(align: DocAlign) -> AlignmentType {
    match align {
        DocAlign::Left => AlignmentType::Left,
        DocAlign::Center => AlignmentType::Center,
        DocAlign::Right => AlignmentType::Right,
        DocAlign::Justify => AlignmentType::Both,
    }
}

// Run with the document font/size applied when the style asks for one.
fn styled_run(text: impl Into<String>, style: &DocStyle, half_points: usize) -> Run {
    let mut run = Run::new().add_text(text).size(half_points);
    if let Some(font) = style.font.as_deref() {
        run = run.fonts(fonts_for(font));
    }
    run
}

// Body-paragraph properties shared by paragraphs, lists and code lines.
fn body_paragraph(mut p: Paragraph, style: &DocStyle) -> Paragraph {
    if let Some(align) = style.alignment {
        p = p.align(docx_alignment(align));
    }
    if style.line_spacing.is_some() || style.space_after.is_some() {
        let mut spacing = LineSpacing::new();
        if let Some(mult) = style.line_spacing {
            spacing = spacing
                .line((240.0 * mult).round() as i32)
                .line_rule(LineSpacingType::Auto);
        }
        if let Some(after) = style.space_after {
            spacing = spacing.after(super::style::pt_to_twips(after));
        }
        p = p.line_spacing(spacing);
    }
    p
}

pub(super) fn build_docx(title: Option<&str>, blocks: &[Block], style: &DocStyle) -> Result<Vec<u8>> {
    let margin = style
        .margins_mm
        .map(super::style::mm_to_twips)
        .unwrap_or(1134);
    let mut section = Section::new().page_margin(
        PageMargin::new()
            .top(margin)
            .left(margin)
            .bottom(margin)
            .right(margin),
    );
    let body_size = style.font_size.map(pt_to_half_points).unwrap_or(22);
    let table_size = style
        .table_font_size
        .or(style.font_size)
        .map(pt_to_half_points)
        .unwrap_or(20);
    if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
        section = section.add_paragraph(
            Paragraph::new()
                .add_run(styled_run(t, style, 48).bold())
                .style("Title"),
        );
    }
    for block in blocks {
        match block {
            Block::Heading(level, text) => {
                section = section.add_paragraph(
                    Paragraph::new()
                        .add_run(
                            styled_run(text, style, heading_size_halfpoints(*level)).bold(),
                        )
                        .style(&format!("Heading{level}")),
                );
            }
            Block::Paragraph(text) => {
                let p = body_paragraph(
                    Paragraph::new().add_run(styled_run(text, style, body_size)),
                    style,
                );
                section = section.add_paragraph(p);
            }
            Block::Bullets(items) => {
                for item in items {
                    let p = body_paragraph(
                        Paragraph::new()
                            .add_run(styled_run(format!("• {item}"), style, body_size))
                            .indent(Some(420), None, None, None),
                        style,
                    );
                    section = section.add_paragraph(p);
                }
            }
            Block::Numbered(items) => {
                for (i, item) in items.iter().enumerate() {
                    let p = body_paragraph(
                        Paragraph::new()
                            .add_run(styled_run(
                                format!("{}. {item}", i + 1),
                                style,
                                body_size,
                            ))
                            .indent(Some(420), None, None, None),
                        style,
                    );
                    section = section.add_paragraph(p);
                }
            }
            Block::Code(lines) => {
                for line in lines {
                    let text = if line.is_empty() { " " } else { line };
                    let run = Run::new().add_text(text).size(20).fonts(
                        RunFonts::new()
                            .ascii("Courier New")
                            .hi_ansi("Courier New"),
                    );
                    let p = body_paragraph(
                        Paragraph::new()
                            .add_run(run)
                            .indent(Some(420), None, None, None),
                        style,
                    );
                    section = section.add_paragraph(p);
                }
            }
            Block::Table(rows) => {
                let rows: Vec<TableRow> = rows
                    .iter()
                    .enumerate()
                    .map(|(ri, cells)| {
                        let header = ri == 0;
                        TableRow::new(
                            cells
                                .iter()
                                .map(|c| {
                                    let mut run = styled_run(c, style, table_size);
                                    if header && style.table_header_bold {
                                        run = run.bold();
                                    }
                                    let mut cell = TableCell::new()
                                        .add_paragraph(Paragraph::new().add_run(run));
                                    if header {
                                        if let Some(fill) = style.table_header_fill.as_deref() {
                                            cell = cell.shading(Shading::new().fill(fill));
                                        }
                                    }
                                    cell
                                })
                                .collect(),
                        )
                    })
                    .collect();
                section = section.add_table(Table::new(rows));
            }
        }
    }
    let sink = SharedCursor::default();
    let mut docx = Docx::new();
    if let Some(font) = style.font.as_deref() {
        docx = docx.default_fonts(fonts_for(font));
    }
    docx.add_section(section)
        .pack(sink.clone())
        .map_err(|e| AppError::Invalid(format!("docx write failed: {e}")))?;
    let bytes = sink.0.borrow().get_ref().clone();
    Ok(bytes)
}
