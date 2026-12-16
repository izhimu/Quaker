use super::*;
use crate::gui::theme::ThemeId;

// Flatten row-local spans only for assertions against the full source.
fn parse(text: &str) -> (Vec<Highlight>, Vec<Link>) {
    let mut source = SourceLines::default();
    source.replace(text.to_owned().into());
    let view = source.project(LogLevelFilter::All);
    let mut highlights = Vec::new();
    let mut links = Vec::new();
    for row in &view.rows {
        for (range, kind) in &row.line.highlights {
            highlights.push((row.start + range.start..row.start + range.end, *kind));
        }
        for link in &row.line.links {
            links.push(Link {
                range: row.start + link.range.start..row.start + link.range.end,
                url: link.url.clone(),
            });
        }
    }
    (highlights, links)
}

#[test]
fn filters_levels_and_keeps_exception_details_and_unclassified_output() {
    let raw = concat!(
        "compiling app\n",
        "[wArNiNg] retry\r\n",
        "2026-12-03T10:11:12Z \x1b[31mERROR\x1b[0m 请求失败\n",
        "java.lang.IllegalStateException: offline\n",
        "\tat demo.Main.run(Main.java:7)\n",
        "Caused by: java.io.IOException\n",
        "  More details at https://example.test/error\n",
        "2026-12-03 10:12:00 message mentions ERROR\n",
        "[INFO] ready\n",
        "FATAL exit",
    );
    let source = SharedString::from(strip_ansi_sgr(raw).into_owned());
    let errors = LogLevelFilter::Error.visible_text(&source);
    assert_eq!(
        errors.as_ref(),
        concat!(
            "2026-12-03T10:11:12Z ERROR 请求失败\n",
            "java.lang.IllegalStateException: offline\n",
            "\tat demo.Main.run(Main.java:7)\n",
            "Caused by: java.io.IOException\n",
            "  More details at https://example.test/error\n",
            "FATAL exit",
        )
    );
    let (_, links) = parse(&errors);
    assert_eq!(
        &errors[links[0].range.clone()],
        "https://example.test/error"
    );
    assert_eq!(LogLevelFilter::All.visible_text(&source), source);
}

#[test]
fn includes_every_level_at_or_above_the_selected_minimum() {
    let output = "plain\nTRACE t\nDEBUG d\nINFO i\n[wArNiNg] w\nERROR e\nFATAL f\n";
    let source = SharedString::from(output);
    for (minimum, first_line) in [
        (LogLevelFilter::All, "plain"),
        (LogLevelFilter::Trace, "TRACE"),
        (LogLevelFilter::Debug, "DEBUG"),
        (LogLevelFilter::Info, "INFO"),
        (LogLevelFilter::Warn, "[wArNiNg]"),
        (LogLevelFilter::Error, "ERROR"),
        (LogLevelFilter::Fatal, "FATAL"),
    ] {
        assert_eq!(
            minimum.visible_text(&source).as_ref(),
            &output[output.find(first_line).unwrap()..],
            "{minimum:?}"
        );
    }
}

#[test]
fn applies_selected_level_to_partial_lines_and_replacement_tails() {
    let filter = LogLevelFilter::Warn;
    for (tail, expected) in [
        ("[DEBUG] old\n[ERR", ""),
        ("[DEBUG] old\n[ERROR] 新", "[ERROR] 新"),
        ("[ERROR] 新内容\n[INFO] done", "[ERROR] 新内容\n"),
        ("artial\n[DEBUG] only", ""),
    ] {
        assert_eq!(filter.visible_text(&tail.into()).as_ref(), expected);
    }
}

#[test]
fn highlights_log_prefixes_after_removing_color_codes() {
    let raw = concat!(
        "\x1b[32m2026-11-28 16:37:41.123 INFO\x1b[0m 已启动\n",
        "[WARN] Retry\r\n",
        "error[E0123]: failed\n",
        "  [Debug] details\n",
        "[TRACE] poll\n",
        "这是一条没有级别的日志\n",
    );
    let text = strip_ansi_sgr(raw);
    let (highlights, links) = parse(&text);
    let palette = crate::gui::theme::hex_palette(ThemeId::QuakerDark);
    let tokens: Vec<_> = highlights
        .iter()
        .map(|(range, kind)| (&text[range.clone()], kind.style(&palette).color))
        .collect();
    assert_eq!(
        tokens,
        [
            ("2026-11-28 16:37:41.123", Some(rgb(palette.muted).into())),
            ("INFO", Some(rgb(palette.success_bright).into())),
            ("WARN", Some(rgb(palette.warning).into())),
            ("error", Some(rgb(palette.danger).into())),
            ("Debug", Some(rgb(palette.muted).into())),
            ("TRACE", Some(rgb(palette.muted).into())),
        ]
    );
    assert!(links.is_empty());
}

