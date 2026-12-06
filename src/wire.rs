use fixed::Fixed;
use jsonaf::{Error, Json, Lexer, Mark, OfJson, Reason, Token};
use venue::Fault;

pub(crate) type F9 = Fixed<9>;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Msg<'a> {
    Reply { id: u64, ok: bool, body: Mark },
    Note { channel: &'a str, data: Mark },
    Beat { test: bool },
}

pub(crate) fn fault(e: &Error) -> Fault {
    match e.reason() {
        Reason::Decimals => Fault::Precision,
        _ => Fault::Unparseable,
    }
}

fn bad(lx: &Lexer<'_>, what: &'static str) -> Error {
    lx.fail(Reason::Expected(what))
}

fn params<'a>(
    lx: &mut Lexer<'a>,
    channel: &mut Option<&'a str>,
    data: &mut Option<Mark>,
    beat: &mut Option<bool>,
) -> Result<(), Error> {
    lx.begin_object()?;
    while let Some(k) = lx.next_key()? {
        match k.raw() {
            "channel" => *channel = lx.str()?.as_str(),
            "data" => {
                *data = Some(lx.mark());
                lx.skip()?;
            }
            "type" => *beat = Some(lx.str()?.raw() == "test_request"),
            _ => lx.skip()?,
        }
    }
    Ok(())
}

// Leaves lx at the body value: decode it with the type the caller expects.
pub(crate) fn route<'a>(lx: &mut Lexer<'a>) -> Result<Msg<'a>, Error> {
    let (mut id, mut body, mut method) = (None, None, None);
    let (mut channel, mut data, mut beat) = (None, None, None);
    lx.begin_object()?;
    while let Some(k) = lx.next_key()? {
        match k.raw() {
            "id" => id = if lx.null()? { None } else { Some(lx.u64()?) },
            "result" | "error" => {
                body = Some((k.raw() == "result", lx.mark()));
                lx.skip()?;
            }
            "method" => method = Some(lx.str()?.raw()),
            "params" => params(lx, &mut channel, &mut data, &mut beat)?,
            _ => lx.skip()?,
        }
    }
    lx.finish()?;
    let msg = match (method, id, body, channel, data, beat) {
        (_, Some(id), Some((ok, body)), ..) => Msg::Reply { id, ok, body },
        (Some("subscription"), _, _, Some(channel), Some(data), _) => Msg::Note { channel, data },
        (Some("heartbeat"), .., Some(test)) => Msg::Beat { test },
        _ => return Err(bad(lx, "a reply, subscription or heartbeat")),
    };
    if let Msg::Reply { body, .. } | Msg::Note { data: body, .. } = msg {
        lx.rewind(body);
    }
    Ok(msg)
}

pub(crate) fn one_or_many<'a, T: OfJson<'a>>(lx: &mut Lexer<'a>) -> Result<Vec<T>, Error> {
    let m = lx.mark();
    let array = matches!(lx.token()?, Token::ArrayStart);
    lx.rewind(m);
    if array {
        Vec::of_json(lx)
    } else {
        Ok(vec![T::of_json(lx)?])
    }
}

// A number, or "market_price", or null.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Price(pub(crate) Option<F9>);

impl<'a> OfJson<'a> for Price {
    fn of_json(lx: &mut Lexer<'a>) -> Result<Self, Error> {
        match lx.token()? {
            Token::Num(n) => n.fixed().map(|x| Price(Some(x))).map_err(|r| lx.fail(r)),
            Token::Str(_) | Token::Null => Ok(Price(None)),
            _ => Err(bad(lx, "a price")),
        }
    }
}

#[derive(Debug, OfJson)]
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
    #[json(option)]
    pub(crate) data: Option<Json>,
}

