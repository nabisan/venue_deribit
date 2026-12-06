use std::fmt::Write as _;

use venue::{Stream, SubKey};

pub(crate) const ORDERS: &str = "user.orders.any.any.raw";
pub(crate) const TRADES: &str = "user.trades.any.any.raw";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chan<'a> {
    Orders,
    Trades,
    Book(&'a str),
    Quote(&'a str),
    Public(&'a str),
}

pub(crate) fn name(k: SubKey) -> String {
    let mut s = String::new();
    let i = k.instrument.symbol;
    match k.stream {
        Stream::Book { .. } => write!(s, "book.{i}.raw"),
        Stream::Quotes => write!(s, "quote.{i}"),
        Stream::Trades => write!(s, "trades.{i}.raw"),
    }
    .expect("String write");
    s
}

pub(crate) fn parse(ch: &str) -> Option<Chan<'_>> {
    match ch {
        ORDERS => Some(Chan::Orders),
        TRADES => Some(Chan::Trades),
        _ => {
            let (kind, rest) = ch.split_once('.')?;
            match kind {
                "book" => rest.strip_suffix(".raw").map(Chan::Book),
                "quote" => Some(Chan::Quote(rest)),
                "trades" => rest.strip_suffix(".raw").map(Chan::Public),
                _ => None,
            }
        }
    }
}
