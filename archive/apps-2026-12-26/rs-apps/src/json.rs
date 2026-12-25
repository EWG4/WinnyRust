//! Reads JSON, as far as answers from the internet need it.

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

static NULL: Json = Json::Null;

impl Json {
    pub fn parse(text: &str) -> Option<Self> {
        let mut reader = Reader { bytes: text.as_bytes(), at: 0, depth: 0 };
        let value = reader.value()?;
        reader.space();
        (reader.at == text.len()).then_some(value)
    }

    /// `Null` if there is none.
    pub fn get(&self, name: &str) -> &Self {
        match self {
            Self::Object(fields) => {
                fields.iter().find(|(known, _)| known == name).map_or(&NULL, |(_, value)| value)
            }
            _ => &NULL,
        }
    }

    pub fn list(&self) -> &[Self] {
        if let Self::List(list) = self { list } else { &[] }
    }

    pub fn number(&self) -> Option<f64> {
        if let Self::Number(value) = self { Some(*value) } else { None }
    }

    pub fn text(&self) -> &str {
        if let Self::Text(text) = self { text } else { "" }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl Reader<'_> {
    fn space(&mut self) {
        while self.bytes.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn eat(&mut self, wanted: u8) -> Option<()> {
        self.space();
        (self.bytes.get(self.at) == Some(&wanted)).then(|| self.at += 1)
    }

    fn word(&mut self, word: &str, value: Json) -> Option<Json> {
        self.bytes[self.at..].starts_with(word.as_bytes()).then(|| {
            self.at += word.len();
            value
        })
    }

    fn value(&mut self) -> Option<Json> {
        self.space();
        self.depth += 1;
        if self.depth > 100 {
            return None;
        }
        let value = match *self.bytes.get(self.at)? {
            b'{' => {
                self.at += 1;
                let mut fields = Vec::new();
                while self.eat(b'}').is_none() {
                    if !fields.is_empty() {
                        self.eat(b',')?;
                    }
                    self.space();
                    let name = self.string()?;
                    self.eat(b':')?;
                    fields.push((name, self.value()?));
                }
                Json::Object(fields)
            }
            b'[' => {
                self.at += 1;
                let mut list = Vec::new();
                while self.eat(b']').is_none() {
                    if !list.is_empty() {
                        self.eat(b',')?;
                    }
                    list.push(self.value()?);
                }
                Json::List(list)
            }
            b'"' => Json::Text(self.string()?),
            b't' => self.word("true", Json::Bool(true))?,
            b'f' => self.word("false", Json::Bool(false))?,
            b'n' => self.word("null", Json::Null)?,
            _ => {
                let start = self.at;
                let part =
                    |byte: &u8| matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E');
                while self.bytes.get(self.at).is_some_and(part) {
                    self.at += 1;
                }
                let text = std::str::from_utf8(&self.bytes[start..self.at]).ok()?;
                Json::Number(text.parse().ok()?)
            }
        };
        self.depth -= 1;
        Some(value)
    }

    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut units = Vec::new();
        loop {
            let byte = *self.bytes.get(self.at)?;
            self.at += 1;
            let plain = match byte {
                b'"' => return String::from_utf8(units).ok(),
                b'\\' => {
                    let sign = *self.bytes.get(self.at)?;
                    self.at += 1;
                    match sign {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' | b'f' => ' ',
                        b'u' => {
                            let high = self.unit()?;
                            if (0xd800..0xdc00).contains(&high) {
                                self.eat(b'\\')?;
                                self.eat(b'u')?;
                                let low = self.unit()?;
                                char::decode_utf16([high, low]).next()?.ok()?
                            } else {
                                char::from_u32(high.into())?
                            }
                        }
                        other => char::from(other),
                    }
                }
                _ => {
                    units.push(byte);
                    continue;
                }
            };
            units.extend(plain.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }

    fn unit(&mut self) -> Option<u16> {
        let text = self.bytes.get(self.at..self.at + 4)?;
        self.at += 4;
        u16::from_str_radix(std::str::from_utf8(text).ok()?, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_servers_send() {
        let json = Json::parse(
            r#" {"a": [1, -2.5e1, null, true], "b": {"c": "x\"\u0628\ud83d\ude00é"}, "d": []} "#,
        )
        .unwrap();
        assert_eq!(json.get("a").list()[1].number(), Some(-25.0));
        assert_eq!(json.get("b").get("c").text(), "x\"ب😀é");
        assert_eq!(json.get("nothing").get("c"), &Json::Null);
        for bad in ["", "{", "[1,]", "{\"a\"}", "[1] x", "\"\\ud800\"", &"[".repeat(9999)] {
            assert!(Json::parse(bad).is_none(), "{bad:.20}");
        }
    }
}
