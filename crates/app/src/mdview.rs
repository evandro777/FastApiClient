//! Adapts Markdown to the shared preview without resolving images from API responses.

use fastapiclient_core::markdown::{self, Kind};

use crate::{TableCell, TableRow, ViewBlock};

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

fn view_block(mut block: markdown::Block) -> ViewBlock {
    block.link.clear();
    fast_markdown_slint::view_block!(fastapiclient_core::markdown, block, |_| None)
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
