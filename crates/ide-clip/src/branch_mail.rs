//! One commit of a branch series as a mail that any `git am` reads, and back to its exact message.
//!
//! Git's own reader changes some messages: it ends one at a line such as `---`, takes a first line like
//! `Date: …` for a header and strips blanks. The mail carries the message as it is, so [`Mail::parse`] can
//! return it whole.

use std::borrow::Cow;
use std::io::Write;

/// The date Git writes on every mail, which tells a mail's first line from text.
const MAIL_DATE: &str = "Mon Sep 17 00:00:00 2001";
/// Ends every mail this application writes, and tells its text from another tool's and from its own older form
/// (`ClipCode`), which are read the way Git reads them.
const SIGNATURE: &str = "-- \nOpenIDEA ClipCode";
const BASE: &str = "\nbase-commit: ";

pub fn is_mail_start(line: &str) -> bool {
    let id = line.trim_end().strip_prefix("From ").and_then(|l| l.strip_suffix(MAIL_DATE));
    id.is_some_and(|id| (41..=65).contains(&id.len()) && is_id(id.trim_end()))
}

fn is_id(id: &str) -> bool {
    (40..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether this application wrote `text`; an error when its end is missing.
pub fn is_ours(text: &str) -> Result<bool, String> {
    if text.trim_end().ends_with(SIGNATURE) {
        return Ok(true);
    }
    if mails(text, true).len() > 1 {
        return Err("The text ends in the middle of a commit; copy the branch commits again".into());
    }
    Ok(false)
}

/// Whether a signature (`-- ` and a line) ends a mail Git wrote: Git puts one below every mail of its output, or
/// below none. It strips the blank that ends a line of a message, so the `-- ` is not from there. In a patch that
/// is the removed line `- `, and only a line of the patch can follow it.
pub fn is_signed(mail: &str) -> bool {
    mail.trim_end().rsplit_once("\n-- \n").is_some_and(|(_, after)| {
        let patch = [" ", "+", "-", "\\", "@@", "diff --git ", "\n"];
        !patch.iter().any(|p| after.starts_with(p))
    })
}

/// Whether an earlier version of this application wrote `text`, or one that numbers the commits as it did.
pub fn is_legacy(text: &str) -> bool {
    text.trim_end().ends_with("\n-- \nClipCode")
}

/// The mails of `text`. In our own text a message may quote a mail: only a signature ends one there.
pub fn mails(text: &str, ours: bool) -> Vec<&str> {
    let end = format!("\n{SIGNATURE}\n\n");
    let (mut at, mut starts) = (0, Vec::new());
    for line in text.split_inclusive('\n') {
        if is_mail_start(line) && (!ours || at == 0 || text[..at].ends_with(&end)) {
            starts.push(at);
        }
        at += line.len();
    }
    starts.iter().enumerate().map(|(i, &s)| &text[s..starts.get(i + 1).copied().unwrap_or(at)]).collect()
}

/// A mail around its `Subject` value.
pub fn split_subject(mail: &str) -> Option<(&str, &str)> {
    let headers = &mail[..mail.find("\n\n").map_or(mail.len(), |end| end + 1)];
    let at = headers.find("\nSubject:")? + "\nSubject:".len();
    Some((&mail[..at], mail[at..].strip_prefix(' ').unwrap_or(&mail[at..])))
}

/// The n and m of the `[PATCH n/m] ` that `git format-patch` puts before a subject, and the subject without it.
pub fn split_number(subject: &str) -> (Option<(u32, u32)>, &str) {
    let Some((tag, rest)) = subject.strip_prefix('[').and_then(|s| s.split_once(']')) else {
        return (None, subject);
    };
    let last = tag.rsplit(' ').next().unwrap_or(tag).split_once('/');
    let number = last.and_then(|(n, m)| Some((n.parse().ok()?, m.parse().ok()?)));
    if tag.contains('\n') || (number.is_none() && !tag.contains("PATCH")) {
        return (None, subject);
    }
    (number, rest.strip_prefix(' ').unwrap_or(rest))
}

/// The commit a series applies onto, from its first mail: Git writes it below the patch, or below the
/// text of a mail without one.
pub fn base(mail: &str) -> Option<&str> {
    let below = &mail[mail.rfind("\ndiff --git ").unwrap_or(0)..];
    below.lines().rev().find_map(|l| l.strip_prefix("base-commit: ").map(str::trim).filter(|id| is_id(id)))
}

/// Where the `---` above a patch starts in what follows a mail's headers. The last one with a file summary
/// and a patch below it: a patch has no such lines, while a message may quote them.
pub fn patch_start(text: &[u8]) -> Option<usize> {
    let mut end = text.len();
    loop {
        let at = text[..end].windows(4).rposition(|w| w == b"---\n")?;
        if at == 0 || text[at - 1] == b'\n' {
            let mut rest = &text[at + 4..];
            let summary = rest.len();
            while rest.first() == Some(&b' ') {
                rest = &rest[rest.iter().position(|&b| b == b'\n').map_or(rest.len(), |n| n + 1)..];
            }
            if rest.len() < summary && rest.starts_with(b"\ndiff --git ") {
                return Some(at);
            }
        }
        end = at + 3;
    }
}

/// A line at which `git am` ends a message.
fn ends_message(line: &str) -> bool {
    let after = line.strip_prefix("---");
    line.starts_with("diff -")
        || line.starts_with("Index: ")
        || after.is_some_and(|a| {
            a.trim().is_empty() || a.strip_prefix(' ').is_some_and(|a| !a.starts_with(char::is_whitespace))
        })
}

/// Whether `git am` loses a part of this text below a title, or splits the mail at it.
pub fn is_cut(body: &str) -> bool {
    body.lines().any(|l| ends_message(l) || is_mail_start(l))
}

/// Whether `git am` takes the first line below the title for a header.
fn reads_as_header(body: &str) -> bool {
    let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let header = |name: &str| first.get(..name.len()).is_some_and(|l| l.eq_ignore_ascii_case(name));
    ["From:", "Date:", "Subject:", "[PATCH]", ">From"].into_iter().any(header)
}

/// The message as a mail can hold it: `git am` always ends one with a line end.
pub fn normal(message: &str) -> Cow<'_, str> {
    if message.bytes().all(|b| b == b'\n') {
        Cow::Borrowed("")
    } else if message.ends_with('\n') {
        Cow::Borrowed(message)
    } else {
        Cow::Owned(format!("{message}\n"))
    }
}

/// The title (everything above the first blank line) and what is below it.
pub fn split_message(message: &str) -> (&str, &str) {
    match message.split_once("\n\n") {
        Some((title, body)) if !body.is_empty() => (title, body),
        _ => (message.strip_suffix('\n').unwrap_or(message), ""),
    }
}

/// A subject value (RFC 2047 where plain text would not survive).
fn encode_title(title: &str) -> String {
    let plain = title.bytes().all(|b| (b' '..=b'~').contains(&b)) && !title.contains("=?") && title.trim() == title;
    if plain {
        return title.to_string();
    }
    let (mut out, mut word) = (String::new(), String::new());
    for c in title.chars() {
        let mut bytes = [0; 4];
        let mut code = String::new();
        for &b in c.encode_utf8(&mut bytes).as_bytes() {
            if b.is_ascii_alphanumeric() { code.push(b.into()) } else { code.push_str(&format!("={b:02X}")) }
        }
        // A word is at most 75 characters long and holds whole characters.
        if word.len() + code.len() > 63 {
            out.push_str(&format!("=?UTF-8?q?{word}?=\n "));
            word.clear();
        }
        word.push_str(&code);
    }
    out + &format!("=?UTF-8?q?{word}?=")
}

fn decode_title(value: &str) -> Option<String> {
    if !value.starts_with("=?UTF-8?q?") {
        // Git breaks a long line.
        return Some(value.replace("\n ", " "));
    }
    let mut title = Vec::new();
    for word in value.split("\n ") {
        let mut bytes = word.strip_prefix("=?UTF-8?q?")?.strip_suffix("?=")?.bytes();
        while let Some(b) = bytes.next() {
            title.push(match b {
                b'=' => {
                    let code = [bytes.next()?, bytes.next()?];
                    u8::from_str_radix(std::str::from_utf8(&code).ok()?, 16).ok()?
                }
                b => b,
            });
        }
    }
    String::from_utf8(title).ok()
}

/// A mail without its number.
pub struct Written {
    /// Up to the subject value.
    pub head: String,
    pub rest: String,
    /// Where the patch starts in `rest`.
    pub patch: usize,
}

/// A commit to write: Git's mail headers, the exact message, and the patch from its `---` on.
pub struct Commit<'a> {
    pub headers: &'a str,
    pub message: &'a str,
    pub patch: &'a str,
    pub base: Option<&'a str>,
}

