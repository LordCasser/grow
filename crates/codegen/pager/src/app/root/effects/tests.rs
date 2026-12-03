use super::*;
use grow_runtime::{RuntimeConfig, RuntimeController};

fn test_runtime(cwd: &Path, home: &Path) -> Arc<RuntimeController> {
    RuntimeController::new(
        cwd.to_path_buf(),
        Some(home.to_path_buf()),
        RuntimeConfig::default(),
        None,
    )
}

#[tokio::test]
async fn exit_suspension_closes_active_session_and_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let rt = test_runtime(dir.path(), dir.path());
    let mut tasks = JoinSet::new();
    execute(
        Effect::SuspendForExit {
            exit_id: "exit-test".into(),
        },
        &mut tasks,
        &rt,
        dir.path(),
        &SessionFlags::default(),
    );

    assert!(matches!(
        tasks.join_next().await.unwrap().unwrap(),
        TaskResult::ExitSuspensionResolved {
            exit_id,
            result: Ok(())
        } if exit_id == "exit-test"
    ));
}

#[test]
fn live_image_loader_memory_and_file_sources_preserve_the_same_payload() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("saved_image.png");
    let data = vec![1, 2, 3, 4];
    std::fs::write(&path, &data).unwrap();
    let mut memory = crate::prompt_images::from_clipboard_data(&crate::clipboard::ImageData {
        data,
        mime_type: "image/png".into(),
    });
    memory.session_image_path = Some(path.clone());
    let mut disk = memory.clone();
    disk.encoded_bytes = None;
    let seed = vec![event_model::ContentBlock::Text(event_model::TextContent::new("keep prompt"))];
    let from_memory = append_prompt_images(seed.clone(), &[memory.clone()]).unwrap();
    let from_disk = append_prompt_images(seed.clone(), &[disk.clone()]).unwrap();
    assert_eq!(
        serde_json::to_value(&from_memory).unwrap(),
        serde_json::to_value(&from_disk).unwrap()
    );
    assert_eq!(from_memory.len(), 2);
    std::fs::remove_file(path).unwrap();
    assert!(append_prompt_images(seed.clone(), &[memory]).is_ok());
    assert!(append_prompt_images(seed, &[disk]).is_err());
}

#[cfg(unix)]
#[test]
fn live_image_loader_rejects_symlink_directory_and_fifo_without_blocking() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source.png");
    std::fs::write(&source, [1, 2, 3]).unwrap();
    let link = root.path().join("link.png");
    symlink(&source, &link).unwrap();
    let fifo = root.path().join("pipe.png");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    for path in [link, root.path().to_path_buf(), fifo] {
        let mut image = crate::prompt_images::from_clipboard_data(&crate::clipboard::ImageData {
            data: vec![1],
            mime_type: "image/png".into(),
        });
        image.encoded_bytes = None;
        image.session_image_path = Some(path.clone());
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let _ = sender.send(append_prompt_images(vec![], &[image]));
        });
        let result = receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("image loader blocked on a special file");
        worker.join().unwrap();
        assert!(result.is_err(), "accepted {}", path.display());
    }
}

#[test]
fn failed_image_loader_rejects_missing_oversized_and_aggregate_before_encoding() {
    let mut image = crate::prompt_images::from_clipboard_data(&crate::clipboard::ImageData {
        data: vec![1, 2, 3],
        mime_type: "image/png".into(),
    });
    assert!(append_prompt_images(vec![], &vec![image.clone(); 17]).is_err());
    let root = tempfile::tempdir().unwrap();
    image.encoded_bytes = None;
    image.session_image_path = Some(root.path().join("missing.png"));
    assert!(append_prompt_images(vec![], &[image.clone()]).is_err());
    let file = std::fs::File::create(image.session_image_path.as_ref().unwrap()).unwrap();
    file.set_len(50_000_001).unwrap();
    assert!(append_prompt_images(vec![], &[image.clone()]).is_err());
    file.set_len(26_000_000).unwrap();
    assert!(append_prompt_images(vec![], &[image.clone(), image]).is_err());
}

#[test]
fn failed_image_loader_never_guesses_from_placeholder_text() {
    let blocks = vec![event_model::ContentBlock::Text(event_model::TextContent::new(
        "[Image #1: /tmp/previous.png]",
    ))];
    let output = append_prompt_images(blocks.clone(), &[]).unwrap();
    assert_eq!(
        serde_json::to_value(output).unwrap(),
        serde_json::to_value(blocks).unwrap()
    );
}

#[test]
fn trajectory_ready_line_yields_the_exact_url() {
    assert_eq!(
        trajectory_ready_url("Trajectory for sess-1: http://127.0.0.1:4321"),
        Some("http://127.0.0.1:4321")
    );
}
