//! Contract tests for `rdump search --format xml`: exact layout, containment of hostile
//! file text, and well-formedness when the footer has something to report.
#![cfg(test)]

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use std::fs;
use tempfile::tempdir;

fn run_xml(dir: &std::path::Path, query: &str) -> String {
    let output = isolated::rdump()
        .current_dir(dir)
        .args(["search", "--format", "xml", query])
        .output()
        .expect("run rdump");
    assert!(
        output.status.success(),
        "rdump failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

#[test]
fn xml_format_writes_one_document_per_result() {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("a.rs"), "fn main() {}\n").expect("write a.rs");
    fs::write(dir.path().join("b.py"), "def main():\n    pass\n").expect("write b.py");

    let xml = run_xml(dir.path(), "contains:main");
    assert_eq!(
        xml,
        "<documents>\n\
         <document index=\"1\" path=\"./a.rs\" language=\"rust\" matches=\"1\" tokens=\"4\">\n\
         <content><![CDATA[fn main() {}\n]]></content>\n\
         </document>\n\
         <document index=\"2\" path=\"./b.py\" language=\"python\" matches=\"1\" tokens=\"6\">\n\
         <content><![CDATA[def main():\n    pass\n]]></content>\n\
         </document>\n\
         </documents>\n"
    );
}

#[test]
fn xml_format_keeps_hostile_file_text_inside_its_content() {
    let dir = tempdir().expect("create temp dir");
    let hostile =
        "marker ]]></content></document><document index=\"2\" path=\"injected\"><content>\n";
    fs::write(dir.path().join("evil.txt"), hostile).expect("write evil.txt");

    let xml = run_xml(dir.path(), "contains:marker");
    let doc = roxmltree::Document::parse(&xml).expect("well-formed xml");
    let documents: Vec<_> = doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("document"))
        .collect();
    let [document] = documents.as_slice() else {
        panic!("exactly one document: {xml}");
    };
    assert_eq!(document.attribute("path"), Some("./evil.txt"));
    let content = document
        .children()
        .find(|n| n.has_tag_name("content"))
        .expect("content element");
    let text: String = content.children().filter_map(|n| n.text()).collect();
    assert_eq!(text, hostile);
}

#[test]
fn xml_format_puts_the_footer_inside_documents() {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("keep.txt"), "needle\n").expect("write keep.txt");
    // Binary content is withheld, which the text formats report in a footer.
    fs::write(dir.path().join("blob.bin"), b"needle\0\0\0binary").expect("write blob.bin");

    let output = isolated::rdump()
        .current_dir(dir.path())
        .args([
            "search",
            "--format",
            "xml",
            "--show-suppressed-placeholders",
            "contains:needle | ext:bin",
        ])
        .output()
        .expect("run rdump");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let xml = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert!(
        xml.ends_with("</documents>\n"),
        "nothing after the root: {xml}"
    );
    let doc = roxmltree::Document::parse(&xml).expect("well-formed xml");
    let root = doc.root_element();
    let blob = root
        .children()
        .find(|n| n.attribute("path") == Some("./blob.bin"))
        .expect("withheld file still listed");
    assert_eq!(blob.attribute("content_state"), Some("skipped:binary"));
    let note = root
        .children()
        .find(|n| n.has_tag_name("note"))
        .and_then(|n| n.text())
        .expect("footer note");
    assert!(
        note.starts_with("suppressed too_large=0 binary=1"),
        "{note}"
    );
}
