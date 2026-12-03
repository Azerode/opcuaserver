//! A small Rust lexer: masks comments, strings and character literals,
//! then finds items and functions by matching braces.

pub(crate) fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

pub(crate) fn mask(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let mut i = 0;
    while i < src.len() {
        match masked_span_end(src, i) {
            Some(end) => {
                let end = end.min(src.len());
                for c in &mut out[i..end] {
                    if *c != b'\n' {
                        *c = b' ';
                    }
                }
                i = end.max(i + 1);
            }
            None => i += 1,
        }
    }
    out
}

/// End of the comment or literal starting at `i`, if one starts there.
/// A lifetime (`'a`) is not a literal.
fn masked_span_end(src: &[u8], i: usize) -> Option<usize> {
    let n = src.len();
    if src[i..].starts_with(b"//") {
        return Some(find(src, b"\n", i).unwrap_or(n));
    }
    if src[i..].starts_with(b"/*") {
        return Some(block_comment_end(src, i));
    }
    if let Some((hashes, body)) = raw_string_start(src, i) {
        let mut end = vec![b'"'];
        end.extend(std::iter::repeat_n(b'#', hashes));
        return Some(find(src, &end, body).map_or(n, |j| j + end.len()));
    }
    match src[i] {
        b'"' => Some(string_end(src, i)),
        b'\'' => char_literal_end(src, i),
        _ => None,
    }
}

/// End of the (possibly nested) block comment starting at `i`.
fn block_comment_end(src: &[u8], i: usize) -> usize {
    let (mut depth, mut j) = (1, i + 2);
    while j < src.len() && depth > 0 {
        if src[j..].starts_with(b"/*") {
            depth += 1;
            j += 2;
        } else if src[j..].starts_with(b"*/") {
            depth -= 1;
            j += 2;
        } else {
            j += 1;
        }
    }
    j
}

/// End of the string literal starting at `i`, past its closing quote.
fn string_end(src: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < src.len() && src[j] != b'"' {
        j += if src[j] == b'\\' { 2 } else { 1 };
    }
    j + 1
}

/// End of the char literal starting at `i` ('a', '\n', '\u{1F600}', 'é');
/// `None` for a lifetime ('a).
fn char_literal_end(src: &[u8], i: usize) -> Option<usize> {
    let n = src.len();
    if i + 1 < n && src[i + 1] == b'\\' {
        return Some(find(src, b"'", i + 3).unwrap_or(n) + 1);
    }
    if i + 2 < n && src[i + 2] == b'\'' {
        return Some(i + 3);
    }
    multibyte_char_literal(src, i).map(|len| i + len)
}

/// `'é'`: a char literal whose character takes several UTF-8 bytes.
pub(crate) fn multibyte_char_literal(src: &[u8], i: usize) -> Option<usize> {
    let first = *src.get(i + 1)?;
    let len = match first {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => return None,
    };
    (src.get(i + 1 + len) == Some(&b'\'')).then_some(len + 2)
}

/// At `r"`, `r#"`, `br"`…: the number of `#` and the start of the body.
pub(crate) fn raw_string_start(src: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident(src[i - 1]) {
        return None;
    }
    let mut j = i;
    if src.get(j) == Some(&b'b') {
        j += 1;
    }
    if src.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let hashes = src[j..].iter().take_while(|&&c| c == b'#').count();
    j += hashes;
    (src.get(j) == Some(&b'"')).then_some((hashes, j + 1))
}

pub(crate) fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

pub(crate) fn rfind(hay: &[u8], needle: &[u8], end: usize) -> Option<usize> {
    hay[..end.min(hay.len())].windows(needle.len()).rposition(|w| w == needle)
}

pub(crate) fn match_brace(m: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (k, &c) in m.iter().enumerate().skip(open) {
        if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        }
    }
    None
}

