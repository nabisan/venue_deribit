use std::collections::BTreeSet;
use std::fmt::Write;

use jsonaf::{JsonOf, Lexer, Mark, OfJson, Out};
use time_ns::Time;
use venue::mock::{Exchange, Note, Reply, Resting, Target, Trade};
use venue::suite::{Bad, Sim};
use venue::{
    Frame, Frames, Instrument, InstrumentId, InstrumentKind, Level, Liquidity, OrderKind, Right,
    Side, Symbol, Tif, Value, VenueId, VenueOrderId,
};

use crate::auth::Secret;
use crate::channel::{self, ORDERS, TRADES};
use crate::wire::F9;

const PERPETUAL_EXPIRY_MS: i64 = 32_503_708_800_000;

#[derive(Debug)]
pub struct DeribitSim {
    client_id: String,
    secret: Secret,
    venue: VenueId,
    page: usize,
    subs: BTreeSet<String>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
struct AuthP<'a> {
    client_id: &'a str,
    timestamp: i64,
    signature: &'a str,
    nonce: &'a str,
}

#[derive(Debug, OfJson)]
struct HeartbeatP {
    interval: i64,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
struct CurrencyP<'a> {
    currency: &'a str,
}

#[derive(Debug, OfJson)]
struct ChannelsP {
    channels: Vec<String>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
struct PlaceP<'a> {
    instrument_name: &'a str,
    amount: F9,
    #[json(rename = "type")]
    kind: &'a str,
    label: &'a str,
    #[json(option)]
    price: Option<F9>,
    #[json(option)]
    time_in_force: Option<&'a str>,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
struct EditP<'a> {
    #[json(option)]
    order_id: Option<&'a str>,
    #[json(option)]
    label: Option<&'a str>,
    amount: F9,
    #[json(option)]
    price: Option<F9>,
}

#[derive(Debug, OfJson)]
struct IdP<'a> {
    order_id: &'a str,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
struct LabelP<'a> {
    label: &'a str,
}

#[derive(Debug, OfJson)]
struct InstrumentP<'a> {
    instrument_name: &'a str,
}

#[derive(Debug, OfJson)]
#[json(allow_extra_fields)]
struct TradesP<'a> {
    currency: &'a str,
    #[json(option)]
    start_id: Option<&'a str>,
    count: usize,
}

#[derive(Debug, JsonOf)]
struct OrderObj<'a> {
    order_id: &'a str,
    instrument_name: &'a str,
    direction: &'a str,
    order_state: &'a str,
    order_type: &'a str,
    time_in_force: &'a str,
    amount: F9,
    filled_amount: F9,
    #[json(option)]
    price: Option<F9>,
    average_price: F9,
    #[json(option)]
    label: Option<&'a str>,
    #[json(option)]
    cancel_reason: Option<&'a str>,
    post_only: bool,
    reduce_only: bool,
    creation_timestamp: i64,
    last_update_timestamp: i64,
}

#[derive(Debug, JsonOf)]
struct TradeObj<'a> {
    trade_id: &'a str,
    trade_seq: usize,
    order_id: &'a str,
    instrument_name: &'a str,
    direction: &'a str,
    price: F9,
    amount: F9,
    fee: F9,
    fee_currency: &'a str,
    liquidity: &'a str,
    state: &'a str,
    timestamp: i64,
    #[json(option)]
    label: Option<&'a str>,
    tick_direction: i64,
}

#[derive(Debug, JsonOf)]
struct PlacedObj<'a> {
    order: OrderObj<'a>,
    trades: Vec<TradeObj<'a>>,
}

#[derive(Debug, JsonOf)]
struct PageObj<'a> {
    trades: Vec<TradeObj<'a>>,
    has_more: bool,
}

#[derive(Debug, JsonOf)]
struct AuthObj<'a> {
    access_token: &'a str,
    expires_in: i64,
    refresh_token: &'a str,
    scope: &'a str,
    token_type: &'a str,
}

