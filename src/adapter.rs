use std::collections::BTreeMap;

use jsonaf::{JsonOf, Lexer, OfJson};
use time_ns::{Span, Time};
use venue::book::{Seq, Sequencer};
use venue::budget::{Budget, Class};
use venue::orders::{Fact, Gate, Orders};
use venue::session::{Phase, Session};
use venue::{
    Adapter, Address, Amend, Caps, ClientOrderId, Command, Deny, Event, ExecId, Fault, Fill, Flags,
    Frame, Instrument, InstrumentId, Kinds, Level, Link, Liquidity, MarketEvent, Open, Order,
    OrderEvent, OrderKind, Out, Px, Reject, Side, Stream, SubKey, Symbol, Tag, Tif, TradeId, Ts,
    VenueId, VenueOrderId, Why,
};

use crate::auth::Secret;
use crate::channel::{self, Chan};
use crate::instrument::{self, Ticks, ms};
use crate::rpc::{self, Empty};
use crate::wire::{
    self, AuthResult, BookMsg, InstrumentMsg, Msg, OrderMsg, Page, Placed, PublicTrade, QuoteMsg,
    RpcError, TradeMsg,
};

pub const CAPS: Caps = Caps {
    kinds: Kinds {
        market: true,
        ioc: true,
        fok: true,
    },
    flags: Flags {
        post_only: true,
        reduce_only: true,
    },
    amend: Amend::InPlace,
    address: Address::ClientId,
    cancel_all: true,
};

const SKEW: Span = Span::seconds(60);

#[derive(Clone, Debug)]
pub struct Settings {
    pub client_id: String,
    pub secret: Secret,
    pub currencies: Vec<Symbol>,
    pub venue: VenueId,
    pub tag: Tag,
    pub heartbeat: Span,
    pub ack_timeout: Span,
    pub budget: Budget,
    pub lookback: Span,
    pub page: u32,
    pub cancel_on_disconnect: bool,
    pub trading: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Req {
    Auth,
    Login,
    Instruments,
    Test,
    Subscribe,
    Unsubscribe,
    Resync(SubKey),
    Opens,
    Trades(Symbol, Option<ExecId>),
    Submit(ClientOrderId),
    Amend(ClientOrderId),
    Cancel(ClientOrderId),
    CancelByLabel(ClientOrderId),
    CancelAll,
}

#[derive(Debug, Default)]
struct Sync {
    subscribed: bool,
    opens: Option<Vec<Open>>,
    fills: Vec<(Option<ClientOrderId>, Fill)>,
    waiting: usize,
    held: Vec<Fact>,
}

#[derive(Debug)]
pub struct Deribit {
    s: Settings,
    session: Session,
    orders: Orders,
    budget: Budget,
    books: Sequencer,
    instruments: BTreeMap<InstrumentId, (Instrument, Ticks)>,
    pending: BTreeMap<u64, Req>,
    asked: BTreeMap<u64, Vec<String>>,
    next_id: u64,
    link: u64,
    login: Option<usize>,
    sync: Option<Sync>,
    first: bool,
    down_at: Option<Time>,
    auth_due: Option<Time>,
    sync_due: Option<Time>,
    label: String,
}

fn send(out: &mut Out, id: u64, method: &str, params: &impl JsonOf) {
    out.frames.text(|b| rpc::write(b, id, method, params));
}

fn de<'a, T: OfJson<'a>>(lx: &mut Lexer<'a>) -> Result<T, Fault> {
    T::of_json(lx).map_err(|e| wire::fault(&e))
}

fn side(s: &str) -> Result<Side, Fault> {
    match s {
        "buy" => Ok(Side::Buy),
        "sell" => Ok(Side::Sell),
        _ => Err(Fault::Protocol("direction is neither buy nor sell")),
    }
}

fn voi(s: &str) -> Result<VenueOrderId, Fault> {
    VenueOrderId::new(s).ok_or(Fault::Protocol("order_id longer than 31 bytes"))
}

fn symbol(s: &str) -> Result<Symbol, Fault> {
    Symbol::new(s).ok_or(Fault::Protocol("instrument_name longer than 31 bytes"))
}

fn expired(o: &OrderMsg<'_>) -> bool {
    matches!(
        o.time_in_force,
        Some("immediate_or_cancel" | "fill_or_kill")
    ) || matches!(o.cancel_reason, None | Some("settlement"))
}

fn changed(order: &Order, o: &OrderMsg<'_>) -> bool {
    let px = match (order.kind, o.price.0) {
        (OrderKind::Limit(a), Some(b)) => a != b,
        _ => false,
    };
    px || order.qty != o.amount
}

fn level(l: &wire::RawLevel<'_>, side: Side) -> Result<Level, Fault> {
    let qty = match l.0 {
        "new" | "change" => l.2,
        "delete" => Px::default(),
        _ => return Err(Fault::Protocol("book action is not new, change or delete")),
    };
    Ok(Level { side, px: l.1, qty })
}

fn deny(now: Time, cmd: Command, out: &mut Out) {
    let reason = Reject::Denied(Deny::Unsupported);
    let ts = Ts::local(now);
    let e = match cmd {
        Command::Submit(o) => OrderEvent::Rejected {
            coid: o.coid,
            reason,
            ts,
        },
        Command::Amend { coid, .. } => OrderEvent::AmendRejected { coid, reason, ts },
        Command::Cancel { coid } => OrderEvent::CancelRejected { coid, reason, ts },
        _ => return,
    };
    out.emit(Event::Order(e));
}

impl Deribit {
    pub fn new(s: Settings, instruments: &[Instrument]) -> Deribit {
        Deribit {
            session: Session::new(s.heartbeat),
            orders: Orders::new(s.ack_timeout),
            budget: s.budget,
            books: Sequencer::default(),
            instruments: instruments
                .iter()
                .map(|i| {
                    let t = Ticks {
                        base: i.tick,
                        steps: Vec::new(),
                    };
                    (i.id, (*i, t))
                })
                .collect(),
            pending: BTreeMap::new(),
            asked: BTreeMap::new(),
            next_id: 0,
            link: 0,
            login: None,
            sync: None,
            first: true,
            down_at: None,
            auth_due: None,
            sync_due: None,
            label: String::new(),
            s,
        }
    }

