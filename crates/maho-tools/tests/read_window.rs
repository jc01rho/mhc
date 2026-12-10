use maho_tools::{definition::*, read::*, truncate::*};
use serde_json::json;
use std::sync::Arc;

struct FullTextFolder;

impl ReadFolder for FullTextFolder {
    fn summarize<'a>(&'a self, input: ReadSummaryInput<'a>) -> ToolFuture<'a, Option<String>> {
        Box::pin(async move {
            assert_eq!(input.offset, Some(2));
            assert_eq!(input.limit, Some(1));
            assert!(input.truncated);
            Ok(Some(input.text.to_owned()))
        })
    }
}

#[tokio::test]
async fn custom_folder_can_recover_full_lossy_text_from_truncated_window() {
    // Given invalid UTF-8 outside an oversized requested line and a trailing empty line.
    let dir = tempfile::tempdir().expect("fixture directory");
    let bytes = [
        b"\xff\r\n".as_slice(),
        &vec![b'a'; DEFAULT_MAX_BYTES + 1],
        b"\nend\n",
    ]
    .concat();
    std::fs::write(dir.path().join("fixture"), &bytes).expect("fixture file");
    let tool = create_read_tool_definition(
        dir.path().into(),
        ReadToolOptions {
            folder: Some(Arc::new(FullTextFolder)),
            ..Default::default()
        },
    );
    // When the custom folder chooses to return the original file as its summary.
    let result = (tool.execute)(ToolCall {
        id: "folder",
        params: json!({"path":"fixture","offset":2,"limit":1}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await
    .expect("read tool result");
    // Then the summary supersedes truncation, with no truncation details or notice.
    let [
        ToolContent::Text {
            text,
            audience: None,
        },
    ] = result.content.as_slice()
    else {
        panic!("expected a single visible summary");
    };
    assert_eq!(text.as_str(), String::from_utf8_lossy(&bytes));
    eprintln!(
        "RP2_OWNER {}",
        serde_json::json!({"tag": "folder", "argv": std::env::args().collect::<Vec<_>>(), "exe": std::env::current_exe().expect("current test executable"), "data": {"length":text.len(),"prefix":text.get(..5),"suffix":text.get(text.len()-5..),"aCount":text.bytes().filter(|b| *b == b'a').count(),"detailsAbsent":result.details.is_none()}})
    );
    assert!(result.details.is_none());
}

#[tokio::test]
async fn an_offset_at_the_line_after_a_trailing_newline_is_past_the_end() {
    // Given a one-line file whose newline ends the line rather than starting a second one.
    let dir = tempfile::tempdir().expect("fixture directory");
    std::fs::write(dir.path().join("fixture"), "only\n").expect("fixture file");
    let tool = create_read_tool_definition(dir.path().into(), ReadToolOptions::default());
    // When the offset names that phantom line.
    let result = (tool.execute)(ToolCall {
        id: "past-end",
        params: json!({"path":"fixture","offset":2}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await;
    // Then it is rejected as past the end of a one-line file.
    let Err(error) = result else {
        panic!("an offset past the last line must be rejected");
    };
    let message = error.to_string();
    assert!(
        message.contains("beyond end of file") && message.contains("(1 lines total)"),
        "{message}"
    );
}

#[tokio::test]
async fn a_trailing_newline_does_not_inflate_the_continue_hint() {
    // Given two lines, the last one ended by a newline (not a third empty line).
    let dir = tempfile::tempdir().expect("fixture directory");
    std::fs::write(dir.path().join("fixture"), "a\nb\n").expect("fixture file");
    let tool = create_read_tool_definition(dir.path().into(), ReadToolOptions::default());
    // When only the first line is read.
    let result = (tool.execute)(ToolCall {
        id: "window",
        params: json!({"path":"fixture","offset":1,"limit":1}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await
    .expect("read tool result");
    // Then the hint counts the one remaining line and points at offset 2.
    let hint = result
        .content
        .iter()
        .find_map(|part| match part {
            ToolContent::Text {
                text,
                audience: Some(audience),
            } if audience == "model" => Some(text.clone()),
            _ => None,
        })
        .expect("continue hint");
    assert_eq!(hint, "[1 more lines in file. Use offset=2 to continue.]");
}

#[tokio::test]
async fn reading_the_last_real_line_asks_for_no_more() {
    // Given two lines, the last one ended by a newline.
    let dir = tempfile::tempdir().expect("fixture directory");
    std::fs::write(dir.path().join("fixture"), "a\nb\n").expect("fixture file");
    let tool = create_read_tool_definition(dir.path().into(), ReadToolOptions::default());
    // When the last real line is read at a limit boundary.
    let result = (tool.execute)(ToolCall {
        id: "tail",
        params: json!({"path":"fixture","offset":2,"limit":1}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await
    .expect("read tool result");
    // Then the window covers the end of the file and no continue hint is offered.
    assert!(
        !result.content.iter().any(|part| matches!(
            part,
            ToolContent::Text {
                audience: Some(audience),
                ..
            } if audience == "model"
        )),
        "a hint would point past the last real line: {:?}",
        result.content
    );
}

#[tokio::test]
async fn a_file_at_the_line_cap_ending_with_a_newline_is_not_truncated() {
    // Given exactly the line cap, with every line ended by a newline.
    let dir = tempfile::tempdir().expect("fixture directory");
    let text: String = (1..=2000).map(|line| format!("line{line}\n")).collect();
    std::fs::write(dir.path().join("fixture"), &text).expect("fixture file");
    let tool = create_read_tool_definition(dir.path().into(), ReadToolOptions::default());
    // When it is read whole.
    let result = (tool.execute)(ToolCall {
        id: "cap",
        params: json!({"path":"fixture"}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await
    .expect("read tool result");
    // Then no truncation is reported, so no hint can point at a rejected offset.
    assert!(result.details.is_none(), "{:?}", result.details);
    assert!(
        !result.content.iter().any(|part| matches!(
            part,
            ToolContent::Text {
                audience: Some(audience),
                ..
            } if audience == "model"
        )),
        "unexpected notice: {:?}",
        result.content
    );
}

#[test]
fn truncation_priority_when_partial_tail_reaches_line_cap() {
    // Given one permitted line and bytes that cut inside the final UTF-8 character.
    let options = TruncationOptions {
        max_lines: 1,
        max_bytes: 2,
    };
    // When truncating from the tail, the final LF is a terminator rather than its own line.
    let result = truncate_tail("one\r\n한\n", options);
    // Then the partial line counts even when no whole character fit, and lines take priority.
    assert_eq!(result.truncated_by.as_deref(), Some("lines"));
    assert!(result.last_line_partial);
    assert_eq!(
        (result.total_lines, result.output_lines, result.output_bytes),
        (2, 1, 0)
    );
    eprintln!(
        "RP2_OWNER {}",
        serde_json::json!({"tag": "cap", "argv": std::env::args().collect::<Vec<_>>(), "exe": std::env::current_exe().expect("current test executable"), "data": result})
    );
    assert_eq!(result.content, "");
}
