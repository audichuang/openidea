//! fork: on macOS a plugin's clipboard read also gets the text beside a file list, which
//! [`super::text`] hides there for a paste (FORK.md, Finder-copied file paste), and ClipCode's
//! payload size estimate.

/// Count the compressed stream without retaining another copy of the clipboard.
/// Large messages are commonly sent as Base64, so only use compression if it still saves space.
pub fn compression_sizes(text: &str, dense: bool) -> std::io::Result<(u32, u32, u32)> {
    let size = text.len();
    let measure = |quality| {
        let params = brotli::enc::BrotliEncoderParams { quality, ..Default::default() };
        brotli::BrotliCompress(&mut text.as_bytes(), &mut std::io::sink(), &params)
    };
    let (compressed, sent) = if size < 1024 {
        (size, size)
    } else if size <= 1536 * 1024 {
        let fast = measure(6)?;
        let best = if size >= 64 * 1024 { fast.min(measure(9)?) } else { fast };
        (best, best)
    } else if measure(2)? * 100 <= size * 95 {
        // Quality 11 takes tens of seconds on large source trees. Reserve it for an explicit preview.
        let dense = measure(if dense { 11 } else { 6 })?;
        let encoded = dense.div_ceil(3) * 4;
        if encoded < size { (dense, encoded) } else { (size, size) }
    } else {
        (size, size)
    };
    Ok((size as u32, compressed as u32, sent as u32))
}

/// The clipboard's plain text also while it holds a file list, which [`super::text`] hides: the
/// text an app wrote beside its file URLs; the file names, one per line, when the text is Finder's
/// listing of the copied files (see [`text_lists_files`]) or empty. For plugins asking for text.
/// Main thread.
#[cfg(target_os = "macos")]
pub fn text_with_files() -> Option<String> {
    use objc2::MainThreadMarker;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::NSString;

    // Paths and pasteboard text may differ in Unicode normalization (NFD vs NFC).
    fn nfc(text: &str) -> String {
        autoreleasepool(|_| NSString::from_str(text).precomposedStringWithCanonicalMapping().to_string())
    }

    debug_assert!(MainThreadMarker::new().is_some(), "NSPasteboard access requires the main thread");
    let (text, finder_typed) = autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        // SAFETY: the type is an AppKit constant, valid for the process' lifetime.
        let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|t| t.to_string()).unwrap_or_default();
        // Whether an item declares the text type Finder writes with its file listing.
        let finder = NSString::from_str("public.utf16-external-plain-text");
        let typed =
            board.pasteboardItems().is_some_and(|items| items.iter().any(|item| item.types().containsObject(&finder)));
        (text, typed)
    });
    let paths = super::files().unwrap_or_default();
    if paths.is_empty() {
        return Some(text);
    }
    let names: Vec<String> =
        paths.iter().map(|p| nfc(&p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())).collect();
    Some(if text_lists_files(&nfc(&text), finder_typed, &names) { super::names_text(&paths, "\n") } else { text })
}

/// Whether a file list's `text` only names the `files`, so a plugin gets their names instead.
/// Finder writes its display names (localized, hidden extensions dropped, `\r`-separated), which
/// only it can produce, on an item declaring `public.utf16-external-plain-text`; text another app
/// put beside its file URLs counts as a listing only when it spells the file names.
/// shortcut: `finder_typed` is an undocumented Finder trait seen on Darwin 27.2; if Finder stops
/// declaring that type, localized listings reach plugins as Finder's text.
#[cfg(any(target_os = "macos", test))]
fn text_lists_files(text: &str, finder_typed: bool, files: &[String]) -> bool {
    let lines: Vec<&str> = text.split(['\r', '\n']).filter(|line| !line.is_empty()).collect();
    text.is_empty() || (lines.len() == files.len() && (finder_typed || lines.iter().zip(files).all(|(l, f)| l == f)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_counts_utf8_and_base64_without_changing_text() {
        assert_eq!(compression_sizes("文字", false).unwrap(), (6, 6, 6));
        let (_, small, sent) = compression_sizes(&"x".repeat(1024), false).unwrap();
        assert!(small > 0 && small < 1024);
        assert_eq!(small, sent);
        let (raw, compressed, sent) = compression_sizes(&"語".repeat(600_000), true).unwrap();
        assert_eq!(raw, 1_800_000);
        assert!(compressed > 0 && compressed < raw);
        assert_eq!(sent, compressed.div_ceil(3) * 4);
    }

    #[test]
    fn finder_listings_give_the_file_names_and_other_text_wins() {
        let files = ["Downloads", "Documents", "notes.md"].map(String::from);
        // Finder: localized display names and a hidden extension, `\r`-separated.
        assert!(text_lists_files("下載項目\r文件\rnotes", true, &files));
        assert!(text_lists_files("", false, &files));
        // Another app spelling the names lists them; any other text beside the files wins.
        assert!(text_lists_files("Downloads\nDocuments\r\nnotes.md\n", false, &files));
        assert!(!text_lists_files("下載項目\r文件\rnotes", false, &files));
        assert!(!text_lists_files("fixture note", false, &["file.txt".to_string()]));
        assert!(!text_lists_files("one line", true, &files));
    }
}
