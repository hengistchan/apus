use super::*;

#[test]
fn file_size_formatting_covers_bytes_kb_and_mb() {
    assert_eq!(format_file_size(512), "512 B");
    assert_eq!(format_file_size(2_048), "2 KB");
    assert_eq!(format_file_size(3 * 1024 * 1024), "3.0 MB");
}

#[test]
fn temp_file_registry_retains_trimmed_copy_and_cleans_original() {
    let dir = std::env::temp_dir().join(format!("apus-test-reg-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let original = dir.join("orig.mp4");
    let trimmed = dir.join("trimmed.mp4");
    let _ = std::fs::write(&original, b"orig");
    let _ = std::fs::write(&trimmed, b"trim");

    let reg = TempFileRegistry::default();
    reg.track(original.clone());
    reg.track(trimmed.clone());
    reg.retain(&trimmed);
    reg.cleanup_all();

    assert!(
        !original.exists(),
        "unretained original temp MP4 should be deleted"
    );
    assert!(
        trimmed.exists(),
        "retained trimmed copy should remain for clipboard"
    );
    let _ = std::fs::remove_file(&trimmed);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn gif_export_options_preserve_user_fps_width_scale_and_range() {
    let range = TrimRange {
        start_ms: 500,
        end_ms: 3_250,
    };
    let opts = build_gif_export_options(range, 24, 1_280, 1.5);
    assert_eq!(opts.start_ms, 500);
    assert_eq!(opts.end_ms, 3_250);
    assert_eq!(opts.fps, 24);
    assert_eq!(opts.max_width, 1_280);
    assert!((opts.scale_factor - 1.5).abs() < f64::EPSILON);

    let clamped = build_gif_export_options(range, 10, 2_560, 0.5);
    assert!((clamped.scale_factor - 1.0).abs() < f64::EPSILON);
}

#[test]
fn trim_options_forwarding_sends_gif_options_only_for_gif_format() {
    let range = TrimRange {
        start_ms: 200,
        end_ms: 1_800,
    };
    let opts = build_gif_export_options(range, 24, 1_280, 1.0);
    assert!(resolve_forwarded_gif_options(RecordingFormat::Mp4, opts).is_none());
    let forwarded = resolve_forwarded_gif_options(RecordingFormat::Gif, opts);
    assert_eq!(forwarded, Some(opts));
}

#[test]
fn trim_recording_with_options_delegates_validation_to_platform() {
    let bad_range = TrimRange {
        start_ms: 1_000,
        end_ms: 500,
    };
    let opts = build_gif_export_options(bad_range, 24, 1_280, 1.0);
    let res = trim_recording_with_options(
        Path::new("/tmp/apus-nonexistent-src.mp4"),
        Path::new("/tmp/apus-nonexistent-dst.gif"),
        RecordingFormat::Gif,
        bad_range,
        opts,
    );
    assert!(res.is_err());
}

#[test]
fn trimmed_temp_path_includes_pid_and_monotonic_seq() {
    let p1 = trimmed_temp_path(1_700_000_000);
    let p2 = trimmed_temp_path(1_700_000_000);
    assert_ne!(p1, p2);
    let pid_prefix = format!("apus-trimmed-{}-1700000000-", std::process::id());
    let name1 = p1.file_name().and_then(|n| n.to_str()).expect("file name");
    let name2 = p2.file_name().and_then(|n| n.to_str()).expect("file name");
    assert!(name1.starts_with(&pid_prefix) && name1.ends_with(".mp4"));
    assert!(name2.starts_with(&pid_prefix) && name2.ends_with(".mp4"));
}

#[test]
fn gif_open_reveal_exports_when_trimmed_gif_is_not_ready() {
    let trim = TrimRange {
        start_ms: 400,
        end_ms: 1_800,
    };
    let plan = plan_preview_share_target(RecordingFormat::Gif, trim, 3_000, None, 15, 1_920, None);
    assert_eq!(plan, PreviewShareTarget::ExportGif);
}

#[test]
fn gif_open_reveal_exports_gif_even_when_untrimmed() {
    let plan = plan_preview_share_target(
        RecordingFormat::Gif,
        TrimRange::full(3_000),
        3_000,
        None,
        15,
        1_920,
        None,
    );
    assert_eq!(plan, PreviewShareTarget::ExportGif);
}

#[test]
fn open_reveal_share_seq_does_not_advance_gif_export_generation() {
    let gif_export_seq = AtomicU64::new(4);
    let before = gif_export_seq.load(Ordering::SeqCst);
    let share_seq = next_preview_share_seq();
    assert_ne!(share_seq, 0);
    assert_eq!(
        gif_export_seq.load(Ordering::SeqCst),
        before,
        "Open/Reveal must not bump the GIF export cancellation generation"
    );
}

#[test]
fn cancelled_gif_export_resets_pending_save_when_preview_is_alive() {
    assert!(cancelled_gif_export_should_reset_ui(true));
    assert!(!cancelled_gif_export_should_reset_ui(false));
}

#[test]
fn gif_open_reveal_reuses_ready_gif_for_matching_trim() {
    let trim = TrimRange {
        start_ms: 400,
        end_ms: 1_800,
    };
    let ready = PathBuf::from("/tmp/ready.gif");
    let plan = plan_preview_share_target(
        RecordingFormat::Gif,
        trim,
        3_000,
        Some((ready.clone(), trim, 15, 1_920)),
        15,
        1_920,
        None,
    );
    assert_eq!(plan, PreviewShareTarget::ReadyGif(ready));
}

#[test]
fn share_gif_ready_guard_rejects_stale_or_conflicting_state() {
    let trim = TrimRange {
        start_ms: 200,
        end_ms: 2_000,
    };
    let other_trim = TrimRange {
        start_ms: 0,
        end_ms: 2_000,
    };
    let idle = GifExportState::Idle;
    let running = GifExportState::Running {
        seq: 8,
        range: trim,
        fps: 15,
        max_width: 1_920,
        progress: 0.4,
    };

    assert!(should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Gif,
        trim,
        15,
        1_920,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    // Dead preview or cancelled export.
    assert!(!should_publish_share_gif_ready(
        false,
        false,
        RecordingFormat::Gif,
        trim,
        15,
        1_920,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    assert!(!should_publish_share_gif_ready(
        true,
        true,
        RecordingFormat::Gif,
        trim,
        15,
        1_920,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    // Format switched to MP4.
    assert!(!should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Mp4,
        trim,
        15,
        1_920,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    // Trim, FPS, width, or seq changed.
    assert!(!should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Gif,
        other_trim,
        15,
        1_920,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    assert!(!should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Gif,
        trim,
        24,
        1_920,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    assert!(!should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Gif,
        trim,
        15,
        1_280,
        7,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    assert!(!should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Gif,
        trim,
        15,
        1_920,
        8,
        &idle,
        trim,
        15,
        1_920,
        7,
    ));
    // Another Save/Copy GIF export is currently running.
    assert!(!should_publish_share_gif_ready(
        true,
        false,
        RecordingFormat::Gif,
        trim,
        15,
        1_920,
        7,
        &running,
        trim,
        15,
        1_920,
        7,
    ));
}