impl Commit<'_> {
    /// The mail up to the subject value, and the rest. `None` for a message that would not come back.
    pub fn write(&self, first: bool) -> Option<Written> {
        if self.message.contains(SIGNATURE) {
            return None; // Text cut right below it would look whole.
        }
        let message = normal(self.message);
        let (title, body) = split_message(&message);
        let (head, rest) = split_subject(self.headers)?;
        let more = after_value(rest);
        let mut top = encode_title(title);
        top.push('\n');
        top.push_str(more);
        top.push('\n');
        if reads_as_header(body) {
            // A header Git reads as one, which ends its search for more.
            top.push_str(sender(head)?);
            top.push_str("\n\n");
        }
        top.push_str(body);
        let end = self.base.map_or(String::new(), |base| format!("{BASE}{base}\n")) + SIGNATURE + "\n\n";
        // The start of the patch is enough to check that the message ends where it should.
        let start = self.patch.find("\ndiff --git ").map_or(self.patch, |at| &self.patch[..at + 12]);
        let mail = format!("{head} [PATCH] {top}{start}{end}");
        let read = Mail::parse(&mail, first)?;
        let same = read.message == message && read.patch == start && (!first || base(&mail) == self.base);
        (same && mails(&mail, true).len() == 1).then(|| Written {
            head: head.to_string(),
            patch: top.len(),
            rest: top + self.patch + &end,
        })
    }
}