#[derive(Debug, JsonOf)]
struct InstrumentObj<'a> {
    instrument_name: &'a str,
    kind: &'a str,
    tick_size: F9,
    tick_size_steps: Vec<F9>,
    min_trade_amount: F9,
    contract_size: F9,
    base_currency: &'a str,
    quote_currency: &'a str,
    settlement_currency: &'a str,
    #[json(option)]
    settlement_period: Option<&'a str>,
    instrument_type: &'a str,
    expiration_timestamp: i64,
    #[json(option)]
    option_type: Option<&'a str>,
    #[json(option)]
    strike: Option<F9>,
    is_active: bool,
}

#[derive(Debug, JsonOf)]
struct LevelObj<'a>(&'a str, F9, F9);

#[derive(Debug, JsonOf)]
struct BookObj<'a> {
    #[json(rename = "type")]
    kind: &'a str,
    instrument_name: &'a str,
    timestamp: i64,
    change_id: u64,
    prev_change_id: Option<u64>,
    bids: Vec<LevelObj<'a>>,
    asks: Vec<LevelObj<'a>>,
}

#[derive(Debug, JsonOf)]
struct QuoteObj<'a> {
    instrument_name: &'a str,
    timestamp: i64,
    best_bid_price: Option<F9>,
    best_bid_amount: Option<F9>,
    best_ask_price: Option<F9>,
    best_ask_amount: Option<F9>,
}

#[derive(Debug, JsonOf)]
struct PublicTradeObj<'a> {
    trade_id: &'a str,
    trade_seq: u64,
    instrument_name: &'a str,
    price: F9,
    amount: F9,
    direction: &'a str,
    timestamp: i64,
    tick_direction: i64,
}

#[derive(Debug, JsonOf)]
struct VersionObj<'a> {
    version: &'a str,
}

fn ms(t: Time) -> i64 {
    t.unix_ns() / 1_000_000
}

fn direction(s: Side) -> &'static str {
    match s {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

fn tif(t: Tif) -> &'static str {
    match t {
        Tif::Gtc => "good_til_cancelled",
        Tif::Ioc => "immediate_or_cancel",
        Tif::Fok => "fill_or_kill",
    }
}

fn state(r: &Resting) -> &'static str {
    if r.open {
        "open"
    } else if r.filled >= r.qty {
        "filled"
    } else {
        "cancelled"
    }
}

fn nonempty(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

fn order_obj<'a>(r: &'a Resting, now: Time, reason: Option<&'static str>) -> OrderObj<'a> {
    let st = state(r);
    let (kind, price) = match r.kind {
        OrderKind::Limit(p) => ("limit", Some(p)),
        OrderKind::Market => ("market", None),
    };
    let reason = if st == "cancelled" && r.tif == Tif::Gtc {
        reason
    } else {
        None
    };
    OrderObj {
        order_id: r.voi.as_str(),
        instrument_name: r.instrument.symbol.as_str(),
        direction: direction(r.side),
        order_state: st,
        order_type: kind,
        time_in_force: tif(r.tif),
        amount: r.qty,
        filled_amount: r.filled,
        price,
        average_price: F9::default(),
        label: nonempty(&r.label),
        cancel_reason: reason,
        post_only: false,
        reduce_only: false,
        creation_timestamp: ms(now),
        last_update_timestamp: ms(now),
    }
}

fn settle(ex: &Exchange, i: InstrumentId) -> Symbol {
    ex.instruments()
        .iter()
        .find(|x| x.id == i)
        .map_or(i.symbol, |x| x.settle)
}

fn trade_obj<'a>(ex: &'a Exchange, t: &'a Trade, seq: usize, now: Time) -> TradeObj<'a> {
    let st = ex.resting(&Target::Voi(t.voi)).map_or("open", state);
    let fee_currency = ex
        .instruments()
        .iter()
        .find(|x| x.id == t.instrument)
        .map_or("BTC", |x| x.settle.as_str());
    TradeObj {
        trade_id: t.exec.as_str(),
        trade_seq: seq,
        order_id: t.voi.as_str(),
        instrument_name: t.instrument.symbol.as_str(),
        direction: direction(t.side),
        price: t.px,
        amount: t.qty,
        fee: t.fee,
        fee_currency,
        liquidity: match t.liquidity {
            Liquidity::Maker => "M",
            Liquidity::Taker => "T",
        },
        state: st,
        timestamp: ms(now),
        label: nonempty(&t.label),
        tick_direction: 0,
    }
}

fn instrument_obj(i: &Instrument) -> InstrumentObj<'_> {
    let (kind, period, option_type, strike) = match i.kind {
        InstrumentKind::Perp => ("future", Some("perpetual"), None, None),
        InstrumentKind::Future => ("future", Some("month"), None, None),
        InstrumentKind::Spot => ("spot", None, None, None),
        InstrumentKind::Option { strike, right } => (
            "option",
            Some("month"),
            Some(match right {
                Right::Call => "call",
                Right::Put => "put",
            }),
            Some(strike),
        ),
    };
    InstrumentObj {
        instrument_name: i.id.symbol.as_str(),
        kind,
        tick_size: i.tick,
        tick_size_steps: Vec::new(),
        min_trade_amount: i.lot,
        contract_size: match i.value {
            Value::Inverse(_) => i.lot,
            Value::Linear(_) => F9::lit("1"),
        },
        base_currency: i.base.as_str(),
        quote_currency: i.quote.as_str(),
        settlement_currency: i.settle.as_str(),
        settlement_period: period,
        instrument_type: if i.settle == i.base {
            "reversed"
        } else {
            "linear"
        },
        expiration_timestamp: i.expiry.map_or(PERPETUAL_EXPIRY_MS, ms),
        option_type,
        strike,
        is_active: true,
    }
}