    pub fn orders(&self) -> &Orders {
        &self.orders
    }

    fn id(&mut self, r: Req) -> u64 {
        self.next_id += 1;
        self.pending.insert(self.next_id, r);
        self.next_id
    }

    fn instrument_id(&self, s: &str) -> Result<InstrumentId, Fault> {
        Ok(InstrumentId {
            venue: self.s.venue,
            symbol: symbol(s)?,
        })
    }

    fn coid(&self, label: Option<&str>) -> Option<ClientOrderId> {
        label.and_then(|l| self.s.tag.parse(l))
    }

    fn label_of(&mut self, coid: ClientOrderId) -> String {
        self.label.clear();
        self.s.tag.label(coid, &mut self.label);
        self.label.clone()
    }

    fn apply(&mut self, f: Fact, now: Time, out: &mut Out) {
        match &mut self.sync {
            Some(s) => s.held.push(f),
            None => self.orders.apply(f, now, out),
        }
    }

    fn auth(&mut self, now: Time, out: &mut Out) {
        let id = self.id(Req::Auth);
        let ts = now.unix_ns() / 1_000_000;
        let nonce = format!("{}.{id}", self.link);
        let signature = self.s.secret.sign(ts, &nonce);
        let p = rpc::Auth {
            grant_type: "client_signature",
            client_id: &self.s.client_id,
            timestamp: ts,
            signature: &signature,
            nonce: &nonce,
            data: "",
        };
        send(out, id, "public/auth", &p);
    }

    fn login_steps(&mut self, out: &mut Out) {
        let secs = self.s.heartbeat.ns() / 1_000_000_000;
        let id = self.id(Req::Login);
        send(
            out,
            id,
            "public/set_heartbeat",
            &rpc::Heartbeat {
                interval: secs.clamp(10, 300),
            },
        );
        let mut n = 1;
        if self.s.cancel_on_disconnect {
            let id = self.id(Req::Login);
            let p = rpc::Scope {
                scope: "connection",
            };
            send(out, id, "private/enable_cancel_on_disconnect", &p);
            n += 1;
        }
        for i in 0..self.s.currencies.len() {
            let cur = self.s.currencies[i];
            let id = self.id(Req::Instruments);
            let p = rpc::Instruments {
                currency: cur.as_str(),
                expired: false,
            };
            send(out, id, "public/get_instruments", &p);
            n += 1;
        }
        self.login = Some(n);
    }

