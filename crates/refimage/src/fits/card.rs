//! The header cards `refimage` adds to an HDU, built as `fitsio_pure` cards.
//!
//! This module only decides *which* cards an image gets; `fitsio_pure::header`
//! lays every one of them out (fixed-format values, `HIERARCH` for long keywords,
//! `CONTINUE` for long strings) when the header is serialised.

use fitsio_pure::header::{Card, hierarch_cards};
use fitsio_pure::value::Value;

use super::{FitsError, FitsResult};

/// Text that fits on one commentary card after its 8-byte keyword.
const COMMENTARY_TEXT: usize = 72;

/// The longest string value, quotes doubled, that one fixed-keyword card holds.
const ONE_CARD_STRING: usize = 68;

/// Structural keywords a caller must not shadow with metadata.
const RESERVED: &[&str] = &[
    "SIMPLE", "BITPIX", "NAXIS", "EXTEND", "END", "XTENSION", "PCOUNT", "GCOUNT", "BSCALE",
    "BZERO", "TFIELDS", "THEAP", "GROUPS", "BLOCKED", "CONTINUE", "COMMENT", "HISTORY", "DATE-OBS",
    "COLORSPC", "BAYERPAT",
];

/// An ordered list of header cards.
pub(super) struct Cards {
    cards: Vec<Card>,
    longstrn: bool,
}

impl Cards {
    pub(super) fn new() -> Self {
        Self {
            cards: Vec::new(),
            longstrn: false,
        }
    }

    pub(super) fn into_vec(self) -> Vec<Card> {
        self.cards
    }

    pub(super) fn integer(&mut self, key: &str, val: i64, comment: Option<&str>) -> FitsResult<()> {
        self.push(key, Value::Integer(val), comment)
    }

    /// A real value; a non-finite one, which FITS cannot hold, becomes a `COMMENT`.
    pub(super) fn real(&mut self, key: &str, val: f64, comment: Option<&str>) -> FitsResult<()> {
        if !val.is_finite() {
            self.commentary("COMMENT", &format!("{key} omitted: non-finite value"));
            return Ok(());
        }
        self.push(key, Value::Float(val), comment)
    }

    pub(super) fn string(&mut self, key: &str, val: &str, comment: Option<&str>) -> FitsResult<()> {
        self.push(key, Value::String(val.to_string()), comment)
    }

    /// A `COMMENT` / `HISTORY` style card, split over as many cards as `text` needs.
    fn commentary(&mut self, key: &str, text: &str) {
        let mut keyword = [b' '; 8];
        keyword[..key.len()].copy_from_slice(key.as_bytes());
        for chunk in text.as_bytes().chunks(COMMENTARY_TEXT) {
            self.cards.push(Card {
                keyword,
                value: None,
                comment: Some(String::from_utf8_lossy(chunk).into_owned()),
            });
        }
    }

    /// `key = value`: a fixed-format card when `key` is a standard keyword, the
    /// `HIERARCH` convention otherwise. A string continued over `CONTINUE` cards is
    /// preceded, once per header, by the `LONGSTRN` card announcing the convention.
    fn push(&mut self, key: &str, value: Value, comment: Option<&str>) -> FitsResult<()> {
        if let Ok(mut card) = Card::new(key, value.clone()) {
            if matches!(&value, Value::String(s) if escaped_len(s) > ONE_CARD_STRING) {
                self.announce_longstrn();
            }
            card.comment = comment.map(str::to_string);
            self.cards.push(card);
            return Ok(());
        }
        let cards = hierarch_cards(key, &value, comment)
            .map_err(|_| FitsError::KeywordTooLong(key.to_string()))?;
        if cards.len() > 1 {
            self.announce_longstrn();
        }
        self.cards.extend(cards);
        Ok(())
    }

    fn announce_longstrn(&mut self) {
        if !self.longstrn {
            self.longstrn = true;
            self.cards.push(
                Card::new("LONGSTRN", Value::String("OGIP 1.0".to_string()))
                    .expect("LONGSTRN is a standard keyword"),
            );
        }
    }
}

/// The length of `s` as written in a FITS string, where `'` is doubled.
fn escaped_len(s: &str) -> usize {
    s.len() + s.bytes().filter(|&b| b == b'\'').count()
}

/// True if `key` (upper-cased) shadows a structural keyword.
pub(super) fn is_reserved(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    RESERVED.contains(&k.as_str())
        || k.starts_with("NAXIS")
        || k.starts_with('Z')
        || k.starts_with('T') && k[1..].chars().all(|c| c.is_ascii_digit()) && k.len() > 1
}
