/// Hold only a potential cue across provider chunks. Apply it with the next
/// visible text rather than changing expression at the end of the last word.
#[derive(Default)]
pub(super) struct Cues {
    tail: String,
    units: usize,
    pub changes: Vec<(usize, String)>,
    next: Option<String>,
    pub emotion: Option<String>,
}
impl Cues {
    pub fn clean(body: &str) -> (String, Vec<(usize, String)>) {
        let mut cues = Self::default();
        let text = cues.push(body);
        let changes = std::mem::take(&mut cues.changes);
        (text + &cues.finish(), changes)
    }

    pub fn push(&mut self, delta: &str) -> String {
        const PREFIX: &str = "[emotion:";
        let mut input = std::mem::take(&mut self.tail);
        input.push_str(delta);
        let mut rest = input.as_str();
        let mut out = String::new();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix(PREFIX) {
                let len = after
                    .bytes()
                    .take(33)
                    .take_while(u8::is_ascii_alphabetic)
                    .count();
                if len <= 32 && len == after.len() {
                    break;
                }
                if len <= 32 && after[len..].starts_with(']') {
                    self.next = Some(
                        match &after[..len] {
                            name @ ("happy" | "surprised" | "worried") => name,
                            _ => "neutral",
                        }
                        .into(),
                    );
                    rest = &after[len + 1..];
                    continue;
                }
            } else if PREFIX.starts_with(rest) {
                break;
            }
            let end = rest.as_bytes()[1..]
                .iter()
                .position(|b| *b == b'[')
                .map_or(rest.len(), |i| i + 1);
            let span = &rest[..end];
            if !span.trim().is_empty()
                && let Some(name) = self.next.as_deref()
            {
                self.changes.push((self.units, name.to_owned()));
                self.emotion = self.next.take();
            }
            // Browser offsets count UTF-16 units in the visible Markdown only.
            self.units += span.encode_utf16().count();
            out.push_str(span);
            rest = &rest[end..];
        }
        self.tail.push_str(rest);
        out
    }
    pub fn finish(self) -> String {
        if self.tail.starts_with("[emotion:") {
            String::new()
        } else {
            self.tail
        }
    }
}
#[test]
fn emotion_chunks() {
    let input =
        "Проверил: [emotion:surprised]ой! [emotion:happy]готово[emotion:neutral]. [link](url) [";
    for (i, _) in input.char_indices() {
        let mut cues = Cues::default();
        let first = cues.push(&input[..i]);
        assert!(!first.contains("[em"));
        let second = cues.push(&input[i..]);
        assert_eq!(cues.emotion.as_deref(), Some("neutral"));
        assert_eq!(cues.changes, Cues::clean(input).1);
        assert_eq!(
            first + &second + &cues.finish(),
            "Проверил: ой! готово. [link](url) ["
        );
    }
    let mut cues = Cues::default();
    assert_eq!(cues.push("[emotion:worried]а[emotion:happy]"), "а");
    assert_eq!(cues.emotion.as_deref(), Some("worried"));
    assert_eq!(cues.push("б[emotion:sur"), "б");
    assert_eq!(cues.emotion.as_deref(), Some("happy"));
    assert!(cues.finish().is_empty());
}