    fn login_done(&mut self, now: Time, out: &mut Out) {
        if let Some(n) = &mut self.login {
            *n -= 1;
            if *n == 0 && self.session.phase() == Phase::Login {
                self.begin_sync(now, true, out);
            }
        }
    }

    fn subscribe(&mut self, channels: Vec<String>, out: &mut Out) {
        let id = self.id(Req::Subscribe);
        self.asked.insert(id, channels);
        let p = rpc::Channels {
            channels: &self.asked[&id],
        };
        send(out, id, "private/subscribe", &p);
    }

    fn since(&self, now: Time) -> Time {
        match (self.first, self.down_at) {
            (true, _) => now - self.s.lookback,
            (false, Some(d)) => d - SKEW,
            (false, None) => now - self.s.ack_timeout - SKEW,
        }
    }

    fn trades(&mut self, cur: Symbol, start: Result<i64, ExecId>, out: &mut Out) {
        let from = start.err();
        let id = self.id(Req::Trades(cur, from));
        let p = rpc::Trades {
            currency: cur.as_str(),
            start_timestamp: start.ok(),
            start_id: from.as_ref().map(ExecId::as_str),
            count: self.s.page,
            sorting: "asc",
        };
        send(out, id, "private/get_user_trades_by_currency", &p);
    }

    fn begin_sync(&mut self, now: Time, resubscribe: bool, out: &mut Out) {
        self.session.syncing(now, out);
        self.sync_due = Some(now + self.s.heartbeat * 2);
        let mut channels = Vec::new();
        if resubscribe {
            if self.s.trading {
                channels.push(channel::ORDERS.to_owned());
                channels.push(channel::TRADES.to_owned());
            }
            let keys: Vec<SubKey> = self.session.subs().copied().collect();
            for k in keys {
                if let Stream::Book { .. } = k.stream {
                    self.books.reset(k);
                }
                channels.push(channel::name(k));
            }
        }
        let subscribed = channels.is_empty();
        if !subscribed {
            self.subscribe(channels, out);
        }
        let mut waiting = 0;
        if self.s.trading {
            let id = self.id(Req::Opens);
            send(out, id, "private/get_open_orders", &Empty);
            let start = self.since(now).unix_ns() / 1_000_000;
            for i in 0..self.s.currencies.len() {
                self.trades(self.s.currencies[i], Ok(start), out);
                waiting += 1;
            }
        }
        self.sync = Some(Sync {
            subscribed,
            opens: (!self.s.trading).then(Vec::new),
            waiting,
            ..Sync::default()
        });
        self.maybe_ready(now, out);
    }

    fn maybe_ready(&mut self, now: Time, out: &mut Out) {
        let done = self
            .sync
            .as_ref()
            .is_some_and(|s| s.subscribed && s.opens.is_some() && s.waiting == 0);
        if !done {
            return;
        }
        let s = self.sync.take().expect("sync");
        self.orders
            .reconcile(&s.opens.expect("opens"), s.fills, now, out);
        for f in s.held {
            self.orders.apply(f, now, out);
        }
        if out.close.is_none() {
            self.session.set_ready(now, out);
            self.first = false;
            self.down_at = None;
            self.sync_due = None;
        }
    }

    fn fill(&self, now: Time, t: &TradeMsg<'_>) -> Result<(Option<ClientOrderId>, Fill), Fault> {
        let liquidity = match t.liquidity {
            Some("M") => Liquidity::Maker,
            Some("T") => Liquidity::Taker,
            _ => return Err(Fault::Protocol("trade without liquidity M or T")),
        };
        let fill = Fill {
            instrument: self.instrument_id(t.instrument_name)?,
            side: side(t.direction)?,
            voi: Some(voi(t.order_id)?),
            exec: ExecId::new(t.trade_id)
                .ok_or(Fault::Protocol("trade_id longer than 31 bytes"))?,
            px: t.price,
            qty: t.amount,
            fee: t.fee,
            fee_asset: symbol(t.fee_currency)?,
            liquidity,
            ts: Ts {
                venue: Some(ms(t.timestamp)),
                recv: now,
            },
        };
        Ok((self.coid(t.label), fill))
    }

