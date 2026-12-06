use super::capture_tests::{current, sync};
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
