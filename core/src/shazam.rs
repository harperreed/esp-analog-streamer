// ABOUTME: Builds Shazam recognize requests and parses their responses.
// ABOUTME: Mirrors SongRec's communication.rs; callers pass in time, UUIDs and user agent so tests can pin them.

use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

const RECOGNIZE_URL: &str = "https://amp.shazam.com/discovery/v5/en/US/android/-/tag/";
const RECOGNIZE_QUERY: &str =
    "?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

/// Everything a request needs besides the signature.
pub struct RequestContext<'a> {
    pub unix_ms: u64,
    /// Lower-case v4 UUIDs. SongRec puts the first one in the URL upper-cased.
    pub uuid_a: &'a str,
    pub uuid_b: &'a str,
    pub user_agent: &'a str,
}

pub fn build_request(signature_uri: &str, sample_ms: u32, ctx: &RequestContext) -> Request {
    let timestamp = ctx.unix_ms as u32; // SongRec truncates the same way
                                        // Written straight into one PSRAM-sized buffer: the signature is several KB, and a JSON tree
                                        // of it plus its text took 12 KB of the board's internal RAM just before TLS needed it.
    let mut body = Vec::with_capacity((signature_uri.len() + 256).max(crate::PSRAM_SIZED_BYTES));
    serde_json::to_writer(
        &mut body,
        &Body {
            geolocation: Geolocation {
                altitude: 300,
                latitude: 45,
                longitude: 2,
            },
            signature: Signature {
                samplems: sample_ms,
                timestamp,
                uri: signature_uri,
            },
            timestamp,
            timezone: "Europe/Paris",
        },
    )
    .expect("numbers and strings always serialize into a Vec");
    Request {
        url: format!(
            "{RECOGNIZE_URL}{}/{}{RECOGNIZE_QUERY}",
            ctx.uuid_a.to_uppercase(),
            ctx.uuid_b
        ),
        headers: vec![
            ("Content-Type", "application/json".to_string()),
            ("Content-Language", "en_US".to_string()),
            ("User-Agent", ctx.user_agent.to_string()),
        ],
        body: String::from_utf8(body).expect("serde_json writes UTF-8"),
    }
}

/// The request body. Fields are in alphabetical order, as SongRec's JSON map writes them.
#[derive(Serialize)]
struct Body<'a> {
    geolocation: Geolocation,
    signature: Signature<'a>,
    timestamp: u32,
    timezone: &'static str,
}

#[derive(Serialize)]
struct Geolocation {
    altitude: u16,
    latitude: u8,
    longitude: u8,
}

#[derive(Serialize)]
struct Signature<'a> {
    samplems: u32,
    timestamp: u32,
    uri: &'a str,
}

/// SongRec's `samplems`: the signature's length in milliseconds.
pub fn sample_ms(number_samples: u32, sample_rate_hz: u32) -> u32 {
    (number_samples as f32 / sample_rate_hz as f32 * 1000.0) as u32
}

/// Formats 16 random bytes as a lower-case version-4 UUID.
pub fn uuid_v4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// One of SongRec's 100 Android user agents; any index works.
pub fn user_agent(index: usize) -> &'static str {
    let agents = &crate::fingerprinting::user_agent::USER_AGENTS;
    agents[index % agents.len()]
}