    fn fills(&mut self, now: Time, ts: &[TradeMsg<'_>], out: &mut Out) -> Result<(), Fault> {
        for t in ts {
            let (coid, fill) = self.fill(now, t)?;
            self.apply(Fact::Fill { coid, fill }, now, out);
        }
        Ok(())
    }

    fn order(
        &mut self,
        now: Time,
        o: &OrderMsg<'_>,
        hint: Option<ClientOrderId>,
        out: &mut Out,
    ) -> Result<(), Fault> {
        let coid = self.coid(o.label).or(hint);
        let voi = voi(o.order_id)?;
        let venue_ts = o.last_update_timestamp.map(ms);
        match o.order_state {
            "open" | "speed_bumped" | "filled" => {
                let Some(coid) = coid else { return Ok(()) };
                self.apply(
                    Fact::Ack {
                        coid,
                        voi,
                        venue_ts,
                    },
                    now,
                    out,
                );
                let amended = o.order_state != "filled"
                    && self.orders.get(coid).is_some_and(|e| changed(&e.order, o));
                if amended {
                    let px = match (self.orders.get(coid).map(|e| e.order.kind), o.price.0) {
                        (Some(OrderKind::Limit(old)), p) => p.unwrap_or(old),
                        (_, p) => p.unwrap_or_default(),
                    };
                    let f = Fact::Amended {
                        coid: Some(coid),
                        voi: Some(voi),
                        px,
                        qty: o.amount,
                        venue_ts,
                    };
                    self.apply(f, now, out);
                }
            }
            "cancelled" => {
                let (coid, voi) = (coid, Some(voi));
                let f = if expired(o) {
                    Fact::Expired {
                        coid,
                        voi,
                        venue_ts,
                    }
                } else {
                    Fact::Canceled {
                        coid,
                        voi,
                        venue_ts,
                    }
                };
                self.apply(f, now, out);
            }
            "rejected" if o.cancel_reason.is_some() => {
                let f = Fact::Canceled {
                    coid,
                    voi: Some(voi),
                    venue_ts,
                };
                self.apply(f, now, out);
            }
            "rejected" => {
                if let Some(coid) = coid {
                    let text = o.reject_reason.unwrap_or("rejected").to_owned();
                    let f = Fact::Nack {
                        coid,
                        code: 0,
                        text,
                        venue_ts,
                    };
                    self.apply(f, now, out);
                }
            }
            "untriggered" | "triggered" => {}
            _ => return Err(Fault::Protocol("unknown order_state")),
        }
        Ok(())
    }

    fn open(&self, o: &OrderMsg<'_>) -> Result<Open, Fault> {
        Ok(Open {
            coid: self.coid(o.label),
            voi: voi(o.order_id)?,
            instrument: self.instrument_id(o.instrument_name)?,
            side: side(o.direction)?,
            kind: o.price.0.map_or(OrderKind::Market, OrderKind::Limit),
            qty: o.amount,
            filled: o.filled_amount,
        })
    }

    fn reply(
        &mut self,
        now: Time,
        id: u64,
        r: Req,
        lx: &mut Lexer<'_>,
        out: &mut Out,
    ) -> Result<(), Fault> {
        match r {
            Req::Auth => {
                let a: AuthResult = de(lx)?;
                if self.s.trading && !a.scope.split(' ').any(|p| p == "trade:read_write") {
                    return Err(Fault::Protocol("auth scope lacks trade:read_write"));
                }
                self.auth_due = Some(now + Span::milliseconds(a.expires_in.saturating_mul(800)));
                if self.login.is_none() && self.session.phase() == Phase::Login {
                    self.login_steps(out);
                }
            }
            Req::Login => self.login_done(now, out),
            Req::Instruments => {
                let v: Vec<InstrumentMsg> = de(lx)?;
                for m in &v {
                    let Some((i, t)) = instrument::map(m, self.s.venue) else {
                        continue;
                    };
                    if self.instruments.get(&i.id).is_none_or(|(old, _)| *old != i) {
                        out.emit(Event::Instrument(i));
                    }
                    self.instruments.insert(i.id, (i, t));
                }
                self.login_done(now, out);
            }
            Req::Test | Req::Unsubscribe => {}
            Req::Subscribe => self.subscribed(now, id, lx, out)?,
            Req::Resync(k) => self.resubscribe(k, out),
            Req::Opens => {
                let v: Vec<OrderMsg> = de(lx)?;
                let opens = v.iter().map(|o| self.open(o)).collect::<Result<_, _>>()?;
                if let Some(s) = &mut self.sync {
                    s.opens = Some(opens);
                }
                self.maybe_ready(now, out);
            }
            Req::Trades(cur, from) => self.page(now, cur, from, lx, out)?,
            Req::Submit(coid) | Req::Amend(coid) => {
                let p: Placed = de(lx)?;
                self.order(now, &p.order, Some(coid), out)?;
                self.fills(now, &p.trades, out)?;
            }
            Req::Cancel(coid) => {
                let o: OrderMsg = de(lx)?;
                self.order(now, &o, Some(coid), out)?;
            }
            Req::CancelByLabel(coid) => {
                if de::<u64>(lx)? == 0 {
                    let f = Fact::CancelNack {
                        coid,
                        code: 0,
                        text: "no open order with this label".to_owned(),
                    };
                    self.apply(f, now, out);
                }
            }
            Req::CancelAll => {
                de::<u64>(lx)?;
            }
        }
        Ok(())
    }

    fn subscribed(
        &mut self,
        now: Time,
        id: u64,
        lx: &mut Lexer<'_>,
        out: &mut Out,
    ) -> Result<(), Fault> {
        let got: Vec<&str> = de(lx)?;
        let asked = self.asked.remove(&id).unwrap_or_default();
        if asked.iter().any(|a| !got.contains(&a.as_str())) {
            return Err(Fault::Protocol("subscribe left out a channel"));
        }
        if let Some(s) = &mut self.sync {
            s.subscribed = true;
        }
        self.maybe_ready(now, out);
        Ok(())
    }

    fn page(
        &mut self,
        now: Time,
        cur: Symbol,
        from: Option<ExecId>,
        lx: &mut Lexer<'_>,
        out: &mut Out,
    ) -> Result<(), Fault> {
        let p: Page = de(lx)?;
        let mut fills = Vec::with_capacity(p.trades.len());
        for t in &p.trades {
            fills.push(self.fill(now, t)?);
        }
        let Some(s) = &mut self.sync else {
            return Ok(());
        };
        s.fills.extend(fills);
        if p.has_more {
            let last = p
                .trades
                .last()
                .and_then(|t| ExecId::new(t.trade_id))
                .filter(|l| Some(*l) != from)
                .ok_or(Fault::Protocol("trade paging made no progress"))?;
            self.trades(cur, Err(last), out);
        } else {
            s.waiting -= 1;
            self.maybe_ready(now, out);
        }
        Ok(())
    }

    fn resubscribe(&mut self, k: SubKey, out: &mut Out) {
        if self.session.subscribed(&k) {
            self.subscribe(vec![channel::name(k)], out);
        }
    }

    fn refused(&mut self, now: Time, r: Req, e: &RpcError, out: &mut Out) -> Result<(), Fault> {
        if e.code == 13_032 {
            return Err(Fault::Protocol("order label is not unique"));
        }
        let (code, text) = (e.code, e.text());
        let f = match r {
            Req::Submit(coid) => Fact::Nack {
                coid,
                code,
                text,
                venue_ts: None,
            },
            Req::Amend(coid) => Fact::AmendNack { coid, code, text },
            Req::Cancel(coid) | Req::CancelByLabel(coid) => Fact::CancelNack { coid, code, text },
            Req::Resync(k) => {
                self.resubscribe(k, out);
                return Ok(());
            }
            Req::CancelAll | Req::Test | Req::Unsubscribe => return Ok(()),
            Req::Auth => return Err(Fault::Protocol("auth refused")),
            Req::Login | Req::Instruments => return Err(Fault::Protocol("login request refused")),
            Req::Subscribe | Req::Opens | Req::Trades(..) => {
                return Err(Fault::Protocol("sync request refused"));
            }
        };
        self.apply(f, now, out);
        Ok(())
    }

    fn note(
        &mut self,
        now: Time,
        ch: &str,
        lx: &mut Lexer<'_>,
        out: &mut Out,
    ) -> Result<(), Fault> {
        match channel::parse(ch).ok_or(Fault::Protocol("notification on an unknown channel"))? {
            Chan::Orders => {
                let v: Vec<OrderMsg> = wire::one_or_many(lx).map_err(|e| wire::fault(&e))?;
                for o in &v {
                    self.order(now, o, None, out)?;
                }
            }
            Chan::Trades => {
                let v: Vec<TradeMsg> = de(lx)?;
                self.fills(now, &v, out)?;
            }
            Chan::Book(_) => self.book(now, &de(lx)?, out)?,
            Chan::Quote(_) => {
                let q: QuoteMsg = de(lx)?;
                let instrument = self.instrument_id(q.instrument_name)?;
                let key = SubKey {
                    instrument,
                    stream: Stream::Quotes,
                };
                if self.session.subscribed(&key) {
                    out.emit(Event::Market(MarketEvent::Quote {
                        instrument,
                        bid: q.best_bid_price.zip(q.best_bid_amount),
                        ask: q.best_ask_price.zip(q.best_ask_amount),
                        ts: Ts {
                            venue: Some(ms(q.timestamp)),
                            recv: now,
                        },
                    }));
                }
            }
            Chan::Public(_) => {
                let v: Vec<PublicTrade> = de(lx)?;
                for t in &v {
                    let instrument = self.instrument_id(t.instrument_name)?;
                    let key = SubKey {
                        instrument,
                        stream: Stream::Trades,
                    };
                    if !self.session.subscribed(&key) {
                        continue;
                    }
                    out.emit(Event::Market(MarketEvent::Trade {
                        instrument,
                        id: TradeId::new(t.trade_id)
                            .ok_or(Fault::Protocol("trade_id longer than 31 bytes"))?,
                        px: t.price,
                        qty: t.amount,
                        aggressor: side(t.direction).ok(),
                        ts: Ts {
                            venue: Some(ms(t.timestamp)),
                            recv: now,
                        },
                    }));
                }
            }
        }
        Ok(())
    }

    fn book(&mut self, now: Time, b: &BookMsg<'_>, out: &mut Out) -> Result<(), Fault> {
        let instrument = self.instrument_id(b.instrument_name)?;
        let Some(key) = self
            .session
            .subs()
            .find(|k| k.instrument == instrument && matches!(k.stream, Stream::Book { .. }))
            .copied()
        else {
            return Ok(());
        };
        let snapshot = b.kind != Some("change");
        let emit = if snapshot {
            self.books.snapshot(key, b.change_id);
            true
        } else {
            let prev = b
                .prev_change_id
                .ok_or(Fault::Protocol("book change without prev_change_id"))?;
            match self.books.delta(key, prev, b.change_id) {
                Seq::InOrder => true,
                Seq::Gap => {
                    out.emit(Event::Market(MarketEvent::Gap {
                        key,
                        ts: Ts::local(now),
                    }));
                    let id = self.id(Req::Resync(key));
                    let ch = vec![channel::name(key)];
                    send(
                        out,
                        id,
                        "private/unsubscribe",
                        &rpc::Channels { channels: &ch },
                    );
                    false
                }
                Seq::Stale | Seq::Syncing => false,
            }
        };
        if emit {
            let mut levels = Vec::with_capacity(b.bids.len() + b.asks.len());
            for l in &b.bids {
                levels.push(level(l, Side::Buy)?);
            }
            for l in &b.asks {
                levels.push(level(l, Side::Sell)?);
            }
            out.emit(Event::Market(MarketEvent::Book {
                instrument,
                seq: b.change_id,
                snapshot,
                levels,
                ts: Ts {
                    venue: Some(ms(b.timestamp)),
                    recv: now,
                },
            }));
        }
        Ok(())
    }

    fn on_text(&mut self, now: Time, s: &str, out: &mut Out) -> Result<(), Fault> {
        let mut lx = Lexer::new(s);
        match wire::route(&mut lx).map_err(|e| wire::fault(&e))? {
            Msg::Beat { test } => {
                if test {
                    let id = self.id(Req::Test);
                    send(out, id, "public/test", &Empty);
                }
                Ok(())
            }
            Msg::Reply { id, ok, .. } => {
                let Some(r) = self.pending.remove(&id) else {
                    return Ok(());
                };
                if ok {
                    self.reply(now, id, r, &mut lx, out)
                } else {
                    let e: RpcError = de(&mut lx)?;
                    self.asked.remove(&id);
                    self.refused(now, r, &e, out)
                }
            }
            Msg::Note { channel, .. } => self.note(now, channel, &mut lx, out),
        }
    }

    fn gate_instrument(&self, id: InstrumentId, px: Option<Px>) -> Option<Instrument> {
        let (i, t) = self.instruments.get(&id)?;
        let mut i = *i;
        if let Some(p) = px {
            i.tick = t.tick_at(p);
        }
        Some(i)
    }

    fn submit(&mut self, now: Time, o: Order, out: &mut Out) {
        let px = match o.kind {
            OrderKind::Limit(p) => Some(p),
            OrderKind::Market => None,
        };
        let inst = self.gate_instrument(o.instrument, px);
        let mut caps = CAPS;
        caps.flags.post_only = o.tif == Tif::Gtc;
        caps.kinds.fok = px.is_some();
        let mut g = Gate {
            caps,
            instrument: inst.as_ref(),
            ready: self.session.ready(),
            budget: &mut self.budget,
        };
        if !self.orders.submit(now, o, &mut g, out) {
            return;
        }
        let label = self.label_of(o.coid);
        let tif = match (o.kind, o.tif) {
            (OrderKind::Market, _) => None,
            (_, Tif::Ioc) => Some("immediate_or_cancel"),
            (_, Tif::Fok) => Some("fill_or_kill"),
            (_, Tif::Gtc) => Some("good_til_cancelled"),
        };
        let flag = |b: bool| b.then_some(true);
        let p = rpc::Place {
            instrument_name: o.instrument.symbol.as_str(),
            amount: o.qty,
            kind: if px.is_some() { "limit" } else { "market" },
            label: &label,
            price: px,
            time_in_force: tif,
            post_only: flag(o.post_only),
            reject_post_only: flag(o.post_only),
            reduce_only: flag(o.reduce_only),
        };
        let method = match o.side {
            Side::Buy => "private/buy",
            Side::Sell => "private/sell",
        };
        let id = self.id(Req::Submit(o.coid));
        send(out, id, method, &p);
    }

    fn amend(
        &mut self,
        now: Time,
        coid: ClientOrderId,
        px: Option<Px>,
        qty: Option<Px>,
        out: &mut Out,
    ) {
        let inst = self
            .orders
            .get(coid)
            .and_then(|e| self.gate_instrument(e.order.instrument, px));
        let mut g = Gate {
            caps: CAPS,
            instrument: inst.as_ref(),
            ready: self.session.ready(),
            budget: &mut self.budget,
        };
        let Some(e) = self.orders.amend(now, coid, px, qty, &mut g, out) else {
            return;
        };
        let OrderKind::Limit(old) = e.order.kind else {
            return;
        };
        let label = self.label_of(coid);
        let post = e.order.post_only.then_some(true);
        let v = e.voi.map(|v| v.as_str().to_owned());
        let p = rpc::Edit {
            order_id: v.as_deref(),
            label: v.is_none().then_some(label.as_str()),
            instrument_name: v.is_none().then_some(e.order.instrument.symbol.as_str()),
            amount: qty.unwrap_or(e.order.qty),
            price: Some(px.unwrap_or(old)),
            post_only: post,
            reject_post_only: post,
        };
        let method = if v.is_some() {
            "private/edit"
        } else {
            "private/edit_by_label"
        };
        let id = self.id(Req::Amend(coid));
        send(out, id, method, &p);
    }

    fn cancel(&mut self, now: Time, coid: ClientOrderId, out: &mut Out) {
        let inst = self
            .orders
            .get(coid)
            .and_then(|e| self.gate_instrument(e.order.instrument, None));
        let mut g = Gate {
            caps: CAPS,
            instrument: inst.as_ref(),
            ready: self.session.ready(),
            budget: &mut self.budget,
        };
        let Some(e) = self.orders.cancel(now, coid, &mut g, out) else {
            return;
        };
        if let Some(v) = e.voi {
            let id = self.id(Req::Cancel(coid));
            send(
                out,
                id,
                "private/cancel",
                &rpc::ById {
                    order_id: v.as_str(),
                },
            );
        } else {
            let label = self.label_of(coid);
            let cur = inst.map_or(e.order.instrument.symbol, |i| i.settle);
            let id = self.id(Req::CancelByLabel(coid));
            let p = rpc::ByLabel {
                label: &label,
                currency: cur.as_str(),
            };
            send(out, id, "private/cancel_by_label", &p);
        }
    }

    fn cancel_all(&mut self, now: Time, instrument: Option<InstrumentId>, out: &mut Out) {
        if !self.session.ready() || !self.budget.take(now, Class::Cancel) {
            return;
        }
        let id = self.id(Req::CancelAll);
        match instrument {
            Some(i) => {
                let p = rpc::ByInstrument {
                    instrument_name: i.symbol.as_str(),
                };
                send(out, id, "private/cancel_all_by_instrument", &p);
            }
            None => send(out, id, "private/cancel_all", &Empty),
        }
    }
}

impl Adapter for Deribit {
    fn caps(&self) -> Caps {
        CAPS
    }

