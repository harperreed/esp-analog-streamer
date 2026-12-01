// ABOUTME: A small JSON reader for the messages a Sendspin server sends: it checks the whole text and hands out the few values asked for.
// ABOUTME: Nothing is allocated and nothing recurses deeper than the caller's bound; tests hold it to serde_json's verdict on every input.

//! The firmware reads a handful of fields from messages of at most 4 KiB. serde's derived
//! readers for them cost about 20 KB of flash; this costs about 3. The grammar is RFC 8259's.
//! Member names are compared as written, without unescaping: a name written with an escape
//! reads as an unknown member, which no Sendspin implementation produces.

/// The text is not JSON, or nests too deep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

/// A string value as written between its quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Text<'a> {
    /// The bytes between the quotes, escapes not decoded.
    pub raw: &'a [u8],
    /// How many bytes the string is in UTF-8 once its escapes are decoded.
    pub decoded_len: usize,
    pub escaped: bool,
    /// An escape names half of a surrogate pair: the string is not valid Unicode.
    pub lone_surrogate: bool,
}

impl Text<'_> {
    /// Whether the string is exactly `expected`, written without escapes.
    pub fn is(&self, expected: &str) -> bool {
        !self.escaped && self.raw == expected.as_bytes()
    }

    /// The string, when it was written without escapes.
    pub fn plain(&self) -> Option<&str> {
        if self.escaped {
            return None;
        }
        std::str::from_utf8(self.raw).ok()
    }
}

/// What kind of value comes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Object,
    Array,
    String,
    Number,
    True,
    False,
    Null,
}

pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    /// How many more levels of object or array may open.
    depth_left: usize,
}

impl<'a> Reader<'a> {
    /// `text` must be valid UTF-8: the reader checks structure, not encoding.
    pub fn new(text: &'a str, max_depth: usize) -> Self {
        Self {
            bytes: text.as_bytes(),
            at: 0,
            depth_left: max_depth,
        }
    }

    /// Where the reader stands, to read the same value again with [`Self::rewind`].
    pub fn position(&self) -> (usize, usize) {
        (self.at, self.depth_left)
    }

    pub fn rewind(&mut self, position: (usize, usize)) {
        (self.at, self.depth_left) = position;
    }

