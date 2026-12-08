use std::fs::{self, OpenOptions};
use std::io::Write;

use device_service_core::application_topic::{
    application_topic_inbox_path, is_application_topic, read_application_topic_inbox,
};
use serde_json::json;

#[test]
fn topic_names_follow_the_service_rule() {
    for topic in ["chat", "a.b_c-1", "9lives", &"x".repeat(64)] {
        assert!(is_application_topic(topic), "{topic}");
    }
    for topic in [
        "",
        ".hidden",
        "-dash",
        "../escape",
        "a/b",
        "a\\b",
        "sp ace",
        &"x".repeat(65),
    ] {
        assert!(!is_application_topic(topic), "{topic}");
    }
}

#[test]
fn inbox_reads_only_complete_lines_and_resumes_by_byte_offset() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = application_topic_inbox_path(dir.path(), "chat");
    fs::create_dir_all(path.parent().expect("parent")).expect("create inbox");
    let empty = read_application_topic_inbox(&path, 0).expect("missing inbox");
    assert!(empty.messages.is_empty());
    assert_eq!(empty.next_offset, 0);

    let complete = concat!(
        "{\"seq\":1,\"topic\":\"chat\",\"atMs\":1,\"principal\":null,\"body\":\"한글\"}\n",
        "not json\n",
        "{\"seq\":\"2\"}\n",
        "{\"seq\":2.0,\"topic\":\"chat\",\"atMs\":2,\"principal\":{},\"body\":2}\r\n",
    );
    fs::write(&path, format!("{complete}{{\"seq\":3")).expect("write inbox");
    let first = read_application_topic_inbox(&path, 0).expect("read inbox");
    assert_eq!(
        first
            .messages
            .iter()
            .map(|message| message.seq)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(first.messages[0].body, json!("한글"));
    assert_eq!(first.malformed.len(), 2);
    assert_eq!(
        first.next_offset,
        u64::try_from(complete.len()).expect("length")
    );

    let mut file = OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open inbox");
    writeln!(
        file,
        ",\"topic\":\"chat\",\"atMs\":3,\"principal\":null,\"body\":3}}"
    )
    .expect("finish line");
    drop(file);
    let second = read_application_topic_inbox(&path, first.next_offset).expect("resume inbox");
    assert_eq!(second.messages.len(), 1);
    assert_eq!(second.messages[0].seq, 3);
    assert_eq!(second.messages[0].body, json!(3));
}