    fn command(&mut self, now: Time, cmd: Command, out: &mut Out) {
        let trading = matches!(
            cmd,
            Command::Submit(_)
                | Command::Amend { .. }
                | Command::Cancel { .. }
                | Command::CancelAll { .. }
        );
        if trading && !self.s.trading {
            deny(now, cmd, out);
            return;
        }
        let live = matches!(self.session.phase(), Phase::Syncing | Phase::Ready);
        match cmd {
            Command::Submit(o) => self.submit(now, o, out),
            Command::Amend { coid, px, qty } => self.amend(now, coid, px, qty, out),
            Command::Cancel { coid } => self.cancel(now, coid, out),
            Command::CancelAll { instrument } => self.cancel_all(now, instrument, out),
            Command::Subscribe(k) => {
                if self.session.subscribe(k) && live {
                    if let Stream::Book { .. } = k.stream {
                        self.books.reset(k);
                    }
                    self.subscribe(vec![channel::name(k)], out);
                }
            }
            Command::Unsubscribe(k) => {
                self.books.remove(&k);
                if self.session.unsubscribe(&k) && live {
                    let id = self.id(Req::Unsubscribe);
                    let ch = vec![channel::name(k)];
                    send(
                        out,
                        id,
                        "private/unsubscribe",
                        &rpc::Channels { channels: &ch },
                    );
                }
            }
        }
    }