#[test]
fn recognizes_web_links_with_utf8_offsets_and_balanced_punctuation() {
    let text = concat!(
        "[INFO] 地址https://example.test/项目_(v2)。另见 (https://example.test/guide).\n",
        "本地 http://[::1]:8080，file:///tmp/log javascript:alert(1) http://[invalid]\n",
    );
    let (highlights, links) = parse(text);
    let urls: Vec<_> = links.iter().map(|link| &text[link.range.clone()]).collect();
    assert_eq!(
        urls,
        [
            "https://example.test/项目_(v2)",
            "https://example.test/guide",
            "http://[::1]:8080"
        ]
    );
    assert!(
        highlights
            .windows(2)
            .all(|pair| pair[0].0.end <= pair[1].0.start)
    );
}

#[test]
fn incremental_append_matches_full_parse_across_partial_lines_and_urls() {
    let full = concat!(
        "2026-12-01 10:00:00 INFO boot https://example.test/one\n",
        "2026-12-01 10:00:01 WARN 正在连接 https://example.test/项目/path?a=1\n",
        "2026-12-01 10:00:02 ERROR failed\n",
    );
    let split_points = [0, 12, 39, 68, 92, full.len()];
    let mut cached = SourceLines::default();
    for &end in &split_points[1..] {
        cached.replace(full[..end].to_owned().into());
        let mut fresh = SourceLines::default();
        fresh.replace(full[..end].to_owned().into());
        for level in LogLevelFilter::OPTIONS {
            let a = cached.project(level);
            let b = fresh.project(level);
            assert_eq!(a.text(), b.text());
            for (left, right) in a.rows.iter().zip(&b.rows) {
                assert_eq!(left.line.highlights, right.line.highlights);
                assert_eq!(left.line.links, right.line.links);
            }
        }
    }
}

#[test]
fn sliding_window_reuses_complete_rows_and_reclassifies_orphaned_continuations() {
    let mut source = SourceLines::default();
    source.replace("[ERROR] fault\n    stack\n[INFO] ok\n[WAR".into());
    let before = source.project(LogLevelFilter::All);
    source.replace("ult\n    stack\n[INFO] ok\n[WARN] retry\n".into());
    let after = source.project(LogLevelFilter::All);
    assert_eq!(before.retained_rows(&after, source.overlap), (1, 1, 2));
    assert!(Rc::ptr_eq(&before.rows[1].line, &after.rows[1].line));
    assert!(Rc::ptr_eq(&before.rows[2].line, &after.rows[2].line));
    assert_eq!(
        source.project(LogLevelFilter::Info).text(),
        "[INFO] ok\n[WARN] retry\n"
    );
    assert_eq!(source.project(LogLevelFilter::Error).text(), "");
}

#[test]
fn find_tail_overlap_handles_sliding_buffer_repeating_lines_and_utf8_boundaries() {
    let old = "line-001\nline-002\nline-003\nline-004\n";
    let new_partial = "e-002\nline-003\nline-004\nline-005\n";
    let (old_start, new_start) = find_tail_overlap(old, new_partial).unwrap();
    assert_eq!(&old[old_start..], "e-002\nline-003\nline-004\n");
    assert_eq!(new_start, 0);

    // Split multi-byte UTF-8 character at byte 0 becomes U+FFFD in the first partial line.
    let old_utf8 = "2026-12-01 测试甲\n2026-12-01 测试乙\n2026-12-01 测试丙\n";
    let new_utf8 = "\u{FFFD}试甲\n2026-12-01 测试乙\n2026-12-01 测试丙\n2026-12-01 测试丁\n";
    let (old_start, new_start) = find_tail_overlap(old_utf8, new_utf8).unwrap();
    assert!(old_utf8.is_char_boundary(old_start));
    assert!(new_utf8.is_char_boundary(new_start));
    // The shared suffix starting at old_start matches new_utf8 starting at new_start.
    assert!(new_utf8[new_start..].starts_with(&old_utf8[old_start..]));

    // Repeating identical lines must match the largest tail overlap (smallest drop).
    let repeated_old = "tick\n".repeat(80);
    let mut repeated_new = "tick\n".repeat(79);
    repeated_new.push_str("tock\n");
    let (rep_old_start, rep_new_start) = find_tail_overlap(&repeated_old, &repeated_new).unwrap();
    assert_eq!(rep_new_start, 0);
    assert_eq!(rep_old_start, 5);

    // Completely disjoint >64 KiB jump returns None.
    assert_eq!(find_tail_overlap("alpha\nbeta\n", "gamma\ndelta\n"), None);
}

