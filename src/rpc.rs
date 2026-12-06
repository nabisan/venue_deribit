use jsonaf::{Error, JsonOf, Out};

use crate::wire::F9;

pub(crate) fn write(b: &mut String, id: u64, method: &str, params: &impl JsonOf) {
    let mut o = Out::new(b);
    o.object(|o| {
        o.key("jsonrpc");
        o.str("2.0");
        o.key("id");
        o.u64(id);
        o.key("method");
        o.str(method);
        o.key("params");
        params.json_of(o)
    })
    .expect("params serialize");
}

#[derive(Debug)]
pub(crate) struct Empty;

impl JsonOf for Empty {
    fn json_of(&self, out: &mut Out<'_>) -> Result<(), Error> {
        out.object(|_| Ok(()))
    }
}

#[derive(Debug, JsonOf)]
pub(crate) struct Auth<'a> {
    pub(crate) grant_type: &'a str,
    pub(crate) client_id: &'a str,
    pub(crate) timestamp: i64,
    pub(crate) signature: &'a str,
    pub(crate) nonce: &'a str,
    pub(crate) data: &'a str,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Heartbeat {
    pub(crate) interval: i64,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Scope<'a> {
    pub(crate) scope: &'a str,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Instruments<'a> {
    pub(crate) currency: &'a str,
    pub(crate) expired: bool,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Channels<'a> {
    pub(crate) channels: &'a Vec<String>,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Place<'a> {
    pub(crate) instrument_name: &'a str,
    pub(crate) amount: F9,
    #[json(rename = "type")]
    pub(crate) kind: &'a str,
    pub(crate) label: &'a str,
    #[json(option)]
    pub(crate) price: Option<F9>,
    #[json(option)]
    pub(crate) time_in_force: Option<&'a str>,
    #[json(option)]
    pub(crate) post_only: Option<bool>,
    #[json(option)]
    pub(crate) reject_post_only: Option<bool>,
    #[json(option)]
    pub(crate) reduce_only: Option<bool>,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Edit<'a> {
    #[json(option)]
    pub(crate) order_id: Option<&'a str>,
    #[json(option)]
    pub(crate) label: Option<&'a str>,
    #[json(option)]
    pub(crate) instrument_name: Option<&'a str>,
    pub(crate) amount: F9,
    #[json(option)]
    pub(crate) price: Option<F9>,
    #[json(option)]
    pub(crate) post_only: Option<bool>,
    #[json(option)]
    pub(crate) reject_post_only: Option<bool>,
}

#[derive(Debug, JsonOf)]
pub(crate) struct ById<'a> {
    pub(crate) order_id: &'a str,
}

#[derive(Debug, JsonOf)]
pub(crate) struct ByLabel<'a> {
    pub(crate) label: &'a str,
    pub(crate) currency: &'a str,
}

#[derive(Debug, JsonOf)]
pub(crate) struct ByInstrument<'a> {
    pub(crate) instrument_name: &'a str,
}

#[derive(Debug, JsonOf)]
pub(crate) struct Trades<'a> {
    pub(crate) currency: &'a str,
    #[json(option)]
    pub(crate) start_timestamp: Option<i64>,
    #[json(option)]
    pub(crate) start_id: Option<&'a str>,
    pub(crate) count: u32,
    pub(crate) sorting: &'a str,
}