    fn frame(&mut self, now: Time, f: Frame<'_>, out: &mut Out) {
        self.session.recv(now);
        let r = match f {
            Frame::Text(s) => self.on_text(now, s, out),
            Frame::Binary(_) => Err(Fault::Unparseable),
        };
        if let Err(fault) = r {
            self.session.close(Why::Fault(fault), out);
        }
        if let Some(why) = out.close.clone() {
            self.session.close(why, out);
        }
    }

    fn link(&mut self, now: Time, link: &Link, out: &mut Out) {
        match link {
            Link::Up => {
                self.link += 1;
                self.login = None;
                self.session.up(now, out);
                self.auth(now, out);
            }
            Link::Down { why } => {
                self.orders.down(now, out);
                self.session.down(now, why, out);
                self.pending.clear();
                self.asked.clear();
                self.books.clear();
                self.sync = None;
                self.login = None;
                self.auth_due = None;
                self.sync_due = None;
                self.down_at.get_or_insert(now);
            }
        }
    }

    fn tick(&mut self, now: Time, out: &mut Out) {
        if self.orders.tick(now, out) && self.session.ready() {
            self.begin_sync(now, false, out);
        }
        if self.auth_due.is_some_and(|t| t <= now) {
            self.auth_due = None;
            self.auth(now, out);
        }
        if self.sync_due.is_some_and(|t| t <= now) {
            self.sync_due = None;
            self.session.close(Why::Heartbeat, out);
        }
        if self.session.tick(now, out) {
            let id = self.id(Req::Test);
            send(out, id, "public/test", &Empty);
        }
    }

    fn deadline(&self) -> Option<Time> {
        [
            self.orders.deadline(),
            self.session.deadline(),
            self.auth_due,
            self.sync_due,
        ]
        .into_iter()
        .flatten()
        .min()
    }
}
