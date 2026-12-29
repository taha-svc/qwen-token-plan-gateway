//! Pure OpenAI ⇄ Token Plan request/response mapping. No I/O here, so the tricky parts are
//! unit-tested directly.

pub mod decisions;
pub mod images;
pub mod speech;
pub mod transcription;
pub mod videos;