/// The song fields esp-shazam reports. Field paths follow SongRec's http_task.rs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Song {
    pub key: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub shazam_url: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    NotJson,
    NotAnObject,
    MissingField(&'static str),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::NotJson => write!(f, "response is not JSON"),
            ParseError::NotAnObject => write!(f, "response JSON is not an object"),
            ParseError::MissingField(field) => write!(f, "response track lacks {field}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// `Ok(None)` is a miss: valid JSON object without a `track`.
///
/// Reads the song straight out of the text. A real match is 9 KB of JSON with 170 values; a
/// tree of all of them took 300 small allocations, which the board serves from internal RAM.
pub fn parse_response(body: &[u8]) -> Result<Option<Song>, ParseError> {
    let Any(reply) = serde_json::from_slice::<Any<Reply>>(body).map_err(|_| ParseError::NotJson)?;
    if !reply.is_object {
        return Err(ParseError::NotAnObject);
    }
    let Some(track) = reply.track else {
        return Ok(None);
    };
    Ok(Some(Song {
        key: track.key.ok_or(ParseError::MissingField("track.key"))?,
        title: track.title.ok_or(ParseError::MissingField("track.title"))?,
        artist: track
            .subtitle
            .ok_or(ParseError::MissingField("track.subtitle"))?,
        album: track.album,
        cover_url: track.cover_url,
        shazam_url: track.url,
    }))
}

/// What a JSON value of any type contributes to `Self`. Whatever a type does not ask for is
/// read and dropped, so a field of an unexpected type counts as absent instead of failing the
/// document. A repeated key replaces the earlier one, as a JSON map would.
trait Lenient: Default {
    const FIELDS: &'static [&'static str] = &[];
    /// The value of `FIELDS[index]`. Must read the value.
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        _index: usize,
        map: &mut A,
    ) -> Result<(), A::Error> {
        map.next_value::<Any<Nothing>>().map(|_| ())
    }
    /// One array element. Must read the element.
    fn element<'de, D: Deserializer<'de>>(&mut self, element: D) -> Result<(), D::Error> {
        Any::<Nothing>::deserialize(element).map(|_| ())
    }
    fn text(&mut self, _text: &str) {}
    fn object(&mut self) {}
}

struct Any<T>(T);

impl<'de, T: Lenient> Deserialize<'de> for Any<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `deserialize_any` checks every value as fully as building a tree of them would.
        deserializer.deserialize_any(AnyVisitor(T::default()))
    }
}

struct AnyVisitor<T>(T);

impl<'de, T: Lenient> Visitor<'de> for AnyVisitor<T> {
    type Value = Any<T>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_bool<E>(self, _: bool) -> Result<Any<T>, E> {
        Ok(Any(self.0))
    }
    fn visit_i64<E>(self, _: i64) -> Result<Any<T>, E> {
        Ok(Any(self.0))
    }
    fn visit_u64<E>(self, _: u64) -> Result<Any<T>, E> {
        Ok(Any(self.0))
    }
    fn visit_f64<E>(self, _: f64) -> Result<Any<T>, E> {
        Ok(Any(self.0))
    }
    fn visit_unit<E>(self) -> Result<Any<T>, E> {
        Ok(Any(self.0))
    }
    fn visit_str<E>(mut self, text: &str) -> Result<Any<T>, E> {
        self.0.text(text);
        Ok(Any(self.0))
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Any<T>, A::Error> {
        while seq.next_element_seed(Element(&mut self.0))?.is_some() {}
        Ok(Any(self.0))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Any<T>, A::Error> {
        self.0.object();
        while let Some(index) = map.next_key_seed(FieldIndex(T::FIELDS))? {
            match index {
                Some(index) => self.0.field(index, &mut map)?,
                None => {
                    map.next_value::<Any<Nothing>>()?;
                }
            }
        }
        Ok(Any(self.0))
    }
}

struct Element<'a, T>(&'a mut T);

impl<'de, T: Lenient> DeserializeSeed<'de> for Element<'_, T> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        self.0.element(deserializer)
    }
}

/// Finds an object key among the wanted names without copying it.
struct FieldIndex(&'static [&'static str]);

impl<'de> DeserializeSeed<'de> for FieldIndex {
    type Value = Option<usize>;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<usize>, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for FieldIndex {
    type Value = Option<usize>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object key")
    }
    fn visit_str<E>(self, key: &str) -> Result<Option<usize>, E> {
        Ok(self.0.iter().position(|field| *field == key))
    }
}

#[derive(Default)]
struct Nothing;

