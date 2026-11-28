#![forbid(unsafe_code)]

//! JavaScript parser matching terser 5.51.4 `lib/parse.js`, with its
//! `experimental_typescript` type stripping.

mod parse;
mod token;

pub use parse::parse;
pub use parse::{parse_expression, parse_with, ParseError, ParseOptions};
