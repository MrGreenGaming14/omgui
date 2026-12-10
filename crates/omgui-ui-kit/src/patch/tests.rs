use super::*;

#[test]
fn parses_git_diffs_into_rows_with_word_emphasis() {
    let patch = "commit text\ndiff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,3 @@ fn main\n keep\n-let x = 1;\n+let x = 2;\n same\n\\ No newline at end of file\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";
    let files = parse(patch).unwrap();
    let summary: Vec<_> = files.iter().map(|f| (f.path(), f.marker(), f.count(Tag::Insert), f.count(Tag::Delete), f.binary)).collect();
    assert_eq!(summary, [("src/a.rs", "M", 1, 1, false), ("new.txt", "A", 1, 0, false), ("img.png", "M", 0, 0, true)]);
    let a = &files[0];
    assert_eq!((a.lines[2].old, a.lines[3].new, a.lines[2].emph.clone(), a.lines[3].emph.clone()), (Some(2), Some(2), vec![8..10], vec![8..10]));
    assert_eq!(a.rows(true), [Row::One(0), Row::Pair(Some(1), Some(1)), Row::Pair(Some(2), Some(3)), Row::Pair(Some(4), Some(4))]);
    assert_eq!(files[1].lines[1].new, Some(1));
    for (bad, error) in [("--- a\n+++ b\n@@ -1,2 +1,2 @@\n x\n", "line 4: hunk ends with 1 old and 1 new lines missing"), ("@@ -1 +1 @@\n", "line 1: hunk or file header outside a file"), ("--- a\n@@ nope @@\n", "line 2: malformed hunk header")] {
        assert_eq!(parse(bad), Err(error.to_owned()), "{bad}");
    }
}
