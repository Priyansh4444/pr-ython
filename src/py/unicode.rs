//! `unicodedata`: normal forms and combining classes.

use super::builtins::{Kw, expect_str, no_kw, owned_args};
use super::interp::{Interp, R, unsupported};
use super::value::{ExcKind, Value};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

pub fn function(name: &str, args: Vec<Value>, kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    if name == "combining" {
        let [character] = owned_args(args, name)?;
        let mut characters = expect_str(&character, "argument")?.chars();
        return match (characters.next(), characters.next()) {
            (Some(c), None) if !is_newer(c) => Ok(Value::Int(canonical_combining_class(c).into())),
            _ => unsupported("the argument of combining()"),
        };
    }
    let [form, text] = owned_args(args, name)?;
    let (form, text) = (expect_str(&form, "argument 1")?, expect_str(&text, "argument 2")?);
    if text.chars().any(is_newer) {
        return unsupported("characters of a later version of Unicode");
    }
    let normal: String = match &**form {
        "NFC" => text.nfc().collect(),
        "NFKC" => text.nfkc().collect(),
        "NFD" => text.nfd().collect(),
        "NFKD" => text.nfkd().collect(),
        _ => return Err(Interp::exc(ExcKind::ValueError, "invalid normalization form")),
    };
    if name == "is_normalized" {
        return Ok(Value::Bool(normal == **text));
    }
    Ok(if normal == **text { Value::Str(text.clone()) } else { Value::string(normal) })
}

/// Whether the tables know more about a character than those of Unicode 17 do.
const fn is_newer(character: char) -> bool {
    matches!(character, '\u{558}' | '\u{58b}'..='\u{58c}' | '\u{5c8}'..='\u{5c9}' | '\u{1ade}'..='\u{1adf}' | '\u{1aec}'..='\u{1af0}' | '\u{209d}'..='\u{209f}' | '\u{107bb}'..='\u{107bf}' | '\u{10ecb}'..='\u{10ecf}' | '\u{10ef0}'..='\u{10ef9}' | '\u{1b123}'..='\u{1b126}' | '\u{1d127}'..='\u{1d128}' | '\u{1d250}'..='\u{1d252}' | '\u{1d25b}'..='\u{1d25c}' | '\u{1d25f}' | '\u{1d280}'..='\u{1d281}' | '\u{1d6a6}' | '\u{1df95}' | '\u{1dfcd}'..='\u{1dfff}')
}
