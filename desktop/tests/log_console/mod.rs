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
    let text = SGR.replace_all(raw, "");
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
