use super::*;

#[cfg(unix)]
#[tokio::test]
async fn configured_root_alias_allows_unique_native_project_and_skips_linked_projects() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    let mut config = SessionConfig { cwd: cwd.clone(), ..Default::default() };
    config.env.insert("CLAUDE_CONFIG_DIR".into(), "alias".into());
    let projects = cwd.join("relocated-projects");
    std::fs::create_dir(&projects).unwrap();
    std::fs::create_dir(cwd.join("config")).unwrap();
    symlink(&projects, cwd.join("config/projects")).unwrap();
    symlink(cwd.join("config"), cwd.join("alias")).unwrap();
    let id = Uuid::new_v4();
    let file = format!("{id}.jsonl");
    let other = cwd.join("outside");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join(&file), "").unwrap();
    symlink(other, projects.join("linked")).unwrap();
    assert!(native_path(&config, id, Artifact::Transcript).await.is_none());
    let project = projects.join("long-name-alias");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join(&file), "").unwrap();
    assert_eq!(native_path(&config, id, Artifact::Transcript).await, Some(project.join(&file)));
    let duplicate = projects.join("second-alias");
    std::fs::create_dir(&duplicate).unwrap();
    std::fs::write(duplicate.join(file), "").unwrap();
    assert!(native_path(&config, id, Artifact::Transcript).await.is_none());
}

#[tokio::test]
async fn resume_audit_accepts_a_line_at_the_read_boundary_and_skips_a_partial_append() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let earlier = b"{\"type\":\"summary\"}\n";
    let recent = b"{\"type\":\"user\",\"uuid\":\"known\",\"message\":{\"content\":\"hi\"}}\n\
                       {\"type\":\"assistant\",\"uuid\":\"extra\",\"message\":{\"content\":\"reply\"}}\n";
    let id = Uuid::new_v4();
    let known = HashSet::from(["known"]);
    let content = [earlier.as_slice(), recent.as_slice()].concat();
    tokio::fs::write(&path, &content).await.unwrap();
    for length in [recent.len(), recent.len() + 1] {
        let (tail, clipped) = read_tail(&path, length as u64).await.unwrap();
        let audit = scan(&tail, clipped, id, &known, None);
        assert!(audit.anchored && audit.unseen);
    }

    let (tail, clipped) = read_tail(&path, (recent.len() - 1) as u64).await.unwrap();
    let audit = scan(&tail, clipped, id, &known, None);
    assert!(!audit.anchored && !audit.unseen);

    let incomplete = [content.as_slice(), b"{\"type\":\"user\""].concat();
    tokio::fs::write(&path, incomplete).await.unwrap();
    let (tail, clipped) = read_tail(&path, TAIL_BYTES).await.unwrap();
    assert!(!scan(&tail, clipped, id, &known, None).unseen);
}

#[test]
fn trailing_aborts_resume_at_the_last_kept_message() {
    use serde_json::json;
    let id = Uuid::new_v4();
    let session = id.to_string();
    let message = |uuid: &str| json!({"type":"user","uuid":uuid,"sessionId":session,"message":{"content":"hi"}});
    let stop = |kind: &str, uuid: &str| json!({"type":"user","uuid":uuid,"sessionId":session,"message":{"content":kind}});
    let denial = json!({"type":"user","uuid":"denial","sessionId":session,"message":{"content":[
        {"type":"tool_result","is_error":true,"content":DENIAL}
    ]}});
    let synthetic = json!({"type":"assistant","uuid":"failed","sessionId":session,"message":{"model":"<synthetic>","content":[]}});
    let known = HashSet::new();
    let trim = |rows: &[&Value]| {
        let tail: String = rows.iter().map(|row| format!("{row}\n")).collect();
        scan(tail.as_bytes(), false, id, &known, None).trim
    };
    assert_eq!(trim(&[&message("kept"), &stop(STOP, "stop")]).as_deref(), Some("kept"));
    assert_eq!(trim(&[&message("kept"), &denial, &stop(TOOL_STOP, "stop")]).as_deref(), Some("kept"));
    assert_eq!(trim(&[&stop(STOP, "stop")]), None);
    assert_eq!(trim(&[&message("kept"), &denial]), None);
    assert_eq!(trim(&[&message("kept"), &synthetic]), None);
}