#[test]
fn shift_range_preserves_in_window_selection_and_clears_evicted_selection() {
    let old = "aaaa\nbbbb\ncccc\n";
    let new = "bbbb\ncccc\ndddd\n";
    let (old_start, new_start) = find_tail_overlap(old, new).unwrap();
    assert_eq!((old_start, new_start), (5, 0));

    let sel_kept = old.find("cccc").unwrap()..old.find("cccc").unwrap() + 4;
    let shifted = shift_range(sel_kept, old_start, new_start, new.len());
    assert_eq!(&new[shifted], "cccc");

    let sel_partial = 2..9; // "aa\nbbbb" -> clipped to "bbbb"
    let shifted_partial = shift_range(sel_partial, old_start, new_start, new.len());
    assert_eq!(&new[shifted_partial], "bbbb");

    let sel_evicted = 0..4; // "aaaa"
    assert_eq!(
        shift_range(sel_evicted, old_start, new_start, new.len()),
        0..0
    );
}

#[test]
fn scroll_follow_machine_pauses_on_manual_up_and_resumes_at_bottom() {
    let mut m = ScrollFollowMachine::new(true, true);
    let (y, anim, _) = m.reconcile_frame(0.0, 500.0, 1.0 / 60.0, false);
    assert_eq!(y, -500.0);
    assert!(!anim);
    assert!(m.is_following());
    assert!(!m.show_jump_to_latest);

    // Manual scroll up pauses follow and surfaces "回到最新".
    assert!(m.on_manual_scroll_up(500.0));
    assert!(m.follow_paused);
    assert!(!m.is_following());
    assert!(m.show_jump_to_latest);

    // Tiny upward scroll even within bottom threshold must NOT auto-resume on the same gesture.
    let (y, _, _) = m.reconcile_frame(-498.0, 500.0, 1.0 / 60.0, false);
    assert_eq!(y, -498.0);
    assert!(m.follow_paused);
    assert!(m.show_jump_to_latest);

    // New lines grow max_y while paused -> stays anchored at -400.0, never jumps back to -800.0.
    let (y, anim, _) = m.reconcile_frame(-400.0, 800.0, 1.0 / 60.0, false);
    assert_eq!(y, -400.0);
    assert!(!anim);
    assert!(m.follow_paused);
    assert!(m.show_jump_to_latest);

    // Scrolling down into bottom sentinel threshold resumes following and hides "回到最新".
    assert!(m.on_manual_scroll_down(-797.0, 800.0));
    assert!(!m.follow_paused);
    assert!(m.is_following());
    assert!(!m.show_jump_to_latest);

    // Non-scrollable content never enters paused state.
    assert!(!m.on_manual_scroll_up(0.5));
    let (y, _, _) = m.reconcile_frame(0.0, 0.5, 1.0 / 60.0, false);
    assert_eq!(y, 0.0);
    assert!(!m.follow_paused);
    assert!(!m.show_jump_to_latest);
}

#[test]
fn smooth_scroll_converges_without_restarting_and_respects_reduced_motion() {
    let mut m = ScrollFollowMachine::new(true, true);
    // Initial snap.
    let (mut y, _, _) = m.reconcile_frame(0.0, 500.0, 1.0 / 60.0, false);
    assert_eq!(y, -500.0);

    // Batch 1 arrives: max_y grows to 600.0.
    let (y1, anim1, _) = m.reconcile_frame(y, 600.0, 1.0 / 60.0, false);
    assert!(anim1);
    assert!(y1 < -500.0 && y1 > -600.0);

    // Batch 2 arrives mid-glide: max_y grows to 720.0 -> continues smoothly from y1.
    let (y2, anim2, _) = m.reconcile_frame(y1, 720.0, 1.0 / 60.0, false);
    assert!(anim2);
    assert!(y2 < y1 && y2 > -720.0);

    // Subsequent frames converge cleanly to -720.0.
    y = y2;
    let mut steps = 0;
    loop {
        let (next_y, anim, _) = m.reconcile_frame(y, 720.0, 1.0 / 60.0, false);
        assert!(next_y <= y);
        y = next_y;
        steps += 1;
        if !anim {
            break;
        }
        assert!(steps < 120);
    }
    assert_eq!(y, -720.0);

    // Reduced motion snaps in a single frame.
    let (y_reduced, anim_reduced, _) = m.reconcile_frame(-720.0, 900.0, 1.0 / 60.0, true);
    assert_eq!(y_reduced, -900.0);
    assert!(!anim_reduced);

    // With follow_enabled = false, End key glides to bottom without enabling auto-follow.
    m.set_follow_enabled(false);
    let (_, _, _) = m.reconcile_frame(-200.0, 900.0, 1.0 / 60.0, false);
    assert!(m.show_jump_to_latest);
    assert!(m.on_end_key());
    assert!(!m.follow_enabled);
    assert!(!m.show_jump_to_latest);
    let (y_end, anim_end, _) = m.reconcile_frame(-200.0, 900.0, 1.0 / 60.0, true);
    assert_eq!(y_end, -900.0);
    assert!(!anim_end);
}

