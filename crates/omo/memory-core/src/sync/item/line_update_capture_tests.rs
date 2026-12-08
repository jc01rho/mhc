use super::capture_tests::{capture, current, fire, sync};
use super::*;

#[test]
fn concurrent_body_replacements_keep_both_lines_whole() -> Result<(), ItemError> {
    let a = create_item_doc(1)?;
    let b = create_item_doc(2)?;
    current(&a, "top\nold line\nkeep\n")?;
    sync(&a, &b)?;

    current(&a, "top\nversion A\nkeep\n")?;
    current(&b, "top\nversion B\nkeep\n")?;
    sync(&a, &b)?;

    let merged = render_item(&a)?.expect("live");
    assert_eq!(render_item(&b)?.as_deref(), Some(merged.as_str()));
    assert!(
        merged == "top\nversion A\nversion B\nkeep\n"
            || merged == "top\nversion B\nversion A\nkeep\n",
        "{merged:?}"
    );
    Ok(())
}

#[test]
fn old_device_insert_stays_on_the_replaced_line() -> Result<(), ItemError> {
    let a = create_item_doc(1)?;
    let b = create_item_doc(2)?;
    current(&a, "start\nold word\nend\n")?;
    sync(&a, &b)?;

    current(&a, "start\nnew version\nend\n")?;
    b.get_text("body").insert(9, "insert ").map_err(crdt)?;
    b.commit();
    sync(&a, &b)?;

    assert_eq!(
        render_item(&a)?.as_deref(),
        Some("start\ninsert new version\nend\n")
    );
    assert_eq!(render_item(&a)?, render_item(&b)?);
    Ok(())
}

#[test]
fn distant_body_edits_do_not_move_a_concurrent_middle_edit() -> Result<(), ItemError> {
    let middle = (0..2_100)
        .map(|index| format!("note {index}\n"))
        .collect::<Vec<_>>()
        .concat();
    let base = format!("head\n{middle}tail\n");
    let a_text = format!("HEAD\n{middle}TAIL\n");
    let edited_middle = middle.replace("note 1000\n", "middle edited by B\n");
    let b_text = format!("head\n{edited_middle}tail\n");
    let expected = format!("HEAD\n{edited_middle}TAIL\n");
    let a = create_item_doc(1)?;
    let b = create_item_doc(2)?;
    current(&a, &base)?;
    sync(&a, &b)?;

    current(&a, &a_text)?;
    current(&b, &b_text)?;
    sync(&a, &b)?;

    assert_eq!(render_item(&a)?.as_deref(), Some(expected.as_str()));
    assert_eq!(render_item(&a)?, render_item(&b)?);
    Ok(())
}

#[test]
fn unterminated_concurrent_edits_do_not_revive_the_last_line() -> Result<(), ItemError> {
    let a = create_item_doc(1)?;
    let b = create_item_doc(2)?;
    current(&a, "x\nlast")?;
    sync(&a, &b)?;

    current(&a, "x\nA-last")?;
    current(&b, "x\nlast\nnew")?;
    sync(&a, &b)?;

    let merged = render_item(&a)?.expect("live");
    assert_eq!(render_item(&b)?.as_deref(), Some(merged.as_str()));
    let lines: Vec<_> = merged.split('\n').collect();
    assert!(lines.contains(&"A-last"));
    assert!(lines.contains(&"new"));
    assert!(!lines.contains(&"A-lastlast"));
    Ok(())
}

#[test]
fn three_way_body_merge_keeps_both_replacements_whole() -> Result<(), ItemError> {
    let merged = three_way::merge_text(
        "the meeting moved to Monday\nkeep me\n",
        "the meeting moved to Tuesday\nkeep me\n",
        "the meeting moved to Thursday\nkeep me\n",
    )?;
    let mut lines: Vec<_> = merged.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "keep me",
            "the meeting moved to Thursday",
            "the meeting moved to Tuesday"
        ]
    );
    Ok(())
}

