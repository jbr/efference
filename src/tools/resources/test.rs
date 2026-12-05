use crate::config::guide::{lookup, path};
use crate::record::log::{RawResult, ToolCall};
use crate::tools::{Toolbox, bash::Outcome};
use serde_json::json;
use std::future::pending;

/// A toolbox with the file tools over `dir`, and no host.
fn toolbox(dir: &tempfile::TempDir) -> Toolbox {
    Toolbox::bash_and_mcps(dir.path().to_path_buf(), None).unwrap()
}

async fn read(toolbox: &Toolbox, paths: serde_json::Value) -> RawResult {
    let call = ToolCall::new("read", "resource-test", json!({ "paths": paths }));
    let outcome = toolbox
        .run(
            &call,
            pending(),
            crate::platform::children::unowned_spawn,
            |_| {},
            |_| {},
        )
        .await;
    match outcome {
        Outcome::Done(result) => result,
        Outcome::Detached(_) => panic!("a read does not detach"),
    }
}

#[tokio::test]
async fn a_read_of_a_document_is_served_from_the_binary() {
    let dir = crate::platform::testing::temp_dir("resources");
    let toolbox = toolbox(&dir);
    let body = lookup(&path("config-format")).unwrap().body;
    let result = read(&toolbox, json!([path("config-format")])).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains(body), "{}", result.content);
    // The frame has the resource path as the request wrote it, and the body's size.
    assert!(
        result.content.contains(&format!(
            " BEGIN {}, BYTES: {} ",
            path("config-format"),
            body.len()
        )),
        "{}",
        result.content
    );

    // Several at once are answered in the order asked.
    let both = read(&toolbox, json!([path("editing"), path("new-project")])).await;
    let editing = both.content.find(lookup(&path("editing")).unwrap().body);
    let new_project = both
        .content
        .find(lookup(&path("new-project")).unwrap().body);
    assert!(
        editing.is_some() && editing < new_project,
        "{}",
        both.content
    );
}

/// A resource takes the same `:range` suffix a file does.
#[tokio::test]
async fn a_document_is_read_by_line_range() {
    let dir = crate::platform::testing::temp_dir("resources");
    let body = lookup(&path("config-format")).unwrap().body;
    let second = body.lines().nth(1).unwrap();
    let spec = format!("{}:2-2", path("config-format"));
    let result = read(&toolbox(&dir), json!([spec])).await;
    assert!(
        result.content.contains(", LINES: 2-2 "),
        "{}",
        result.content
    );
    assert!(
        result.content.contains(&format!("\n2\t{second}\n")),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn an_unknown_slug_lists_the_documents() {
    let dir = crate::platform::testing::temp_dir("resources");
    let toolbox = toolbox(&dir);
    for spec in [
        "efference://guide/how-to-fly",
        "efference://guide/how-to-fly:3-9",
    ] {
        let result = read(&toolbox, json!([spec])).await;
        assert!(
            result.content.contains(" BEGIN ERROR "),
            "{}",
            result.content
        );
        assert!(
            result
                .content
                .contains("no harness resource at `efference://guide/how-to-fly`"),
            "{}",
            result.content
        );
        assert!(result.content.contains(&path("config-format")));
    }
}

/// Files and resources are answered in one call, each in its own frame, and a
/// failing input is one error frame beside the others.
#[tokio::test]
async fn files_and_resources_share_a_batch() {
    let dir = crate::platform::testing::temp_dir("resources");
    std::fs::write(dir.path().join("local.txt"), "on disk\n").unwrap();
    let result = read(
        &toolbox(&dir),
        json!([
            path("editing"),
            "local.txt",
            "efference://guide/how-to-fly",
            "missing.txt"
        ]),
    )
    .await;
    assert!(!result.is_error, "{}", result.content);
    let begins: Vec<&str> = result
        .content
        .lines()
        .filter(|line| line.contains(" BEGIN "))
        .collect();
    assert_eq!(begins.len(), 4, "{}", result.content);
    assert!(begins[0].contains(&format!(" BEGIN {}, BYTES: ", path("editing"))));
    assert!(begins[1].contains("local.txt, BYTES: 8 "), "{}", begins[1]);
    assert!(begins[2].contains(" BEGIN ERROR efference://guide/how-to-fly "));
    assert!(begins[3].contains(" BEGIN ERROR missing.txt "));
    assert!(result.content.contains("\non disk\n"));
    assert!(
        result
            .content
            .contains(lookup(&path("editing")).unwrap().body)
    );
}

/// The scheme is claimed whole: a resource path that names nothing is answered by
/// the resource backend even when the same string names a file under the working
/// directory.
#[cfg(unix)]
#[tokio::test]
async fn a_resource_path_never_reaches_the_disk() {
    let dir = crate::platform::testing::temp_dir("resources");
    std::fs::create_dir_all(dir.path().join("efference:/guide")).unwrap();
    std::fs::write(dir.path().join("efference:/guide/how-to-fly"), "on disk\n").unwrap();
    let result = read(&toolbox(&dir), json!(["efference://guide/how-to-fly"])).await;
    assert!(!result.content.contains("on disk"), "{}", result.content);
    assert!(
        result.content.contains("no harness resource"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn a_model_read_without_a_host_does_not_fall_through_to_disk() {
    let dir = crate::platform::testing::temp_dir("resources");
    std::fs::write(dir.path().join("local.txt"), "on disk\n").unwrap();
    let result = read(
        &toolbox(&dir),
        json!(["efference://models?q=some-model", "local.txt"]),
    )
    .await;
    assert!(
        result.content.contains("requires a hosted session"),
        "{}",
        result.content
    );
    assert!(result.content.contains("\non disk\n"), "{}", result.content);
}
