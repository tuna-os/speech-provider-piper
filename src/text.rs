// SPDX-License-Identifier: GPL-3.0-or-later
//
// Turns an utterance (plain text or SSML) into a flat list of pieces the
// synthesis loop can work through one by one: sentences to synthesize (with
// their character range in the original utterance, for sentence events),
// SSML marks to report, and breaks to render as silence.
//
// libpiper itself only takes plain text, so SSML is interpreted here. The
// supported subset matches the features advertised in voices.rs.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Text to synthesize. `start..end` is the range in the original
    /// utterance, in characters (Unicode scalar values).
    Sentence { text: String, start: u32, end: u32 },
    /// An SSML `<mark name="..."/>`, at character `pos` of the utterance.
    Mark { name: String, pos: u32 },
    /// An SSML `<break/>`, in milliseconds.
    Break { ms: u32 },
}

/// A stretch of output text built from one or more source fragments, with
/// enough bookkeeping to map an output range back to the source.
#[derive(Default)]
struct Run {
    text: String,
    // (byte offset in `text`, source char start, source char end, verbatim)
    frags: Vec<(usize, u32, u32, bool)>,
}

impl Run {
    fn push(&mut self, out: &str, src_start: u32, src_end: u32, verbatim: bool) {
        if out.is_empty() {
            return;
        }
        self.frags.push((self.text.len(), src_start, src_end, verbatim));
        self.text.push_str(out);
    }

    /// Map a byte offset in `text` to a char offset in the source.
    fn src_pos(&self, byte: usize, is_end: bool) -> u32 {
        let idx = match self.frags.binary_search_by(|f| f.0.cmp(&byte)) {
            Ok(i) => i,
            Err(0) => 0,
            Err(i) => i - 1,
        };
        let Some(&(off, s, e, verbatim)) = self.frags.get(idx) else {
            return 0;
        };
        if is_end && byte == off && idx > 0 {
            // end exactly at a fragment boundary: end of previous fragment
            return self.frags[idx - 1].2;
        }
        if verbatim {
            let chars = self.text[off..byte.min(self.text.len())].chars().count() as u32;
            (s + chars).min(e)
        } else if is_end {
            e
        } else {
            s
        }
    }

    fn flush(&mut self, out: &mut Vec<Piece>) {
        for (a, b) in split_sentences(&self.text) {
            let sentence = self.text[a..b].trim();
            if sentence.is_empty() || !sentence.chars().any(|c| c.is_alphanumeric()) {
                continue;
            }
            out.push(Piece::Sentence {
                text: sentence.to_string(),
                start: self.src_pos(a, false),
                end: self.src_pos(b, true),
            });
        }
        *self = Run::default();
    }
}

fn is_terminator(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '…' | '。' | '！' | '？' | '؟' | '।')
}

fn is_closer(c: char) -> bool {
    matches!(c, '"' | '\'' | ')' | ']' | '}' | '”' | '’' | '»' | '」' | '』')
}

/// Split text into sentences, returning byte ranges. A sentence ends at a
/// terminator (plus closing quotes/brackets) followed by whitespace, or at a
/// line break. CJK terminators end a sentence even without whitespace.
pub fn split_sentences(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (pos, c) = chars[i];
        if c == '\n' {
            if pos > start {
                out.push((start, pos));
            }
            start = pos + 1;
            i += 1;
            continue;
        }
        if is_terminator(c) {
            let mut j = i + 1;
            while j < chars.len() && (is_terminator(chars[j].1) || is_closer(chars[j].1)) {
                j += 1;
            }
            let cjk = matches!(c, '。' | '！' | '？');
            let at_end = j >= chars.len();
            if at_end || cjk || chars[j].1.is_whitespace() {
                let end = if at_end { text.len() } else { chars[j].0 };
                out.push((start, end));
                start = end;
                i = j;
                continue;
            }
        }
        i += 1;
    }
    if start < text.len() {
        out.push((start, text.len()));
    }
    out
}

/// Plain text: just sentences.
pub fn plain(text: &str) -> Vec<Piece> {
    let mut run = Run::default();
    run.push(text, 0, text.chars().count() as u32, true);
    let mut out = Vec::new();
    run.flush(&mut out);
    out
}

fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
}