#[test]
fn disabled_smooth_scroll_snaps_directly_while_preserving_follow_pause_and_resume() {
    let mut m = ScrollFollowMachine::new(true, false);
    // Initial snap.
    let (y, anim, _) = m.reconcile_frame(0.0, 400.0, 1.0 / 60.0, false);
    assert_eq!(y, -400.0);
    assert!(!anim);
    assert!(m.is_following());

    // Live output appends -> snaps directly to new bottom without animation frames.
    let (y, anim, _) = m.reconcile_frame(y, 650.0, 1.0 / 60.0, false);
    assert_eq!(y, -650.0);
    assert!(!anim);
    assert!(m.is_following());

    // Manual scroll up pauses follow and surfaces "回到最新".
    assert!(m.on_manual_scroll_up(650.0));
    assert!(m.follow_paused);
    assert!(!m.is_following());
    assert!(m.show_jump_to_latest);

    // New output while paused stays at manual scroll position.
    let (y, anim, _) = m.reconcile_frame(-300.0, 800.0, 1.0 / 60.0, false);
    assert_eq!(y, -300.0);
    assert!(!anim);
    assert!(m.follow_paused);

    // Jump to latest ("回到最新") snaps directly to bottom and resumes following.
    m.resume_follow();
    let (y, anim, _) = m.reconcile_frame(-300.0, 800.0, 1.0 / 60.0, false);
    assert_eq!(y, -800.0);
    assert!(!anim);
    assert!(m.is_following());
    assert!(!m.show_jump_to_latest);

    // Scroll up again and scroll manually back to bottom -> resumes follow.
    assert!(m.on_manual_scroll_up(800.0));
    assert!(m.on_manual_scroll_down(-798.0, 800.0));
    assert!(!m.follow_paused);
    assert!(m.is_following());
    let (y, anim, _) = m.reconcile_frame(-798.0, 900.0, 1.0 / 60.0, false);
    assert_eq!(y, -900.0);
    assert!(!anim);

    // Toggling smooth_scroll ON mid-session animates smoothly, then toggling OFF snaps immediately.
    m.set_smooth_scroll(true);
    let (y_mid, anim, _) = m.reconcile_frame(-900.0, 1100.0, 1.0 / 60.0, false);
    assert!(anim);
    assert!(y_mid < -900.0 && y_mid > -1100.0);

    m.set_smooth_scroll(false);
    let (y_snapped, anim, _) = m.reconcile_frame(y_mid, 1100.0, 1.0 / 60.0, false);
    assert_eq!(y_snapped, -1100.0);
    assert!(!anim);
}

#[test]
fn log_search_matches_case_metacharacters_and_unicode_safely() {
    let mut lines = SourceLines::default();
    lines.replace(
        "2026-12-16 10:00:00 [ERROR] failed to bind [8080]\n\
         2026-12-16 10:00:01 [INFO] 中文测试 error and ERROR again\n"
            .into(),
    );
    let view = lines.project(LogLevelFilter::All);

    // Case-insensitive search finds all 3 occurrences across 2 rows.
    let insensitive = find_search_matches(&view, "error", false);
    assert_eq!(insensitive.len(), 3);
    assert_eq!(insensitive[0].row_ix, 0);
    assert_eq!(&view.rows[0].line.text[insensitive[0].range.clone()], "ERROR");
    assert_eq!(insensitive[1].row_ix, 1);
    assert_eq!(&view.rows[1].line.text[insensitive[1].range.clone()], "error");
    assert_eq!(insensitive[2].row_ix, 1);
    assert_eq!(&view.rows[1].line.text[insensitive[2].range.clone()], "ERROR");

    // Case-sensitive search narrows to exact casing.
    let sensitive = find_search_matches(&view, "error", true);
    assert_eq!(sensitive.len(), 1);
    assert_eq!(sensitive[0].row_ix, 1);

    // Regex metacharacters are treated literally.
    let literal = find_search_matches(&view, "[8080]", false);
    assert_eq!(literal.len(), 1);
    assert_eq!(&view.rows[0].line.text[literal[0].range.clone()], "[8080]");

    // Unicode substring matches at valid UTF-8 boundaries.
    let zh = find_search_matches(&view, "中文测试", false);
    assert_eq!(zh.len(), 1);
    assert_eq!(&view.rows[1].line.text[zh[0].range.clone()], "中文测试");
}