#[test]
fn transplanted_body_replacement_remains_whole_against_a_concurrent_edit() -> Result<(), ItemError>
{
    let a = create_item_doc(1)?;
    let b = create_item_doc(2)?;
    current(&a, "the meeting moved to Monday\nkeep me\n")?;
    sync(&a, &b)?;
    let merged = a.fork();
    merged.set_peer_id(3).map_err(crdt)?;
    current(&merged, "the meeting moved to Tuesday\nkeep me\n")?;

    transplant::transplant_content(&a, &merged)?;
    a.commit();
    current(&b, "the meeting moved to Thursday\nkeep me\n")?;
    sync(&a, &b)?;

    let rendered = render_item(&a)?.expect("live");
    assert_eq!(render_item(&b)?.as_deref(), Some(rendered.as_str()));
    let mut lines: Vec<_> = rendered.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "keep me",
            "the meeting moved to Thursday",
            "the meeting moved to Tuesday"
        ]
    );
    Ok(())
}

#[test]
fn stale_capture_rebases_both_whole_line_edits() -> Result<(), ItemError> {
    let seed = "alpha beta gamma\nkeep me\n";
    let a = create_item_doc(1)?;
    let b = create_item_doc(2)?;
    current(&a, seed)?;
    sync(&a, &b)?;
    let old_frontier = item_frontier(&b);
    current(&a, "alpha FIRST beta gamma\nkeep me\n")?;
    sync(&a, &b)?;

    capture(&b, seed, &old_frontier, "alpha beta gamma LAST\nkeep me\n")?;
    sync(&a, &b)?;

    let rendered = render_item(&a)?.expect("live");
    assert_eq!(render_item(&b)?.as_deref(), Some(rendered.as_str()));
    let mut lines: Vec<_> = rendered.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        ["alpha FIRST beta gamma", "alpha beta gamma LAST", "keep me"]
    );
    Ok(())
}

#[test]
fn drifted_replay_keeps_both_whole_lines_in_either_delivery_order()
-> Result<(), Box<dyn std::error::Error>> {
    const HEADER: &str = "---\ndescription: same-line\n---\n";
    let seed = format!("{HEADER}the meeting moved to Monday\nkeep me\n");
    let first_edit = format!("{seed}<X>\n");
    let a_edit = format!("{HEADER}the meeting moved to Tuesday\nkeep me\n");
    let b_edit = format!("{HEADER}the meeting moved to Thursday\nkeep me\n<X>\n");
    for synced_first in [true, false] {
        let dir = tempfile::tempdir()?;
        let device_a = ItemDevice {
            peer: 1,
            state_dir: dir.path().join("a"),
        };
        let device_b = ItemDevice {
            peer: 2,
            state_dir: dir.path().join("b"),
        };
        let a = create_device_item_doc(&device_a)?;
        let b = create_device_item_doc(&device_b)?;
        fire(&device_a, &a, "", &vec![], &seed)?;
        sync(&a, &b)?;
        let at_b = item_frontier(&b);
        fire(&device_b, &b, &seed, &at_b, &first_edit)?;
        fire(&device_a, &a, &seed, &item_frontier(&a), &a_edit)?;
        if synced_first {
            sync(&a, &b)?;
        }

        fire(&device_b, &b, &seed, &at_b, &b_edit)?;
        sync(&a, &b)?;

        let rendered = render_item(&a)?.expect("live");
        assert_eq!(render_item(&b)?.as_deref(), Some(rendered.as_str()));
        let body = rendered.strip_prefix(HEADER).expect("frontmatter");
        let mut lines: Vec<_> = body.lines().collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            [
                "<X>",
                "keep me",
                "the meeting moved to Thursday",
                "the meeting moved to Tuesday"
            ],
            "synced_first={synced_first}"
        );
    }
    Ok(())
}