pub(crate) fn skip_ws(m: &[u8], mut i: usize) -> usize {
    while i < m.len() && m[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// `kw` at `i`, followed by a non-identifier character: the end of it.
pub(crate) fn keyword(m: &[u8], i: usize, kw: &str) -> Option<usize> {
    let end = i + kw.len();
    (m.get(i..end) == Some(kw.as_bytes()) && m.get(end).is_none_or(|&c| !is_ident(c))).then_some(end)
}

pub(crate) fn ident(m: &[u8], i: usize) -> Option<(usize, &str)> {
    let first = *m.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let end = i + m[i..].iter().take_while(|&&c| is_ident(c)).count();
    Some((end, std::str::from_utf8(&m[i..end]).ok()?))
}

/// Start of every line, then past its indentation and an optional
/// visibility (`pub`, `pub(crate)`…): the position of the item keyword.
pub(crate) fn item_starts(m: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    std::iter::once(0).chain(m.iter().enumerate().filter(|(_, &c)| c == b'\n').map(|(k, _)| k + 1)).map(|line| {
        let mut i = line;
        while i < m.len() && (m[i] == b' ' || m[i] == b'\t') {
            i += 1;
        }
        let indented = i;
        if let Some(mut j) = keyword(m, i, "pub") {
            if m.get(j) == Some(&b'(') {
                j = find(m, b")", j).map_or(m.len(), |k| k + 1);
            }
            let k = skip_ws(m, j);
            if k > j {
                i = k;
            }
        }
        (indented, i)
    })
}

pub(crate) struct Scope {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
    pub(crate) test: bool,
}

/// Every `impl` and `mod` block, with the type or module name.
pub(crate) fn scopes(m: &[u8]) -> Vec<Scope> {
    let mut out = Vec::new();
    for (line, i) in item_starts(m) {
        let mut i = i;
        if let Some(j) = keyword(m, i, "unsafe") {
            i = skip_ws(m, j);
        }
        if let Some(j) = keyword(m, i, "impl") {
            let Some(open) = m[j..].iter().position(|&c| c == b'{' || c == b';').map(|p| p + j) else { continue };
            if m[open] != b'{' {
                continue;
            }
            // `impl<T> Trait for Type<T>` -> Type ; `impl<'a> Reader<'a>` -> Reader
            let mut header = String::from_utf8_lossy(&m[j..open]).into_owned();
            if let Some(p) = header.find(" for ") {
                header = header[p + 5..].to_string();
            }
            let trimmed = header.trim_start();
            if trimmed.starts_with('<') {
                header = trimmed.find('>').map_or(String::new(), |p| trimmed[p + 1..].to_string());
            }
            let name = header
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .find(|w| w.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
                .unwrap_or("")
                .to_string();
            if let Some(end) = match_brace(m, open) {
                out.push(Scope { start: open, end, name, test: false });
            }
        } else if let Some(j) = keyword(m, i, "mod") {
            let k = skip_ws(m, j);
            if k == j {
                continue;
            }
            let Some((e, name)) = ident(m, k) else { continue };
            let open = skip_ws(m, e);
            if m.get(open) != Some(&b'{') {
                continue;
            }
            let test = cfg_test_before(&m[line.saturating_sub(200)..line]);
            if let Some(end) = match_brace(m, open) {
                out.push(Scope { start: open, end, name: name.to_string(), test });
            }
        }
    }
    out
}

/// The attributes just before an item include `#[cfg(test)]`.
pub(crate) fn cfg_test_before(before: &[u8]) -> bool {
    let mut b = before;
    loop {
        while b.last().is_some_and(u8::is_ascii_whitespace) {
            b = &b[..b.len() - 1];
        }
        if b.ends_with(b"#[cfg(test)]") {
            return true;
        }
        if !b.ends_with(b"]") {
            return false;
        }
        let Some(k) = rfind(b, b"#[", b.len()) else { return false };
        if b[k + 2..b.len() - 1].contains(&b']') {
            return false;
        }
        b = &b[..k];
    }
}

/// `(body_open, body_close)` of the function `qual::name`.
pub(crate) fn find_fn(src: &str, qual: &[String], name: &str) -> Result<(usize, usize), String> {
    let m = mask(src.as_bytes());
    let sc = scopes(&m);
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = find(&m, b"fn", from) {
        from = pos + 2;
        if pos > 0 && is_ident(m[pos - 1]) {
            continue;
        }
        let k = skip_ws(&m, pos + 2);
        if k == pos + 2 || keyword(&m, k, name).is_none() {
            continue;
        }
        let mut enclosing: Vec<&Scope> = sc.iter().filter(|s| s.start < pos && pos < s.end).collect();
        enclosing.sort_by_key(|s| s.start);
        // Test code is skipped, unless the target names its test module
        // (an exercise that asks to write a test).
        if enclosing.iter().any(|s| s.test) && !qual.iter().any(|q| q == "tests") {
            continue;
        }
        let path: Vec<String> = enclosing.iter().map(|s| s.name.clone()).collect();
        if !qual.is_empty() && (path.len() < qual.len() || path[path.len() - qual.len()..] != *qual) {
            continue;
        }
        let k = signature_end(&m, k + name.len());
        if k >= m.len() || m[k] == b';' {
            continue;
        }
        let close = match_brace(&m, k).ok_or("unbalanced braces")?;
        found.push((k, close, path));
    }
    pick_one(found, qual.is_empty(), name)
}

/// Position of the first `{` or `;` outside parentheses and brackets from
/// `k`: where a function signature ends.
fn signature_end(m: &[u8], mut k: usize) -> usize {
    let mut depth = 0i32;
    while k < m.len() {
        match m[k] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' | b';' if depth == 0 => break,
            _ => {}
        }
        k += 1;
    }
    k
}

/// The single match among `found` (body start, body end, enclosing path).
/// An unqualified name prefers the free function of the file.
fn pick_one(
    mut found: Vec<(usize, usize, Vec<String>)>,
    unqualified: bool,
    name: &str,
) -> Result<(usize, usize), String> {
    if found.is_empty() {
        return Err("function not found".into());
    }
    if found.len() > 1 && unqualified {
        let top: Vec<_> = found.iter().filter(|f| f.2.is_empty()).cloned().collect();
        if top.len() == 1 {
            found = top;
        }
    }
    if found.len() > 1 {
        let paths: Vec<String> = found
            .iter()
            .map(|f| f.2.iter().cloned().chain([name.to_string()]).collect::<Vec<_>>().join("::"))
            .collect();
        return Err(format!("ambiguous, add a qualifier (candidates: {})", paths.join(", ")));
    }
    Ok((found[0].0, found[0].1))
}

pub(crate) fn parse_target(t: &str) -> (String, Vec<String>, String) {
    let (path, rest) = t.split_once("::").unwrap_or((t, ""));
    let mut parts: Vec<String> = rest.split("::").map(str::to_string).collect();
    let name = parts.pop().unwrap_or_default();
    (path.to_string(), parts, name)
}

pub(crate) fn line_of(src: &str, pos: usize) -> usize {
    src.as_bytes()[..pos].iter().filter(|&&c| c == b'\n').count() + 1
}

// --------------------------------------------------------------------------