    fn space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        let found = self.bytes.get(self.at) == Some(&byte);
        self.at += usize::from(found);
        found
    }

    fn literal(&mut self, word: &[u8]) -> Result<(), Malformed> {
        if self.bytes[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    /// The kind of the next value, after any whitespace.
    pub fn kind(&mut self) -> Result<Kind, Malformed> {
        self.space();
        match self.bytes.get(self.at) {
            Some(b'{') => Ok(Kind::Object),
            Some(b'[') => Ok(Kind::Array),
            Some(b'"') => Ok(Kind::String),
            Some(b'-' | b'0'..=b'9') => Ok(Kind::Number),
            Some(b't') => Ok(Kind::True),
            Some(b'f') => Ok(Kind::False),
            Some(b'n') => Ok(Kind::Null),
            _ => Err(Malformed),
        }
    }

    /// Nothing but whitespace is left.
    pub fn end(&mut self) -> Result<(), Malformed> {
        self.space();
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    pub fn string(&mut self) -> Result<Text<'a>, Malformed> {
        self.space();
        if !self.take(b'"') {
            return Err(Malformed);
        }
        let start = self.at;
        let (mut decoded_len, mut escaped, mut lone_surrogate) = (0usize, false, false);
        loop {
            let byte = *self.bytes.get(self.at).ok_or(Malformed)?;
            self.at += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    escaped = true;
                    let escape = *self.bytes.get(self.at).ok_or(Malformed)?;
                    self.at += 1;
                    decoded_len += match escape {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => 1,
                        b'u' => {
                            let (len, lone) = self.unicode_escape()?;
                            lone_surrogate |= lone;
                            len
                        }
                        _ => return Err(Malformed),
                    };
                }
                0..=0x1f => return Err(Malformed),
                _ => decoded_len += 1,
            }
        }
        Ok(Text {
            raw: &self.bytes[start..self.at - 1],
            decoded_len,
            escaped,
            lone_surrogate,
        })
    }

    fn hex4(&mut self) -> Result<u32, Malformed> {
        let digits = self.bytes.get(self.at..self.at + 4).ok_or(Malformed)?;
        let mut value = 0;
        for &digit in digits {
            value = value << 4 | char::from(digit).to_digit(16).ok_or(Malformed)?;
        }
        self.at += 4;
        Ok(value)
    }

    /// After `\u`: the escape's length in UTF-8, and whether it is a surrogate without its
    /// pair. RFC 8259's grammar allows a lone surrogate, so a skipped string may hold one, as
    /// serde_json also allows; a string this crate uses may not.
    fn unicode_escape(&mut self) -> Result<(usize, bool), Malformed> {
        match self.hex4()? {
            0xd800..=0xdbff => {
                let after = self.at;
                if self.take(b'\\') && self.take(b'u') && matches!(self.hex4(), Ok(0xdc00..=0xdfff))
                {
                    return Ok((4, false));
                }
                self.at = after;
                Ok((3, true))
            }
            0xdc00..=0xdfff => Ok((3, true)),
            0..=0x7f => Ok((1, false)),
            0x80..=0x7ff => Ok((2, false)),
            _ => Ok((3, false)),
        }
    }

    fn digits(&mut self) -> Result<(), Malformed> {
        let start = self.at;
        while matches!(self.bytes.get(self.at), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        if self.at == start {
            Err(Malformed)
        } else {
            Ok(())
        }
    }

    /// A number. `Some` when it is written as an integer that fits `i64`; a fraction, an
    /// exponent or a larger value is `None`.
    pub fn number(&mut self) -> Result<Option<i64>, Malformed> {
        self.space();
        let start = self.at;
        self.take(b'-');
        if !self.take(b'0') {
            self.digits()?;
        }
        let integer_end = self.at;
        if self.take(b'.') {
            self.digits()?;
        }
        if self.take(b'e') || self.take(b'E') {
            if !self.take(b'+') {
                self.take(b'-');
            }
            self.digits()?;
        }
        if self.at != integer_end {
            return Ok(None);
        }
        // Digits and a sign only, so this is ASCII; a value beyond i64 fails to parse.
        Ok(std::str::from_utf8(&self.bytes[start..self.at])
            .ok()
            .and_then(|text| text.parse().ok()))
    }

    /// `true` or `false`.
    pub fn boolean(&mut self) -> Result<bool, Malformed> {
        self.space();
        if self.bytes.get(self.at) == Some(&b't') {
            self.literal(b"true").map(|()| true)
        } else {
            self.literal(b"false").map(|()| false)
        }
    }

    /// Reads past any one value, checking it.
    pub fn skip(&mut self) -> Result<(), Malformed> {
        match self.kind()? {
            Kind::Object => self.object(&mut |reader, _| reader.skip()),
            Kind::Array => self.array(&mut |reader| reader.skip()),
            Kind::String => self.string().map(drop),
            Kind::Number => self.number().map(drop),
            Kind::True | Kind::False => self.boolean().map(drop),
            Kind::Null => self.literal(b"null"),
        }
    }

    fn open(&mut self, bracket: u8) -> Result<(), Malformed> {
        self.space();
        if !self.take(bracket) || self.depth_left == 0 {
            return Err(Malformed);
        }
        self.depth_left -= 1;
        Ok(())
    }

    /// Reads an object, calling `member` with each name; it must read that member's value.
    /// The callbacks are `dyn` so the device carries one copy of each loop, not one per caller.
    pub fn object(
        &mut self,
        member: &mut dyn FnMut(&mut Self, Text<'a>) -> Result<(), Malformed>,
    ) -> Result<(), Malformed> {
        self.open(b'{')?;
        self.space();
        if !self.take(b'}') {
            loop {
                let name = self.string()?;
                self.space();
                if !self.take(b':') {
                    return Err(Malformed);
                }
                member(self, name)?;
                self.space();
                if self.take(b'}') {
                    break;
                }
                if !self.take(b',') {
                    return Err(Malformed);
                }
            }
        }
        self.depth_left += 1;
        Ok(())
    }

    /// Reads an array, calling `element` for each one; it must read that element.
    pub fn array(
        &mut self,
        element: &mut dyn FnMut(&mut Self) -> Result<(), Malformed>,
    ) -> Result<(), Malformed> {
        self.open(b'[')?;
        self.space();
        if !self.take(b']') {
            loop {
                element(self)?;
                self.space();
                if self.take(b']') {
                    break;
                }
                if !self.take(b',') {
                    return Err(Malformed);
                }
            }
        }
        self.depth_left += 1;
        Ok(())
    }
}

/// Appends `text` as a JSON string, quotes included.
pub fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0}'..='\u{1f}' => out.push_str(&format!("\\u{:04x}", u32::from(character))),
            _ => out.push(character),
        }
    }
    out.push('"');
}
