//! A small Rust lexer for the tests that read source text: it drops comments (doc comments
//! included) and keeps identifiers, punctuation and the decoded value of string literals.
#![allow(dead_code, missing_docs)]

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Ident(String),
    /// `::` is one token; every other punctuation mark is one character.
    Punct(String),
    /// A string or byte-string literal, escapes decoded, as bytes.
    Str(Vec<u8>),
    /// A character, byte or numeric literal, or a lifetime: never of interest.
    Other,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Reads an escape that starts at `s[i]` (the backslash); returns the next index.
fn escape(s: &[char], mut i: usize, out: &mut Vec<u8>) -> usize {
    i += 1;
    let Some(&c) = s.get(i) else { return i };
    let simple = match c {
        'n' => Some(b'\n'),
        'r' => Some(b'\r'),
        't' => Some(b'\t'),
        '0' => Some(0),
        '\\' => Some(b'\\'),
        '"' => Some(b'"'),
        '\'' => Some(b'\''),
        _ => None,
    };
    if let Some(b) = simple {
        out.push(b);
        return i + 1;
    }
    match c {
        'x' => {
            let hex: String = s[i + 1..i + 3].iter().collect();
            out.push(u8::from_str_radix(&hex, 16).expect("\\x escape"));
            i + 3
        }
        'u' => {
            let end = i + s[i..].iter().position(|&c| c == '}').expect("\\u escape");
            let hex: String = s[i + 2..end].iter().filter(|&&c| c != '_').collect();
            let ch = char::from_u32(u32::from_str_radix(&hex, 16).expect("\\u digits"))
                .expect("scalar value");
            out.extend_from_slice(ch.to_string().as_bytes());
            end + 1
        }
        // A backslash at the end of a line skips the newline and the leading whitespace.
        '\n' => {
            while s.get(i).is_some_and(|c| c.is_whitespace()) {
                i += 1;
            }
            i
        }
        _ => i + 1,
    }
}

#[allow(clippy::too_many_lines)] // one flat scanner
pub fn lex(source: &str) -> Vec<Token> {
    let s: Vec<char> = source.replace("\r\n", "\n").chars().collect();
    let at = |i: usize| s.get(i).copied().unwrap_or('\0');
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(i + 1) == '/' {
            while i < s.len() && s[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            let mut depth = 0;
            while i < s.len() {
                if at(i) == '/' && at(i + 1) == '*' {
                    depth += 1;
                    i += 2;
                } else if at(i) == '*' && at(i + 1) == '/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if c == '"' {
            let mut v = Vec::new();
            i += 1;
            while i < s.len() && s[i] != '"' {
                if s[i] == '\\' {
                    i = escape(&s, i, &mut v);
                } else {
                    v.extend_from_slice(s[i].to_string().as_bytes());
                    i += 1;
                }
            }
            i += 1;
            out.push(Token::Str(v));
        } else if c == '\'' {
            // A character literal or a lifetime.
            if at(i + 1) == '\\' {
                i += 3;
                while i < s.len() && s[i] != '\'' {
                    i += 1;
                }
                i += 1;
            } else if at(i + 2) == '\'' {
                i += 3;
            } else {
                i += 1;
                while is_ident(at(i)) {
                    i += 1;
                }
            }
            out.push(Token::Other);
        } else if is_ident(c) {
            let start = i;
            while is_ident(at(i)) {
                i += 1;
            }
            let word: String = s[start..i].iter().collect();
            let hashes = s[i..].iter().take_while(|&&c| c == '#').count();
            if matches!(word.as_str(), "r" | "br" | "cr") && at(i + hashes) == '"' {
                // Raw string: ends at a quote followed by the same number of hashes.
                let body = i + hashes + 1;
                let mut end = body;
                while end < s.len() && !(s[end] == '"' && (1..=hashes).all(|k| at(end + k) == '#'))
                {
                    end += 1;
                }
                let v: String = s[body..end.min(s.len())].iter().collect();
                out.push(Token::Str(v.into_bytes()));
                i = end + 1 + hashes;
            } else if matches!(word.as_str(), "b" | "c") && matches!(at(i), '"' | '\'') {
                // The prefix of a byte string or byte: the literal is read on the next turn.
            } else if c.is_ascii_digit() {
                out.push(Token::Other);
            } else {
                out.push(Token::Ident(word));
            }
        } else if c == ':' && at(i + 1) == ':' {
            out.push(Token::Punct("::".to_owned()));
            i += 2;
        } else {
            out.push(Token::Punct(c.to_string()));
            i += 1;
        }
    }
    out
}