fn envelope(
    b: &mut String,
    now: Time,
    body: impl FnOnce(&mut Out<'_>) -> Result<(), jsonaf::Error>,
) {
    let us = u64::try_from(now.unix_ns() / 1000).unwrap_or(0);
    Out::new(b)
        .object(|o| {
            o.key("jsonrpc");
            o.str("2.0");
            body(o)?;
            o.key("usIn");
            o.u64(us);
            o.key("usOut");
            o.u64(us);
            o.key("usDiff");
            o.u64(0);
            o.key("testnet");
            o.bool(true);
            Ok(())
        })
        .expect("sim reply serializes");
}

fn ok(out: &mut Frames, now: Time, id: u64, r: &impl JsonOf) {
    out.text(|b| {
        envelope(b, now, |o| {
            o.key("id");
            o.u64(id);
            o.key("result");
            r.json_of(o)
        });
    });
}

fn err(out: &mut Frames, now: Time, id: u64, code: i64, message: &str) {
    out.text(|b| {
        envelope(b, now, |o| {
            o.key("id");
            o.u64(id);
            o.key("error");
            o.object(|o| {
                o.key("code");
                o.i64(code);
                o.key("message");
                o.str(message);
                Ok(())
            })
        });
    });
}

fn notify(out: &mut Frames, channel: &str, data: &impl JsonOf) {
    out.text(|b| {
        Out::new(b)
            .object(|o| {
                o.key("jsonrpc");
                o.str("2.0");
                o.key("method");
                o.str("subscription");
                o.key("params");
                o.object(|o| {
                    o.key("channel");
                    o.str(channel);
                    o.key("data");
                    data.json_of(o)
                })
            })
            .expect("sim note serializes");
    });
}

fn reply<T>(out: &mut Frames, now: Time, id: u64, x: Reply<T>, f: impl FnOnce(&mut Frames, T)) {
    match x {
        Reply::Ok(v) => f(out, v),
        Reply::Nack { code, text } => err(out, now, id, code, &text),
        Reply::Silent => {}
    }
}

fn request(s: &str) -> (Lexer<'_>, u64, &str, Mark) {
    let mut lx = Lexer::new(s);
    let (mut id, mut method, mut params) = (None, None, None);
    lx.begin_object().expect("request object");
    while let Some(k) = lx.next_key().expect("request key") {
        match k.raw() {
            "id" => id = Some(lx.u64().expect("id")),
            "method" => method = lx.str().expect("method").as_str(),
            "params" => {
                params = Some(lx.mark());
                lx.skip().expect("params");
            }
            _ => lx.skip().expect("value"),
        }
    }
    lx.finish().expect("one request per frame");
    let p = params.expect("params");
    lx.rewind(p);
    (lx, id.expect("id"), method.expect("method"), p)
}

fn p<'a, T: OfJson<'a>>(lx: &mut Lexer<'a>) -> T {
    T::of_json(lx).expect("sim: params")
}

impl DeribitSim {
    pub fn new(client_id: &str, secret: Secret, venue: VenueId, page: usize) -> DeribitSim {
        DeribitSim {
            client_id: client_id.to_owned(),
            secret,
            venue,
            page,
            subs: BTreeSet::new(),
        }
    }

    fn instrument(&self, s: &str) -> InstrumentId {
        InstrumentId {
            venue: self.venue,
            symbol: Symbol::new(s).expect("symbol"),
        }
    }

    fn book_snapshot(&self, ex: &mut Exchange, ch: &str, now: Time, out: &mut Frames) {
        let Some(name) = ch
            .strip_prefix("book.")
            .and_then(|r| r.strip_suffix(".raw"))
        else {
            return;
        };
        let (seq, levels) = ex.book_snapshot(self.instrument(name));
        let b = book_obj(name, "snapshot", None, seq, &levels, now);
        notify(out, ch, &b);
    }

    fn canceled_note(&self, ex: &Exchange, voi: VenueOrderId, now: Time, out: &mut Frames) {
        if let Some(r) = ex.resting(&Target::Voi(voi))
            && self.subs.contains(ORDERS)
        {
            notify(out, ORDERS, &order_obj(r, now, Some("user_request")));
        }
    }

    fn trades_page(&self, ex: &Exchange, q: &TradesP<'_>) -> (Vec<usize>, bool) {
        let ours: Vec<usize> = (0..ex.fills().len())
            .filter(|&i| settle(ex, ex.fills()[i].instrument).as_str() == q.currency)
            .collect();
        let from = q.start_id.map_or(0, |id| {
            ours.iter()
                .position(|&i| ex.fills()[i].exec.as_str() == id)
                .unwrap_or(ours.len())
        });
        let n = q.count.min(self.page);
        let end = (from + n).min(ours.len());
        (ours[from..end].to_vec(), end < ours.len())
    }

    fn place(
        &self,
        ex: &mut Exchange,
        now: Time,
        id: u64,
        method: &str,
        lx: &mut Lexer<'_>,
        out: &mut Frames,
    ) {
        let q: PlaceP = p(lx);
        let side = if method == "private/buy" {
            Side::Buy
        } else {
            Side::Sell
        };
        let kind = match (q.kind, q.price) {
            ("limit", Some(px)) => OrderKind::Limit(px),
            ("market", None) => OrderKind::Market,
            _ => panic!("sim: bad order type {}", q.kind),
        };
        let t = match q.time_in_force {
            _ if kind == OrderKind::Market => Tif::Ioc,
            Some("immediate_or_cancel") => Tif::Ioc,
            Some("fill_or_kill") => Tif::Fok,
            _ => Tif::Gtc,
        };
        let x = ex.place(
            q.label,
            self.instrument(q.instrument_name),
            side,
            kind,
            t,
            q.amount,
        );
        reply(out, now, id, x, |out, voi| {
            let r = ex.resting(&Target::Voi(voi)).expect("placed");
            let placed = PlacedObj {
                order: order_obj(r, now, None),
                trades: Vec::new(),
            };
            ok(out, now, id, &placed);
        });
    }

    fn orders_frame(
        &mut self,
        ex: &mut Exchange,
        now: Time,
        id: u64,
        method: &str,
        lx: &mut Lexer<'_>,
        out: &mut Frames,
    ) {
        match method {
            "private/buy" | "private/sell" => self.place(ex, now, id, method, lx, out),
            "private/edit" | "private/edit_by_label" => {
                let q: EditP = p(lx);
                let t = match (q.order_id, q.label) {
                    (Some(v), _) => Target::Voi(VenueOrderId::new(v).expect("voi")),
                    (None, Some(l)) => Target::Label(l.to_owned()),
                    (None, None) => panic!("sim: edit without order_id or label"),
                };
                let x = ex.amend(&t, q.price, Some(q.amount));
                reply(out, now, id, x, |out, r| {
                    let placed = PlacedObj {
                        order: order_obj(&r, now, None),
                        trades: Vec::new(),
                    };
                    ok(out, now, id, &placed);
                });
            }
            "private/cancel" => {
                let q: IdP = p(lx);
                let x = ex.cancel(&Target::Voi(VenueOrderId::new(q.order_id).expect("voi")));
                reply(out, now, id, x, |out, voi| {
                    let r = ex.resting(&Target::Voi(voi)).expect("canceled");
                    ok(out, now, id, &order_obj(r, now, Some("user_request")));
                    self.canceled_note(ex, voi, now, out);
                });
            }
            "private/cancel_by_label" => {
                let q: LabelP = p(lx);
                match ex.cancel(&Target::Label(q.label.to_owned())) {
                    Reply::Ok(voi) => {
                        ok(out, now, id, &1u64);
                        self.canceled_note(ex, voi, now, out);
                    }
                    Reply::Nack { code: 11_044, .. } => ok(out, now, id, &0u64),
                    Reply::Nack { code, text } => err(out, now, id, code, &text),
                    Reply::Silent => {}
                }
            }
            "private/cancel_all" | "private/cancel_all_by_instrument" => {
                let inst = (method == "private/cancel_all_by_instrument").then(|| {
                    let q: InstrumentP = p(lx);
                    self.instrument(q.instrument_name)
                });
                reply(out, now, id, ex.cancel_all(inst), |out, n| {
                    ok(out, now, id, &u64::try_from(n).expect("count fits"));
                });
            }
            "private/get_open_orders" => {
                let v: Vec<OrderObj> = ex.open().map(|r| order_obj(r, now, None)).collect();
                ok(out, now, id, &v);
            }
            "private/get_user_trades_by_currency" => {
                let q: TradesP = p(lx);
                let (idx, has_more) = self.trades_page(ex, &q);
                let trades = idx
                    .iter()
                    .map(|&i| trade_obj(ex, &ex.fills()[i], i, now))
                    .collect();
                ok(out, now, id, &PageObj { trades, has_more });
            }
            _ => panic!("deribit sim: unexpected method {method}"),
        }
    }
}

fn book_obj<'a>(
    name: &'a str,
    kind: &'a str,
    prev: Option<u64>,
    seq: u64,
    ls: &[Level],
    now: Time,
) -> BookObj<'a> {
    let lv = |side: Side| {
        ls.iter()
            .filter(|l| l.side == side)
            .map(|l| LevelObj(if l.qty.is_zero() { "delete" } else { "new" }, l.px, l.qty))
            .collect()
    };
    BookObj {
        kind,
        instrument_name: name,
        timestamp: ms(now),
        change_id: seq,
        prev_change_id: prev,
        bids: lv(Side::Buy),
        asks: lv(Side::Sell),
    }
}

