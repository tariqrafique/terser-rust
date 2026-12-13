#![forbid(unsafe_code)]

//! JavaScript parser matching terser 5.46.2 `lib/parse.js`.

mod parse;
mod token;

pub use parse::parse;
pub use parse::{
    parse_expression, parse_expression_with, parse_with, ParseError, ParseOptions, SYNTAX,
};