impl Lenient for Nothing {}

/// `Some` only for a JSON string.
#[derive(Default)]
struct Text(Option<String>);

impl Lenient for Text {
    fn text(&mut self, text: &str) {
        self.0 = Some(text.to_owned());
    }
}

fn text<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<String>, A::Error> {
    Ok(map.next_value::<Any<Text>>()?.0 .0)
}

#[derive(Default)]
struct Reply {
    is_object: bool,
    /// `Some` when the key is present, whatever its value.
    track: Option<Track>,
}

impl Lenient for Reply {
    const FIELDS: &'static [&'static str] = &["track"];
    fn field<'de, A: MapAccess<'de>>(&mut self, _: usize, map: &mut A) -> Result<(), A::Error> {
        self.track = Some(map.next_value::<Any<Track>>()?.0);
        Ok(())
    }
    fn object(&mut self) {
        self.is_object = true;
    }
}

#[derive(Default)]
struct Track {
    key: Option<String>,
    title: Option<String>,
    subtitle: Option<String>,
    url: Option<String>,
    cover_url: Option<String>,
    album: Option<String>,
}

impl Lenient for Track {
    const FIELDS: &'static [&'static str] =
        &["key", "title", "subtitle", "url", "images", "sections"];
    fn field<'de, A: MapAccess<'de>>(&mut self, index: usize, map: &mut A) -> Result<(), A::Error> {
        match index {
            0 => self.key = text(map)?,
            1 => self.title = text(map)?,
            2 => self.subtitle = text(map)?,
            3 => self.url = text(map)?,
            4 => self.cover_url = map.next_value::<Any<Images>>()?.0.coverart,
            _ => self.album = map.next_value::<Any<Sections>>()?.0.album.flatten(),
        }
        Ok(())
    }
}

#[derive(Default)]
struct Images {
    coverart: Option<String>,
}

impl Lenient for Images {
    const FIELDS: &'static [&'static str] = &["coverart"];
    fn field<'de, A: MapAccess<'de>>(&mut self, _: usize, map: &mut A) -> Result<(), A::Error> {
        self.coverart = text(map)?;
        Ok(())
    }
}

/// The first "Album" item of the SONG sections decides, even when its text is not a string.
#[derive(Default)]
struct Sections {
    album: Option<Option<String>>,
}