/// What follows a header's value, which ends at the first line that is not indented.
fn after_value(rest: &str) -> &str {
    let end = rest.match_indices('\n').find(|(i, _)| !rest[i + 1..].starts_with([' ', '\t']));
    end.map_or("", |(i, _)| &rest[i + 1..])
}

/// The `From: …` header.
fn sender(head: &str) -> Option<&str> {
    let from = &head[head.find("\nFrom: ")? + 1..];
    Some(from[..from.len() - after_value(from).len()].trim_end())
}

/// The author's name and address. `git am` takes a name such as `a@b.c` for the address.
fn author(head: &str) -> Option<(String, String)> {
    let (name, email) = sender(head)?.strip_prefix("From: ")?.strip_suffix('>')?.rsplit_once('<')?;
    let name = decode_title(name.trim_end())?;
    let name = match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(quoted) => {
            let mut chars = quoted.chars();
            std::iter::from_fn(|| chars.next().and_then(|c| if c == '\\' { chars.next() } else { Some(c) })).collect()
        }
        None => name,
    };
    Some((name, email.to_string()))
}

/// A mail of our own text.
pub struct Mail<'a> {
    pub message: String,
    pub author: Option<(String, String)>,
    pub patch: &'a str,
    /// The headers without the subject.
    before: &'a str,
    after: &'a str,
    subject: &'a str,
    text: &'a str,
}

