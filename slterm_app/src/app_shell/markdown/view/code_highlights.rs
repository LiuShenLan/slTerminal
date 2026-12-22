//! 围栏代码块高亮任务收集：顶层与嵌套列表/引用共用块内序号作为键。

use std::collections::HashMap;
use std::ops::Range;

use slterm_document::{
    LanguageId, MarkdownBlockKind, MarkdownCodeBlock, MarkdownDocument, MarkdownNestedBlock,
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
}

pub(super) fn collect(document: &MarkdownDocument) -> Vec<CodeHighlightRequest> {
    let mut collector = Collector::new();
    for (index, block) in document.blocks().iter().enumerate() {
        if collector.stopped {
            break;
        }
        match block.kind() {
            MarkdownBlockKind::Code(code) => collector.push(index, 0, code),
            _ => {
                let Some(structure) = block.structure() else {
                    continue;
                };
                let mut next_local = 0usize;
                for nested in structure.nested_blocks() {
                    if collector.stopped {
                        break;
                    }
                    if let MarkdownNestedBlock::Code(code) = nested {
                        let local = next_local;
                        next_local += 1;
                        collector.push(index, local, code);
                    }
                }
            }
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

  ```js
  parent_code();
  ```

  - nested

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
                ((2, 0), LanguageId::JavaScript),
                ((2, 1), LanguageId::Python),
            ]
        );
    }
}
