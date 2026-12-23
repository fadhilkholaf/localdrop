/// Leaves room under the common 255-unit limit for a " (12)" counter or a temporary suffix.
const MAX_BYTES: usize = 200;
const MAX_EXTENSION_BYTES: usize = 20;
const FALLBACK: &str = "file";

/// Turns an untrusted name into a single, safe path component.
///
/// The rules are the same on every platform (Windows being the strictest), so a name that is
/// accepted on Linux is still valid when the file is later copied to Windows.
pub fn sanitize_filename(untrusted: &str) -> String {
    let last_component = untrusted.rsplit(['/', '\\']).next().unwrap_or_default();

    let cleaned: String = last_component
        .chars()
        .filter(|c| !c.is_control() && !is_invisible_or_bidi(*c))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();

    let truncated = truncate_keeping_extension(trim_edges(&cleaned));
    // Truncation can expose a new trailing dot or space.
    let name = trim_edges(&truncated);

    if name.is_empty() {
        FALLBACK.to_owned()
    } else if is_windows_reserved(name) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

/// Windows silently drops trailing dots and spaces, which would change the name we checked.
fn trim_edges(name: &str) -> &str {
    name.trim_start().trim_end_matches(|c: char| c == '.' || c.is_whitespace())
}

/// Characters that can make a name display as something it is not, e.g. `exe.gpj` as `jpg.exe`.
fn is_invisible_or_bidi(c: char) -> bool {
    matches!(c,
        '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

/// Device names are reserved whatever the extension: `NUL.txt` still opens the NUL device.
fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let Some(digit) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) else {
        return false;
    };
    let mut chars = digit.chars();
    matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

fn truncate_keeping_extension(name: &str) -> String {
    if name.len() <= MAX_BYTES {
        return name.to_owned();
    }
    let extension = name
        .rfind('.')
        .filter(|&dot| dot > 0)
        .map(|dot| &name[dot..])
        .filter(|ext| ext.len() <= MAX_EXTENSION_BYTES)
        .unwrap_or_default();
    let mut end = MAX_BYTES - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(input: &str, expected: &str) {
        assert_eq!(sanitize_filename(input), expected, "input: {input:?}");
    }

    #[test]
    fn keeps_ordinary_names() {
        for name in ["photo.jpg", "My Report (final).pdf", "архив.tar.gz", "写真 📷.png", ".bashrc", "a.b.c"] {
            check(name, name);
        }
    }

    #[test]
    fn removes_path_traversal() {
        check("../../etc/passwd", "passwd");
        check(r"..\..\Windows\System32\evil.dll", "evil.dll");
        check(r"C:\Users\me\secret.txt", "secret.txt");
        check("/absolute/file.txt", "file.txt");
        check(r"\\server\share\x.txt", "x.txt");
        check(r"a/b\..\c.txt", "c.txt");
        for name in ["", ".", "..", "...", "../", r"..\", "/", " . . "] {
            check(name, "file");
        }
    }

    #[test]
    fn neutralizes_windows_reserved_names() {
        check("CON", "_CON");
        check("nul.txt", "_nul.txt");
        check("NUL .txt", "_NUL .txt");
        check("aux.tar.gz", "_aux.tar.gz");
        check("Com1", "_Com1");
        check("LPT9.log", "_LPT9.log");
        check("COM¹.txt", "_COM¹.txt");
        check("CONIN$", "_CONIN$");
        check("NUL. ", "_NUL");
        for name in ["console.txt", "COM10", "COMx", "nully", "LPT"] {
            check(name, name);
        }
    }

    #[test]
    fn replaces_or_removes_unsafe_characters() {
        check(r#"a<b>c:d"e|f?g*.txt"#, "a_b_c_d_e_f_g_.txt");
        check("file.txt:hidden", "file.txt_hidden");
        check("a\0b\r\nc\u{7f}.txt", "abc.txt");
        check("photo\u{202E}gpj.exe", "photogpj.exe");
    }

    #[test]
    fn trims_trailing_dots_and_spaces() {
        check("name.txt. . ", "name.txt");
        check("  name.txt", "name.txt");
    }

    #[test]
    fn limits_length_without_splitting_characters() {
        let long = sanitize_filename(&format!("{}.jpeg", "é".repeat(500)));
        assert!(long.len() <= MAX_BYTES && long.ends_with("é.jpeg"));
        assert!(sanitize_filename(&"漢".repeat(500)).len() <= MAX_BYTES);
        assert!(sanitize_filename(&format!("a.{}", "x".repeat(500))).len() <= MAX_BYTES);
    }

    #[test]
    fn is_idempotent() {
        for name in ["../x", "NUL", "a:b. ", &"y. ".repeat(200)] {
            let once = sanitize_filename(name);
            assert_eq!(sanitize_filename(&once), once);
        }
    }
}