impl RpcError {
    pub(crate) fn text(&self) -> String {
        match &self.data {
            Some(d) if !matches!(d, Json::Null) => {
                let d = jsonaf::to_string(d).unwrap_or_default();
                format!("{}: {d}", self.message)
            }
            _ => self.message.clone(),
        }
    }
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct AuthResult<'a> {
    pub(crate) expires_in: i64,
    pub(crate) scope: &'a str,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct OrderMsg<'a> {
    pub(crate) order_id: &'a str,
    pub(crate) instrument_name: &'a str,
    pub(crate) direction: &'a str,
    pub(crate) order_state: &'a str,
    pub(crate) amount: F9,
    #[json(default = F9::default())]
    pub(crate) filled_amount: F9,
    #[json(default = Price(None))]
    pub(crate) price: Price,
    #[json(option)]
    pub(crate) label: Option<&'a str>,
    #[json(option)]
    pub(crate) time_in_force: Option<&'a str>,
    #[json(option)]
    pub(crate) cancel_reason: Option<&'a str>,
    #[json(option)]
    pub(crate) reject_reason: Option<&'a str>,
    #[json(option)]
    pub(crate) last_update_timestamp: Option<i64>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct TradeMsg<'a> {
    pub(crate) trade_id: &'a str,
    pub(crate) order_id: &'a str,
    pub(crate) instrument_name: &'a str,
    pub(crate) direction: &'a str,
    pub(crate) price: F9,
    pub(crate) amount: F9,
    pub(crate) fee: F9,
    pub(crate) fee_currency: &'a str,
    #[json(option)]
    pub(crate) liquidity: Option<&'a str>,
    pub(crate) timestamp: i64,
    #[json(option)]
    pub(crate) label: Option<&'a str>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct Placed<'a> {
    pub(crate) order: OrderMsg<'a>,
    pub(crate) trades: Vec<TradeMsg<'a>>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct Page<'a> {
    pub(crate) trades: Vec<TradeMsg<'a>>,
    pub(crate) has_more: bool,
}

#[derive(Debug, OfJson)]
pub(crate) struct RawLevel<'a>(pub(crate) &'a str, pub(crate) F9, pub(crate) F9);

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct BookMsg<'a> {
    #[json(rename = "type", option)]
    pub(crate) kind: Option<&'a str>,
    pub(crate) instrument_name: &'a str,
    pub(crate) timestamp: i64,
    pub(crate) change_id: u64,
    #[json(option)]
    pub(crate) prev_change_id: Option<u64>,
    pub(crate) bids: Vec<RawLevel<'a>>,
    pub(crate) asks: Vec<RawLevel<'a>>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct QuoteMsg<'a> {
    pub(crate) instrument_name: &'a str,
    pub(crate) timestamp: i64,
    #[json(option)]
    pub(crate) best_bid_price: Option<F9>,
    #[json(option)]
    pub(crate) best_bid_amount: Option<F9>,
    #[json(option)]
    pub(crate) best_ask_price: Option<F9>,
    #[json(option)]
    pub(crate) best_ask_amount: Option<F9>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct PublicTrade<'a> {
    pub(crate) trade_id: &'a str,
    pub(crate) instrument_name: &'a str,
    pub(crate) price: F9,
    pub(crate) amount: F9,
    pub(crate) direction: &'a str,
    pub(crate) timestamp: i64,
}

#[derive(Debug, OfJson)]
pub(crate) struct TickStep {
    pub(crate) above_price: F9,
    pub(crate) tick_size: F9,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
pub(crate) struct InstrumentMsg<'a> {
    pub(crate) instrument_name: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) tick_size: F9,
    #[json(default = Vec::new())]
    pub(crate) tick_size_steps: Vec<TickStep>,
    pub(crate) min_trade_amount: F9,
    pub(crate) contract_size: F9,
    pub(crate) base_currency: &'a str,
    pub(crate) quote_currency: &'a str,
    #[json(option)]
    pub(crate) settlement_currency: Option<&'a str>,
    #[json(option)]
    pub(crate) settlement_period: Option<&'a str>,
    #[json(option)]
    pub(crate) instrument_type: Option<&'a str>,
    pub(crate) expiration_timestamp: i64,
    #[json(option)]
    pub(crate) option_type: Option<&'a str>,
    #[json(option)]
    pub(crate) strike: Option<F9>,
}

#[cfg(test)]
mod fixtures {
    use std::collections::BTreeMap;
    use std::fs;

    use jsonaf::{Json, Lexer, OfJson};

    use super::{Msg, OrderMsg, Page, Placed, RpcError, TradeMsg, one_or_many, route};

    fn body(line: &str) -> Option<(char, &str)> {
        let dir = line.chars().next()?;
        let rest = line.get(2..)?.split_once(' ')?.1;
        (matches!(dir, '<' | '>') && rest.starts_with('{')).then_some((dir, rest))
    }

    fn decode(method: &str, text: &str, counts: &mut BTreeMap<&'static str, usize>) {
        let mut lx = Lexer::new(text);
        let msg = route(&mut lx).unwrap_or_else(|e| panic!("route {e:?}: {text}"));
        let kind = match msg {
            Msg::Reply { ok: false, .. } => RpcError::of_json(&mut lx).map(|_| "error"),
            Msg::Reply { .. } => match method {
                "private/buy" | "private/sell" | "private/edit" => {
                    Placed::of_json(&mut lx).map(|_| "placed")
                }
                "private/cancel" => OrderMsg::of_json(&mut lx).map(|_| "cancel"),
                "private/get_user_trades_by_currency" => {
                    Page::of_json(&mut lx).map(|_| "trade page")
                }
                _ => return,
            },
            Msg::Note { channel, .. } if channel.starts_with("user.orders") => {
                one_or_many::<OrderMsg>(&mut lx).map(|_| "user.orders")
            }
            Msg::Note { channel, .. } if channel.starts_with("user.trades") => {
                one_or_many::<TradeMsg>(&mut lx).map(|_| "user.trades")
            }
            Msg::Note { .. } | Msg::Beat { .. } => return,
        };
        let kind = kind.unwrap_or_else(|e| panic!("{method}: {e:?}: {text}"));
        *counts.entry(kind).or_default() += 1;
    }

    #[test]
    fn testnet_frames_decode() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/probe");
        let mut counts = BTreeMap::new();
        let mut files: Vec<_> = fs::read_dir(dir)
            .expect("fixtures/probe")
            .map(|e| e.expect("entry").path())
            .collect();
        files.sort();
        for f in files {
            let text = fs::read_to_string(&f).expect("read");
            let mut methods: BTreeMap<String, String> = BTreeMap::new();
            for (dir, j) in text.lines().filter_map(body) {
                let tree = Json::parse(j).expect("fixture json");
                let id = tree.get("id").map(ToString::to_string).unwrap_or_default();
                if dir == '>' {
                    let m = tree
                        .get("method")
                        .and_then(Json::as_str)
                        .unwrap_or_default();
                    methods.insert(id, m.to_owned());
                } else {
                    decode(methods.get(&id).map_or("", String::as_str), j, &mut counts);
                }
            }
        }
        for kind in [
            "placed",
            "cancel",
            "error",
            "trade page",
            "user.orders",
            "user.trades",
        ] {
            assert!(
                counts.get(kind).copied().unwrap_or(0) > 0,
                "no {kind} frame decoded: {counts:?}"
            );
        }
    }
}