impl<'a> Mail<'a> {
    /// Only the `first` mail of a series can name its base.
    pub fn parse(mail: &'a str, first: bool) -> Option<Self> {
        let (headers, text) = mail.split_at(mail.find("\n\n")? + 1);
        let (before, rest) = split_subject(headers)?;
        let after = after_value(rest);
        let subject = split_number(&rest[..rest.len() - after.len()]).1;
        let subject = subject.strip_suffix('\n').unwrap_or(subject);
        let mut text = text[1..].trim_end().strip_suffix(SIGNATURE)?;
        if let Some((above, id)) = text.rsplit_once(BASE).filter(|_| first) {
            if id.strip_suffix('\n').is_some_and(is_id) {
                text = above;
            }
        }
        let (body, patch) = text.split_at(patch_start(text.as_bytes()).unwrap_or(text.len()));
        let unguarded = body.strip_prefix(sender(before)?).and_then(|b| b.strip_prefix("\n\n")).unwrap_or(body);
        let title = decode_title(subject)?;
        let message = match (title.as_str(), unguarded) {
            ("", "") => String::new(),
            (title, "") => format!("{title}\n"),
            (title, body) => format!("{title}\n\n{body}"),
        };
        Some(Self { message, author: author(before), patch, before, after, subject, text: body })
    }

    /// The mail for `git am --keep`: with a stand-in for a message Git would cut or refuse.
    pub fn for_am(&self) -> String {
        let (title, body) = split_message(&self.message);
        let Self { before, after, subject, text, patch, .. } = self;
        let (subject, text) = if title.trim().is_empty() || is_cut(body) || reads_as_header(body) {
            ("-", "")
        } else {
            (*subject, *text)
        };
        format!("{before} {subject}\n{after}\n{text}{patch}\n\n")
    }
}

