//! 围栏代码块高亮任务收集：顶层与嵌套列表/引用共用块内序号作为键。

use std::collections::HashMap;
use std::ops::Range;

use slterm_document::{
    LanguageId, MarkdownBlockKind, MarkdownCodeBlock, MarkdownDocument, MarkdownList,
    MarkdownNestedBlock, MarkdownStructure,
};

use super::{MARKDOWN_CODE_HIGHLIGHT_MAX_BYTES, MARKDOWN_CODE_HIGHLIGHT_TOTAL_BYTES};

pub(super) type CodeHighlightKey = (usize, usize);
pub(super) type CodeHighlights = HashMap<CodeHighlightKey, Vec<(Range<usize>, String)>>;

pub(super) struct CodeHighlightRequest {
    pub(super) key: CodeHighlightKey,
    pub(super) language: LanguageId,
    pub(super) source: String,
}

struct Collector {
    requests: Vec<CodeHighlightRequest>,
    total: usize,
    stopped: bool,
}

impl Collector {
    fn new() -> Self {
        Self {
            requests: Vec::new(),
            total: 0,
            stopped: false,
        }
    }

    fn push(&mut self, block_index: usize, local: usize, code: &MarkdownCodeBlock) {
        if self.stopped || code.language() == LanguageId::PlainText {
            return;
        }
        let bytes = code.source().len();
        if bytes > MARKDOWN_CODE_HIGHLIGHT_MAX_BYTES {
            return;
        }
        if self.total.saturating_add(bytes) > MARKDOWN_CODE_HIGHLIGHT_TOTAL_BYTES {
            self.stopped = true;
            return;
        }
        self.total += bytes;
        self.requests.push(CodeHighlightRequest {
            key: (block_index, local),
            language: code.language(),
            source: code.source().to_owned(),
        });
    }

    fn visit_nested(
        &mut self,
        block_index: usize,
        nested: &MarkdownNestedBlock,
        next_local: &mut usize,
    ) {
        if self.stopped {
            return;
        }
        match nested {
            MarkdownNestedBlock::Code(code) => {
                let local = *next_local;
                *next_local += 1;
                self.push(block_index, local, code);
            }
            MarkdownNestedBlock::Quote(blocks) => {
                self.visit_nested_blocks(block_index, blocks, next_local);
            }
            MarkdownNestedBlock::List(list) => {
                self.visit_list(block_index, list, next_local);
            }
            _ => {}
        }
    }

    fn visit_nested_blocks(
        &mut self,
        block_index: usize,
        blocks: &[MarkdownNestedBlock],
        next_local: &mut usize,
    ) {
        for nested in blocks {
            if self.stopped {
                return;
            }
            self.visit_nested(block_index, nested, next_local);
        }
    }

    fn visit_list(&mut self, block_index: usize, list: &MarkdownList, next_local: &mut usize) {
        for item in list.items() {
            if self.stopped {
                return;
            }
            self.visit_nested_blocks(block_index, item.blocks(), next_local);
            self.visit_item_children(block_index, item.children(), next_local);
        }
    }

    fn visit_item_children(
        &mut self,
        block_index: usize,
        children: &[slterm_document::MarkdownListItem],
        next_local: &mut usize,
    ) {
        for child in children {
            if self.stopped {
                return;
            }
            self.visit_nested_blocks(block_index, child.blocks(), next_local);
            self.visit_item_children(block_index, child.children(), next_local);
        }
    }
}

pub(super) fn collect(document: &MarkdownDocument) -> Vec<CodeHighlightRequest> {
    let mut collector = Collector::new();
    for (index, block) in document.blocks().iter().enumerate() {
        if collector.stopped {
            break;
        }
        let mut next_local = 0usize;
        match block.kind() {
            MarkdownBlockKind::Code(code) => collector.push(index, 0, code),
            _ => match block.structure() {
                Some(MarkdownStructure::List(list)) => {
                    collector.visit_list(index, list, &mut next_local);
                }
                Some(MarkdownStructure::Quote(blocks)) => {
                    collector.visit_nested_blocks(index, blocks, &mut next_local);
                }
                Some(MarkdownStructure::Table(_)) | None => {}
            },
        }
    }
    collector.requests
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_quote_and_list_code_blocks_get_block_local_keys() {
        let source = "```rust
fn top() {}
```

> ```js
> quoted();
> ```

- item

  ```py
  listed()
  ```
";
        let document = MarkdownDocument::parse(source);
        let requests = collect(&document);
        assert_eq!(
            requests
                .iter()
                .map(|request| (request.key, request.language))
                .collect::<Vec<_>>(),
            [
                ((0, 0), LanguageId::Rust),
                ((1, 0), LanguageId::JavaScript),
                ((2, 0), LanguageId::Python),
            ]
        );
    }
}
