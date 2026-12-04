pub mod binary;
pub mod compress;
pub mod crypto;
pub mod io;
pub mod marker;

use base64::{Engine, prelude::BASE64_STANDARD};
use internment::ArcIntern;

pub type InternedStr = ArcIntern<String>;

pub fn base64_encode(input: &[u8]) -> String {
    BASE64_STANDARD.encode(input)
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    BASE64_STANDARD.decode(input)
}