fn break_ms(e: &BytesStart) -> u32 {
    if let Some(t) = attr(e, b"time") {
        let t = t.trim();
        let (num, scale) = if let Some(v) = t.strip_suffix("ms") {
            (v, 1.0)
        } else if let Some(v) = t.strip_suffix('s') {
            (v, 1000.0)
        } else {
            (t, 1.0)
        };
        if let Ok(v) = num.trim().parse::<f64>() {
            return (v * scale).clamp(0.0, 10_000.0) as u32;
        }
    }
    match attr(e, b"strength").as_deref() {
        Some("none") => 0,
        Some("x-weak") => 100,
        Some("weak") => 200,
        Some("strong") => 750,
        Some("x-strong") => 1200,
        _ => 400, // "medium" or unspecified
    }
}

/// Spell out characters so espeak reads them one by one ("abc" -> "a b c").
fn spell(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Read a telephone number digit by digit, pausing at separators.
fn telephone(text: &str) -> String {
    let mut groups: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() || c == '+' {
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push(if c == '+' { '+' } else { c });
        } else if !cur.is_empty() {
            groups.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups.join(", ")
}

#[derive(Clone, Copy, PartialEq)]
enum Transform {
    None,
    Spell,
    Telephone,
    Skip,
}

/// Parse SSML. Falls back to stripping tags if the markup is not well formed.
pub fn ssml(source: &str) -> Vec<Piece> {
    match parse_ssml(source) {
        Some(p) => p,
        None => plain(&strip_tags(source)),
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    quick_xml::escape::unescape(&out)
        .map(|c| c.into_owned())
        .unwrap_or(out)
}

fn parse_ssml(source: &str) -> Option<Vec<Piece>> {
    // byte offset -> char offset
    let char_at = |byte: usize| source[..byte.min(source.len())].chars().count() as u32;
    let mut reader = Reader::from_str(source);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut run = Run::default();
    // stack of transforms for nested say-as/sub; sub replaces its content
    let mut stack: Vec<(Vec<u8>, Transform, Option<String>)> = Vec::new();
    let mut pending: Option<(String, u32, u32)> = None; // text collected under a transform
    let mut last = 0usize;

    loop {
        let ev = reader.read_event().ok()?;
        let pos = reader.buffer_position() as usize;
        let (ev_start, ev_end) = (last, pos);
        last = pos;
        match ev {
            Event::Eof => break,
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_vec();
                match name.as_slice() {
                    b"s" | b"p" | b"speak" => run.flush(&mut out),
                    _ => {}
                }
                let transform = match name.as_slice() {
                    b"say-as" => match attr(&e, b"interpret-as").as_deref() {
                        Some("characters") | Some("spell-out") | Some("tts:char")
                        | Some("letters") => Transform::Spell,
                        Some("telephone") => Transform::Telephone,
                        _ => Transform::None,
                    },
                    b"sub" => Transform::Skip,
                    // content of <phoneme> is the text fallback; <audio> content
                    // is the fallback when audio is unavailable: speak both.
                    _ => Transform::None,
                };
                if transform != Transform::None {
                    pending = Some((String::new(), char_at(ev_start), 0));
                }
                let alias = if name.as_slice() == b"sub" {
                    attr(&e, b"alias")
                } else {
                    None
                };
                stack.push((name, transform, alias));
            }
            Event::End(e) => {
                let name = e.local_name().as_ref().to_vec();
                if let Some((open, transform, alias)) = stack.pop() {
                    if open != name {
                        return None;
                    }
                    if transform != Transform::None {
                        if let Some((text, s, _)) = pending.take() {
                            let out_text = match transform {
                                Transform::Spell => spell(&text),
                                Transform::Telephone => telephone(&text),
                                Transform::Skip => alias.unwrap_or_default(),
                                Transform::None => text,
                            };
                            run.push(&format!(" {out_text} "), s, char_at(ev_end), false);
                        }
                    }
                }
                match name.as_slice() {
                    b"s" | b"p" | b"speak" => run.flush(&mut out),
                    _ => {}
                }
            }
            Event::Empty(e) => match e.local_name().as_ref() {
                b"mark" => {
                    run.flush(&mut out);
                    if let Some(name) = attr(&e, b"name") {
                        out.push(Piece::Mark { name, pos: char_at(ev_start) });
                    }
                }
                b"break" => {
                    run.flush(&mut out);
                    let ms = break_ms(&e);
                    if ms > 0 {
                        out.push(Piece::Break { ms });
                    }
                }
                b"sub" => {
                    if let Some(alias) = attr(&e, b"alias") {
                        run.push(&format!(" {alias} "), char_at(ev_start), char_at(ev_end), false);
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                let raw = std::str::from_utf8(t.as_ref()).ok()?;
                let text = quick_xml::escape::unescape(raw).ok()?.into_owned();
                if let Some((buf, _, _)) = pending.as_mut() {
                    buf.push_str(&text);
                } else {
                    // verbatim only if unescaping did not change lengths
                    let verbatim = text.len() == raw.len();
                    run.push(&text, char_at(ev_start), char_at(ev_end), verbatim);
                }
            }
            Event::CData(t) => {
                let text = String::from_utf8_lossy(t.as_ref()).into_owned();
                run.push(&text, char_at(ev_start), char_at(ev_end), false);
            }
            Event::GeneralRef(r) => {
                // quick-xml >= 0.38 reports entity references separately
                let raw = format!("&{};", std::str::from_utf8(r.as_ref()).ok()?);
                let text = quick_xml::escape::unescape(&raw).ok()?.into_owned();
                if let Some((buf, _, _)) = pending.as_mut() {
                    buf.push_str(&text);
                } else {
                    run.push(&text, char_at(ev_start), char_at(ev_end), false);
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return None;
    }
    run.flush(&mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentences(p: &[Piece]) -> Vec<&str> {
        p.iter()
            .filter_map(|p| match p {
                Piece::Sentence { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn splits_sentences() {
        let p = plain("Hello world. How are you? Fine!  Version 1.5 is out.");
        assert_eq!(
            sentences(&p),
            vec!["Hello world.", "How are you?", "Fine!", "Version 1.5 is out."]
        );
    }

    #[test]
    fn plain_ranges_are_char_offsets() {
        let text = "Ça va. Très bien.";
        let p = plain(text);
        let Piece::Sentence { start, end, .. } = &p[1] else { panic!() };
        let s: String = text.chars().skip(*start as usize).take((*end - *start) as usize).collect();
        assert_eq!(s.trim(), "Très bien.");
    }

    #[test]
    fn newline_splits() {
        assert_eq!(sentences(&plain("File\nEdit\n\nView")), vec!["File", "Edit", "View"]);
    }

    #[test]
    fn punctuation_only_is_skipped() {
        assert!(sentences(&plain(" ... ")).is_empty());
    }

    #[test]
    fn speechd_index_marks() {
        // What speech-dispatcher sends to its modules
        let src = "<speak>Hello world.<mark name=\"__spd_0\"/> Second one.<mark name=\"__spd_1\"/></speak>";
        let p = ssml(src);
        assert_eq!(p.len(), 4);
        assert_eq!(sentences(&p), vec!["Hello world.", "Second one."]);
        assert!(matches!(&p[1], Piece::Mark { name, .. } if name == "__spd_0"));
        assert!(matches!(&p[3], Piece::Mark { name, .. } if name == "__spd_1"));
        let Piece::Sentence { start, end, .. } = &p[0] else { panic!() };
        let s: String = src.chars().skip(*start as usize).take((*end - *start) as usize).collect();
        assert_eq!(s, "Hello world.");
    }

    #[test]
    fn say_as_sub_break_entities() {
        let p = ssml(
            "<speak>Call <say-as interpret-as=\"telephone\">555-1234</say-as> or \
             <sub alias=\"World Wide Web\">WWW</sub>. Spell <say-as interpret-as=\"characters\">abc</say-as>.\
             <break time=\"300ms\"/>Tom &amp; Jerry.</speak>",
        );
        assert_eq!(
            sentences(&p),
            vec![
                "Call  5 5 5, 1 2 3 4  or  World Wide Web .",
                "Spell  a b c .",
                "Tom & Jerry."
            ]
        );
        assert!(p.contains(&Piece::Break { ms: 300 }));
    }

    #[test]
    fn malformed_ssml_falls_back_to_text() {
        assert_eq!(sentences(&ssml("<speak>Hello <b>there.</speak>")), vec!["Hello  there."]);
    }

    #[test]
    fn inline_tags_do_not_split_sentences() {
        assert_eq!(
            sentences(&ssml("<speak>This is <emphasis>very</emphasis> good.</speak>")),
            vec!["This is very good."]
        );
    }
}