impl Lenient for Sections {
    fn element<'de, D: Deserializer<'de>>(&mut self, element: D) -> Result<(), D::Error> {
        let Any(section) = Any::<Section>::deserialize(element)?;
        if self.album.is_none() && section.kind.as_deref() == Some("SONG") {
            self.album = section.album;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Section {
    kind: Option<String>,
    album: Option<Option<String>>,
}

impl Lenient for Section {
    const FIELDS: &'static [&'static str] = &["type", "metadata"];
    fn field<'de, A: MapAccess<'de>>(&mut self, index: usize, map: &mut A) -> Result<(), A::Error> {
        match index {
            0 => self.kind = text(map)?,
            _ => self.album = map.next_value::<Any<Metadata>>()?.0.album,
        }
        Ok(())
    }
}

#[derive(Default)]
struct Metadata {
    album: Option<Option<String>>,
}

impl Lenient for Metadata {
    fn element<'de, D: Deserializer<'de>>(&mut self, element: D) -> Result<(), D::Error> {
        let Any(item) = Any::<Item>::deserialize(element)?;
        if self.album.is_none() && item.title.as_deref() == Some("Album") {
            self.album = Some(item.text);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Item {
    title: Option<String>,
    text: Option<String>,
}

impl Lenient for Item {
    const FIELDS: &'static [&'static str] = &["title", "text"];
    fn field<'de, A: MapAccess<'de>>(&mut self, index: usize, map: &mut A) -> Result<(), A::Error> {
        match index {
            0 => self.title = text(map)?,
            _ => self.text = text(map)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprinting::user_agent::USER_AGENTS;
    use proptest::prelude::*;
    use serde_json::{json, Value};

    #[test]
    fn request_matches_songrec_shape() {
        let ctx = RequestContext {
            unix_ms: 1_791_062_521_123,
            uuid_a: "0f0e0d0c-0b0a-4908-8706-050403020100",
            uuid_b: "00112233-4455-4677-8899-aabbccddeeff",
            user_agent: "Dalvik/2.1.0 (test)",
        };
        let request = build_request("data:audio/vnd.shazam.sig;base64,AAAA", 12_000, &ctx);
        assert_eq!(
            request.url,
            "https://amp.shazam.com/discovery/v5/en/US/android/-/tag/\
             0F0E0D0C-0B0A-4908-8706-050403020100/00112233-4455-4677-8899-aabbccddeeff\
             ?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3"
        );
        assert_eq!(
            request.headers,
            vec![
                ("Content-Type", "application/json".to_string()),
                ("Content-Language", "en_US".to_string()),
                ("User-Agent", "Dalvik/2.1.0 (test)".to_string()),
            ]
        );
        // 1_791_062_521_123 truncated to u32, as SongRec does (`timestamp_ms as u32`).
        let ts = 61_158_691u32;
        let body: Value = serde_json::from_str(&request.body).expect("body is JSON");
        assert_eq!(
            body,
            json!({
                "geolocation": {"altitude": 300, "latitude": 45, "longitude": 2},
                "signature": {"samplems": 12_000, "timestamp": ts, "uri": "data:audio/vnd.shazam.sig;base64,AAAA"},
                "timestamp": ts,
                "timezone": "Europe/Paris"
            })
        );
    }

    #[test]
    fn sample_ms_is_signature_length() {
        assert_eq!(sample_ms(192_000, 16_000), 12_000);
        assert_eq!(sample_ms(100_000, 16_000), 6_250);
    }

    #[test]
    fn uuid_v4_sets_version_and_variant_bits() {
        assert_eq!(uuid_v4([0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(uuid_v4([0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
    }

    #[test]
    fn user_agent_wraps_around_songrecs_list() {
        assert_eq!(user_agent(0), USER_AGENTS[0]);
        assert_eq!(user_agent(100), USER_AGENTS[0]);
        assert_eq!(user_agent(199), USER_AGENTS[99]);
    }

    #[test]
    fn html_error_page_is_not_json() {
        assert_eq!(
            parse_response(b"<html><body>502 Bad Gateway</body></html>"),
            Err(ParseError::NotJson)
        );
    }

    #[test]
    fn empty_body_is_not_json() {
        assert_eq!(parse_response(b""), Err(ParseError::NotJson));
    }

    #[test]
    fn json_that_is_not_an_object_is_rejected() {
        assert_eq!(parse_response(b"[]"), Err(ParseError::NotAnObject));
    }

    #[test]
    fn object_without_track_is_a_miss() {
        assert_eq!(
            parse_response(br#"{"matches": [], "retryms": 12000}"#),
            Ok(None)
        );
    }

    #[test]
    fn track_without_title_is_rejected() {
        let body = br#"{"track": {"key": "1", "subtitle": "Artist"}}"#;
        assert_eq!(
            parse_response(body),
            Err(ParseError::MissingField("track.title"))
        );
    }

    #[test]
    fn minimal_non_ascii_track_parses() {
        let body = r#"{"track": {"key": "42", "title": "Beyoncé", "subtitle": "夜に駆ける"}}"#;
        assert_eq!(
            parse_response(body.as_bytes()),
            Ok(Some(Song {
                key: "42".into(),
                title: "Beyoncé".into(),
                artist: "夜に駆ける".into(),
                album: None,
                cover_url: None,
                shazam_url: None,
            }))
        );
    }

    #[test]
    fn album_cover_and_link_come_from_their_paths() {
        let body = r#"{"track": {"key": "1", "title": "T", "subtitle": "A",
            "url": "https://www.shazam.com/track/1/t",
            "images": {"coverart": "https://is1-ssl.mzstatic.com/x.jpg"},
            "sections": [{"type": "LYRICS"},
                         {"type": "SONG", "metadata": [{"title": "Label", "text": "L"},
                                                       {"title": "Album", "text": "The Album"}]}]}}"#;
        let song = parse_response(body.as_bytes()).unwrap().unwrap();
        assert_eq!(song.album.as_deref(), Some("The Album"));
        assert_eq!(
            song.cover_url.as_deref(),
            Some("https://is1-ssl.mzstatic.com/x.jpg")
        );
        assert_eq!(
            song.shazam_url.as_deref(),
            Some("https://www.shazam.com/track/1/t")
        );
    }

    /// The parser this module used first: build the whole document, then pick fields out of it.
    /// `parse_response` must agree with it on every input.
    fn parse_with_tree(body: &[u8]) -> Result<Option<Song>, ParseError> {
        let value: Value = serde_json::from_slice(body).map_err(|_| ParseError::NotJson)?;
        let object = value.as_object().ok_or(ParseError::NotAnObject)?;
        let Some(track) = object.get("track") else {
            return Ok(None);
        };
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let album = track["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|section| section["type"] == "SONG")
            .flat_map(|section| section["metadata"].as_array().into_iter().flatten())
            .find(|item| item["title"] == "Album")
            .and_then(|item| text(&item["text"]));
        Ok(Some(Song {
            key: text(&track["key"]).ok_or(ParseError::MissingField("track.key"))?,
            title: text(&track["title"]).ok_or(ParseError::MissingField("track.title"))?,
            artist: text(&track["subtitle"]).ok_or(ParseError::MissingField("track.subtitle"))?,
            album,
            cover_url: text(&track["images"]["coverart"]),
            shazam_url: text(&track["url"]),
        }))
    }

    #[test]
    fn request_body_bytes_match_a_json_map() {
        let ctx = RequestContext {
            unix_ms: 1_700_000_000_123,
            uuid_a: "0f8fad5b-d9cb-469f-a165-70867728950e",
            uuid_b: "7c9e6679-7425-40de-944b-e07fc1f90ae7",
            user_agent: "Dalvik/2.1.0 (test)",
        };
        let uri = "data:audio/vnd.shazam.sig;base64,AB+/\"\\\n=";
        let timestamp = 1_700_000_000_123u64 as u32;
        let expected = json!({
            "geolocation": {"altitude": 300, "latitude": 45, "longitude": 2},
            "signature": {"samplems": 12_000, "timestamp": timestamp, "uri": uri},
            "timestamp": timestamp,
            "timezone": "Europe/Paris"
        });
        assert_eq!(build_request(uri, 12_000, &ctx).body, expected.to_string());
    }

    #[test]
    fn odd_documents_parse_as_a_tree_of_them_would() {
        let documents = [
            r#"{"track":null}"#,
            r#"{"track":"text"}"#,
            r#"{"track":[{"key":"1"}]}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A"},"track":7}"#,
            r#"{"track":7,"track":{"key":"1","title":"T","subtitle":"A"}}"#,
            r#"{"track":{"key":"1","key":2,"title":"T","subtitle":"A"}}"#,
            r#"{"track":{"key":1,"key":"2","title":"T","title":"U","subtitle":"A"}}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":null}}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A","images":"x","url":3}}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A","images":{"coverart":["x"]}}}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A","sections":{"type":"SONG"}}}"#,
            // Keys in the other order, a section that is not a song, and items that are not objects.
            r#"{"track":{"sections":[3,{"metadata":[{"title":"Album","text":"No"}],"type":"VIDEO"},
                {"metadata":[7,{"text":"Yes","title":"Album"},{"title":"Album","text":"Late"}],"type":"SONG"}],
                "subtitle":"A","title":"T","key":"1"}}"#,
            // The first Album item decides even without usable text.
            r#"{"track":{"key":"1","title":"T","subtitle":"A","sections":[
                {"type":"SONG","metadata":[{"title":"Album","text":5}]},
                {"type":"SONG","metadata":[{"title":"Album","text":"Second"}]}]}}"#,
            // A repeated key replaces the earlier value, also for whole sections.
            r#"{"track":{"key":"1","title":"T","subtitle":"A",
                "sections":[{"type":"SONG","metadata":[{"title":"Album","text":"First"}]}],
                "sections":[{"type":"SONG","type":"X","metadata":[{"title":"Album","text":"Gone"}]}]}}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A","sections":[
                {"type":"SONG","metadata":[{"title":"Album","text":"Old"}],"metadata":[]},
                {"type":"SONG","metadata":[{"title":"Label","title":"Album","text":"x","text":"New"}]}]}}"#,
            r#"{"track":{"key":"\u00e9\/1","title":"T\n","subtitle":"A"},"matches":[{"id":"1","offset":1.5e3}]}"#,
            r#"{"a":1e999,"track":{"key":"1","title":"T","subtitle":"A"}}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A"}} trailing"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A"},"x":"\ud800"}"#,
            r#"{"track":{"key":"1","title":"T","subtitle":"A"},"x":{"y":[1,2,}}"#,
            r#"[{"track":{"key":"1"}}]"#,
            r#""track""#,
            "null",
            "12",
            "",
        ];
        for document in documents {
            assert_eq!(
                parse_response(document.as_bytes()),
                parse_with_tree(document.as_bytes()),
                "{document}"
            );
        }
        // Nesting deeper than serde_json allows, and text that is not UTF-8.
        let deep = format!("{{\"x\":{}1{}}}", "[".repeat(200), "]".repeat(200));
        assert_eq!(
            parse_response(deep.as_bytes()),
            parse_with_tree(deep.as_bytes())
        );
        let not_utf8 =
            b"{\"x\":\"\xff\",\"track\":{\"key\":\"1\",\"title\":\"T\",\"subtitle\":\"A\"}}";
        assert_eq!(parse_response(not_utf8), parse_with_tree(not_utf8));
    }

    fn any_json() -> impl Strategy<Value = Value> {
        let key = prop_oneof![
            Just("track"),
            Just("key"),
            Just("title"),
            Just("subtitle"),
            Just("url"),
            Just("images"),
            Just("coverart"),
            Just("sections"),
            Just("type"),
            Just("metadata"),
            Just("text"),
            Just("other"),
        ];
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i32>().prop_map(Value::from),
            prop_oneof![Just("SONG"), Just("Album"), Just("x"), Just("é\"\\")]
                .prop_map(Value::from),
        ];
        leaf.prop_recursive(6, 64, 6, move |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..5).prop_map(Value::from),
                proptest::collection::vec((key.clone(), inner), 0..6).prop_map(|fields| {
                    Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
                }),
            ]
        })
    }

    proptest! {
        #[test]
        fn any_document_parses_as_a_tree_of_it_would(document in any_json()) {
            let text = document.to_string();
            prop_assert_eq!(parse_response(text.as_bytes()), parse_with_tree(text.as_bytes()));
        }

        // Track-shaped documents, so the comparison reaches matches and not only rejections.
        #[test]
        fn any_track_parses_as_a_tree_of_it_would(
            fields in proptest::collection::vec((
                prop_oneof![Just("key"), Just("title"), Just("subtitle"), Just("url"), Just("images"), Just("sections")],
                any_json(),
            ), 0..4),
        ) {
            let mut text = String::from(r#"{"track":{"key":"1","title":"T","subtitle":"A""#);
            for (key, value) in fields {
                text.push_str(&format!(",\"{key}\":{value}"));
            }
            text.push_str("}}");
            prop_assert_eq!(parse_response(text.as_bytes()), parse_with_tree(text.as_bytes()));
        }
    }
}
