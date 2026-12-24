mod capped;
mod diff;
mod images;
mod markdown;
mod syntax;
mod tool_output;

pub use capped::{MAX_RENDERED_LINES, split_lines};
pub use diff::{
    Diff, DiffLine, DiffRow, LineKind, TOO_LARGE_TO_SHOW, change_count, changed_lines, diff_lines,
    line_origins, lines_not_shown, plain_lines, unchanged_lines,
};
pub use images::{ImageSize, accepted_image_types, image_media_type, image_mime_type, image_url};
pub use markdown::{
    Block, FileRef, Inline, LineRef, blocks_plain_text, is_web_url, line_refs, parse_markdown,
    parse_markdown_file, plain_text,
};
pub use syntax::{Language, highlight_capped};
pub use tool_output::{Found, OutputPart, SearchTool, found, output_parts, read_lines};