/// The parts of a patch, one per file.
pub fn files(patch: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive(|&b| b == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    starts.iter().enumerate().map(|(i, &s)| &patch[s..starts.get(i + 1).copied().unwrap_or(at)]).collect()
}

/// Whether text can hold this file's patch. Git cuts the function name of a hunk's first line anywhere, also
/// inside a character, and nothing reads it.
pub fn is_text(file: &[u8]) -> bool {
    let text = |b: &[u8]| std::str::from_utf8(b).is_ok_and(|s| !s.contains('\0'));
    text(file) || file.split(|&b| b == b'\n').all(|l| l.starts_with(b"@@ ") || text(l))
}

/// The header of a file's patch up to its `index` line, and the new content's id.
pub fn index_line(file: &[u8]) -> Option<(&str, &str)> {
    let at = file.windows(7).position(|w| w == b"\nindex ")? + 1;
    let end = at + file[at..].iter().position(|&b| b == b'\n')? + 1;
    let ids = std::str::from_utf8(&file[at + 6..end]).ok()?.split_whitespace().next()?;
    Some((std::str::from_utf8(&file[..end]).ok()?, ids.split_once("..")?.1))
}

/// `content` as Git's binary patch.
pub fn binary_patch(content: &[u8]) -> std::io::Result<String> {
    const DIGITS: &[u8; 85] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    zlib.write_all(content)?;
    let mut out = format!("GIT binary patch\nliteral {}\n", content.len());
    for line in zlib.finish()?.chunks(52) {
        let n = line.len() as u8;
        out.push(char::from(if n <= 26 { b'A' + n - 1 } else { b'a' + n - 27 }));
        for part in line.chunks(4) {
            let mut word = [0; 4];
            word[..part.len()].copy_from_slice(part);
            let word = u32::from_be_bytes(word);
            out.extend(
                [85u32.pow(4), 85u32.pow(3), 85 * 85, 85, 1].map(|p| char::from(DIGITS[(word / p % 85) as usize])),
            );
        }
        out.push('\n');
    }
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADERS: &str = "From 0123456789abcdef0123456789abcdef01234567 Mon Sep 17 00:00:00 2001\n\
        From: A <a@b.c>\nDate: Sun, 1 Jan 2023 00:00:00 +0000\nSubject: x\nMIME-Version: 1.0\n";
    const PATCH: &str = "---\n a | 1 +\n 1 file changed, 1 insertion(+)\n\ndiff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n---\n+x\n";

    #[test]
    fn a_message_comes_back_as_it_was() {
        let quoted = format!("t\n\nSee:\n{PATCH}and more\n");
        let mail = format!("t\n\n{HEADERS}\n---\n-- \nClipCode\n");
        for message in [
            "t\n",
            "",
            "t\n\nb\n",
            "  t \n",
            "t\n\n",
            "\nt\n",
            "\n\nb\n",
            "a\nb\n\nc\n",
            "t\n\nb \n\n\n",
            "修正 😀\n",
            "t\n\nDate: x\n",
            "t\n\nFrom: A <a@b.c>\n\nb\n",
            "t\n\n---\nafter\n",
            "t\n\nbase-commit: 12\n",
            "=?UTF-8?q?x?=\n",
            "[PATCH 1/2] t\n",
            &quoted,
            &mail,
        ] {
            let commit = Commit { headers: HEADERS, message, patch: PATCH, base: None };
            let Written { head, rest, .. } = commit.write(false).unwrap_or_else(|| panic!("{message:?}"));
            let text = format!("{head} [PATCH 1/2] {rest}");
            let read = Mail::parse(&text, false).unwrap();
            assert_eq!((read.message.as_str(), read.patch), (message, PATCH));
        }
        // Nothing tells this message's end from a patch.
        let commit = Commit { headers: HEADERS, message: &format!("t\n\n{PATCH}"), patch: "", base: None };
        assert!(commit.write(false).is_none());
        // Cut right below it, the text would look whole.
        let commit = Commit { message: "t\n\n-- \nOpenIDEA ClipCode\n", patch: PATCH, ..commit };
        assert!(commit.write(false).is_none());
    }

    #[test]
    fn an_author_is_read_as_git_wrote_it() {
        for (from, name) in [
            ("a@b.c <x@y.z>", "a@b.c"),
            ("\"A. \\\"B\\\" C\" <x@y.z>", "A. \"B\" C"),
            ("=?UTF-8?q?=E4=BF=AE=20A?= <x@y.z>", "修 A"),
        ] {
            let read = author(&format!("From 1\nFrom: {from}\nSubject:")).unwrap();
            assert_eq!(read, (name.to_string(), "x@y.z".to_string()));
        }
    }

    #[test]
    fn only_git_numbers_leave_a_subject() {
        let without_number = |s| split_number(s).1;
        assert_eq!(without_number("[PATCH 01/10] [FIX] a"), "[FIX] a");
        assert_eq!(without_number("[PATCH] Re: a"), "Re: a");
        assert_eq!(without_number("[TEAM 1/2] a"), "a");
        assert_eq!(without_number("[FIX] a"), "[FIX] a");
        assert_eq!(without_number("a [PATCH]"), "a [PATCH]");
        assert_eq!(split_number("[PATCH 00/11] cover").0, Some((0, 11)));
    }

    #[test]
    fn a_line_like_a_mail_start_needs_a_commit_id() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_mail_start(&format!("From {id} {MAIL_DATE}\r\n")));
        assert!(!is_mail_start("From abcdef0 here is the text\n"));
        assert!(!is_mail_start("From someone Mon Sep 17 00:00:00 2001\n"));
        assert!(!is_mail_start(&format!("From {id} \n")));
    }

    #[test]
    fn a_signature_is_told_from_a_removed_line() {
        for after in ["2.54.0\n\n", "my sig\nand more\n", "2.54.0\n\nregards"] {
            assert!(is_signed(&format!("+x\n-- \n{after}")), "{after}");
        }
        for after in ["+x\n", " x\n", "-x\n", "\n+x\n", "@@ -1 +1 @@\n", "diff --git a/c b/c\n", "\\ No newline\n", ""]
        {
            assert!(!is_signed(&format!("+x\n-- \n{after}")), "{after}");
        }
        assert!(!is_signed("+x\n--\nsig\n"));
    }
}