impl Sim for DeribitSim {
    fn link_up(&mut self, _: &mut Exchange) {
        self.subs.clear();
    }

    fn frame(&mut self, ex: &mut Exchange, now: Time, f: Frame<'_>, out: &mut Frames) {
        let Frame::Text(s) = f else {
            panic!("deribit sim: binary frame")
        };
        let (mut lx, id, method, _) = request(s);
        let lx = &mut lx;
        match method {
            "public/auth" => {
                let q: AuthP = p(lx);
                if q.client_id == self.client_id
                    && q.signature == self.secret.sign(q.timestamp, q.nonce)
                {
                    let a = AuthObj {
                        access_token: "sim-access",
                        expires_in: 31_536_000,
                        refresh_token: "sim-refresh",
                        scope: "connection mainaccount trade:read_write",
                        token_type: "bearer",
                    };
                    ok(out, now, id, &a);
                } else {
                    err(out, now, id, 13_004, "invalid_credentials");
                }
            }
            "public/set_heartbeat" => {
                let q: HeartbeatP = p(lx);
                if (10..=300).contains(&q.interval) {
                    ok(out, now, id, &"ok");
                } else {
                    err(out, now, id, -32_602, "Invalid params");
                }
            }
            "private/enable_cancel_on_disconnect" => ok(out, now, id, &"ok"),
            "public/test" => ok(out, now, id, &VersionObj { version: "1.2.26" }),
            "public/get_instruments" => {
                let q: CurrencyP = p(lx);
                let v: Vec<InstrumentObj> = ex
                    .instruments()
                    .iter()
                    .filter(|i| i.settle.as_str() == q.currency)
                    .map(instrument_obj)
                    .collect();
                ok(out, now, id, &v);
            }
            "private/subscribe" => {
                let q: ChannelsP = p(lx);
                for c in &q.channels {
                    self.subs.insert(c.clone());
                }
                ok(out, now, id, &q.channels);
                for c in &q.channels {
                    self.book_snapshot(ex, c, now, out);
                }
            }
            "private/unsubscribe" => {
                let q: ChannelsP = p(lx);
                let gone: Vec<&String> =
                    q.channels.iter().filter(|c| self.subs.remove(*c)).collect();
                ok(out, now, id, &gone);
            }
            _ => self.orders_frame(ex, now, id, method, lx, out),
        }
    }

