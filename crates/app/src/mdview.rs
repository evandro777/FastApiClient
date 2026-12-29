//! Adapts shared Markdown blocks to the Slint model consumed by the shared renderer.

use fastapiclient_core::markdown::{self, Kind};
use slint::{ModelRc, SharedString, StyledText, VecModel};

use crate::{TableCell, TableRow, ViewBlock};

const SYNTAX: [(&str, &str); 12] = [
    ("", ""),
    ("#57606a", "#a1a9b3"),
    ("#0550ae", "#79c0ff"),
    ("#0a3069", "#a5d6ff"),
    ("#0a3069", "#a5d6ff"),
    ("#116329", "#7ee787"),
    ("#0550ae", "#79c0ff"),
    ("#0550ae", "#569cd6"),
    ("#8250df", "#d2a8ff"),
    ("#953800", "#ffa657"),
    ("", ""),
    ("", ""),
];

fn styled(source: &str) -> StyledText {
    StyledText::from_markdown(source).unwrap_or_else(|_| StyledText::from_plain_text(source))
}

fn code_text(lang: &str, code: &str) -> (StyledText, StyledText) {
    let tokens = fastapiclient_core::highlight::code(lang, code).unwrap_or_default();
    let styled_theme = |pick: fn((&'static str, &'static str)) -> &'static str| {
        let color = |role: fastapiclient_core::highlight::Role| {
            Some(pick(SYNTAX[role as usize])).filter(|color| !color.is_empty())
        };
        styled(&markdown::code_markup(code, &tokens, color))
    };
    (styled_theme(|colors| colors.0), styled_theme(|colors| colors.1))
}

pub(crate) fn blocks(source: &str) -> Vec<ViewBlock> {
    markdown::blocks(source).into_iter().map(view_block).collect()
}

pub(crate) fn code_block(source: &str, lang: &str) -> Vec<ViewBlock> {
    vec![view_block(markdown::Block {
        kind: Kind::Code,
        text: source.to_owned(),
        url: String::new(),
        light_url: String::new(),
        dark_url: String::new(),
        height: 0,
        lang: lang.to_owned(),
        depth: 0,
        alert: 0,
        joins: false,
        width: 0,
        halign: 0,
        link: String::new(),
        anchor: String::new(),
        html: false,
        rows: vec![],
        align: vec![],
    })]
}

fn view_block(block: markdown::Block) -> ViewBlock {
    let (kind, level) = match block.kind {
        Kind::Text | Kind::Alert => (0, 0),
        Kind::Heading(level) => (1, i32::from(level)),
        Kind::Code => (2, 0),
        Kind::Rule => (3, 0),
        Kind::Image => (4, 0),
        Kind::Raw => (5, 0),
        Kind::List => (6, 0),
        Kind::Table => (7, 0),
        Kind::PageBreak => (8, 0),
    };
    let (text, dark) = match block.kind {
        Kind::Text | Kind::Alert => (styled(&markdown::join_soft_breaks(&block.text)), styled("")),
        Kind::Code => code_text(&block.lang, &block.text),
        _ => (styled(""), styled("")),
    };
    let rich = (kind == 1)
        .then(|| markdown::rich_heading(&block.text))
        .flatten()
        .and_then(|source| StyledText::from_markdown(&source).ok());
    let heading = if kind == 1 {
        markdown::plain(&block.text)
    } else {
        String::new()
    };
    let is_rich = rich.is_some();
    let text = rich.unwrap_or(text);
    let columns = block.align.len();
    let widths = markdown::table_widths(&block.rows);
    let mut rows: Vec<TableRow> = block
        .rows
        .iter()
        .enumerate()
        .map(|(row_index, row)| TableRow {
            cells: ModelRc::new(VecModel::from(
                (0..columns)
                    .map(|column| {
                        let source = row.get(column).map_or("", String::as_str);
                        let display = if row_index == 0 && !source.is_empty() {
                            format!("**{source}**")
                        } else {
                            source.to_owned()
                        };
                        TableCell {
                            text: styled(&display),
                            align: block.align[column] as i32,
                            width: widths[column],
                        }
                    })
                    .collect::<Vec<_>>(),
            )),
            marker: SharedString::new(),
            level: 0,
        })
        .collect();
    if block.kind == Kind::List {
        rows = markdown::list_items(&block.text)
            .into_iter()
            .map(|item| TableRow {
                cells: ModelRc::new(VecModel::from(vec![TableCell {
                    text: styled(&item.text),
                    align: 0,
                    width: 1.0,
                }])),
                marker: item.marker.into(),
                level: item.level as i32,
            })
            .collect();
    }
    let alert = if block.kind == Kind::Alert {
        1
    } else {
        i32::from(block.alert)
    };
    ViewBlock {
        kind,
        level: if block.kind == Kind::Image {
            i32::from(block.width)
        } else {
            level
        },
        joins: block.joins,
        text,
        dark,
        rows: ModelRc::new(VecModel::from(rows)),
        lead: SharedString::new(),
        alert,
        rich: is_rich,
        halign: i32::from(block.halign),
        link: SharedString::new(),
        plain: match block.kind {
            Kind::Text | Kind::Alert | Kind::List => SharedString::new(),
            Kind::Heading(_) => heading.into(),
            _ => block.text.into(),
        },
        image: Default::default(),
        dark_image: Default::default(),
        icon_width: 0,
        icon_height: 0,
        depth: i32::from(block.depth),
    }
}

#[cfg(test)]
mod tests {
    use super::blocks;
    use slint::Model;

    #[test]
    fn image_blocks_show_alt_text_without_a_file_or_link_target() {
        let rendered = blocks("![private](file:///etc/passwd)");
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].kind, 4);
        assert_eq!(rendered[0].plain, "private");
        assert_eq!(rendered[0].link, "");
    }

    #[test]
    fn openapi_markdown_tables_keep_all_columns() {
        let rendered =
            blocks("| Field | Type | Description |\n| --- | --- | --- |\n| id | integer | Stable identifier |");
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].kind, 7);
        let header = rendered[0].rows.row_data(0).unwrap();
        assert_eq!(header.cells.row_count(), 3);
    }
}
