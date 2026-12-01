use super::*;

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
    let tokens: Vec<_> = highlights
        .iter()
        .map(|(range, style)| (&text[range.clone()], style.color))
        .collect();
    assert_eq!(
        tokens,
        [
            ("2026-11-28 16:37:41.123", Some(rgb(MUTED).into())),
            ("INFO", Some(rgb(SUCCESS_BRIGHT).into())),
            ("WARN", Some(rgb(WARNING).into())),
            ("error", Some(rgb(DANGER).into())),
            ("Debug", Some(rgb(MUTED).into())),
            ("TRACE", Some(rgb(MUTED).into())),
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
    let mut accumulated = String::new();
    let mut inc_highlights = Vec::new();
    let mut inc_links = Vec::new();

    for window in split_points.windows(2) {
        let prev_len = accumulated.len();
        let reparse_from = accumulated.rfind('\n').map_or(0, |idx| idx + 1);
        accumulated.push_str(&full[window[0]..window[1]]);
        assert_eq!(accumulated.len(), window[1]);
        assert!(accumulated.is_char_boundary(prev_len));
        truncate_parsed(&mut inc_highlights, &mut inc_links, reparse_from);
        parse_range(
            &accumulated[reparse_from..],
            reparse_from,
            &mut inc_highlights,
            &mut inc_links,
        );
    }

    let (full_highlights, full_links) = parse(full);
    assert_eq!(inc_highlights.len(), full_highlights.len());
    for ((r1, s1), (r2, s2)) in inc_highlights.iter().zip(full_highlights.iter()) {
        assert_eq!(r1, r2);
        assert_eq!(s1.color, s2.color);
    }
    let inc_urls: Vec<_> = inc_links.iter().map(|l| &full[l.range.clone()]).collect();
    let full_urls: Vec<_> = full_links.iter().map(|l| &full[l.range.clone()]).collect();
    assert_eq!(inc_urls, full_urls);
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
    assert_eq!(shift_range(sel_evicted, old_start, new_start, new.len()), 0..0);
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