    fn note(&mut self, ex: &Exchange, now: Time, n: &Note, out: &mut Frames) {
        match n {
            Note::Fill(t) => {
                if self.subs.contains(TRADES) {
                    let seq = ex
                        .fills()
                        .iter()
                        .position(|x| x.exec == t.exec)
                        .unwrap_or(0);
                    notify(out, TRADES, &vec![trade_obj(ex, t, seq, now)]);
                }
            }
            Note::Closed { voi, expired, .. } => {
                if let Some(r) = ex.resting(&Target::Voi(*voi))
                    && self.subs.contains(ORDERS)
                {
                    let reason = (!*expired).then_some("user_request");
                    notify(out, ORDERS, &order_obj(r, now, reason));
                }
            }
            Note::Book {
                instrument,
                prev,
                seq,
                levels,
            } => {
                let ch = channel::name(venue::SubKey {
                    instrument: *instrument,
                    stream: venue::Stream::Book { depth: 0 },
                });
                if self.subs.contains(&ch) {
                    let b = book_obj(
                        instrument.symbol.as_str(),
                        "change",
                        Some(*prev),
                        *seq,
                        levels,
                        now,
                    );
                    notify(out, &ch, &b);
                }
            }
            Note::Trade {
                instrument,
                id,
                px,
                qty,
                aggressor,
            } => {
                let ch = channel::name(venue::SubKey {
                    instrument: *instrument,
                    stream: venue::Stream::Trades,
                });
                if self.subs.contains(&ch) {
                    let t = PublicTradeObj {
                        trade_id: id.as_str(),
                        trade_seq: 1,
                        instrument_name: instrument.symbol.as_str(),
                        price: *px,
                        amount: *qty,
                        direction: direction(*aggressor),
                        timestamp: ms(now),
                        tick_direction: 0,
                    };
                    notify(out, &ch, &vec![t]);
                }
            }
            Note::Quote {
                instrument,
                bid,
                ask,
            } => {
                let ch = channel::name(venue::SubKey {
                    instrument: *instrument,
                    stream: venue::Stream::Quotes,
                });
                if self.subs.contains(&ch) {
                    let q = QuoteObj {
                        instrument_name: instrument.symbol.as_str(),
                        timestamp: ms(now),
                        best_bid_price: bid.map(|b| b.0),
                        best_bid_amount: bid.map(|b| b.1),
                        best_ask_price: ask.map(|a| a.0),
                        best_ask_amount: ask.map(|a| a.1),
                    };
                    notify(out, &ch, &q);
                }
            }
        }
    }

    fn bad(&mut self, ex: &Exchange, b: Bad, out: &mut Frames) {
        match b {
            Bad::Unparseable => out.text(|s| s.push_str("@@@")),
            Bad::Precision => {
                let o = ex.open().next().expect("an open order");
                let label = &o.label;
                out.text(|s| {
                    let _ = write!(
                        s,
                        concat!(
                            r#"{{"jsonrpc":"2.0","method":"subscription","params":{{"channel":"{TRADES}","#,
                            r#""data":[{{"trade_id":"xbad","order_id":"{}","instrument_name":"{}","#,
                            r#""direction":"buy","price":100.0000000001,"amount":{},"fee":0,"#,
                            r#""fee_currency":"BTC","liquidity":"M","timestamp":0,"label":"{}"}}]}}}}"#
                        ),
                        o.voi,
                        o.instrument.symbol,
                        o.qty,
                        label,
                        TRADES = TRADES
                    );
                });
            }
        }
    }
}
