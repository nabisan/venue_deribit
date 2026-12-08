use std::mem;

use expect_test::expect;
use fixed::Fixed;
use time_ns::{Span, Time};
use venue::mock::{Exchange, Note, Target};
use venue::suite::{self, Names, Sim, VENUE};
use venue::{
    Adapter, ClientOrderId, Command, Frame, Frames, InputRef, Link, Liquidity, Order, OrderKind,
    Out, Px, Qty, Side, Symbol, Tif,
};
use venue_deribit::{Deribit, DeribitSim, Secret, Settings};

const T0: Time = Time::from_unix_ns(1_800_000_000_000_000_000);

fn settings(cod: bool, heartbeat: Span) -> Settings {
    let s = suite::settings();
    Settings {
        client_id: "suite".to_owned(),
        secret: Secret::new("suite-secret"),
        currencies: vec![Symbol::new("BTC").expect("currency")],
        venue: VENUE,
        tag: s.tag,
        heartbeat,
        ack_timeout: s.ack_timeout,
        budget: venue::budget::Budget::unlimited(),
        lookback: Span::days(1),
        page: 1000,
        cancel_on_disconnect: cod,
        trading: true,
    }
}

struct H {
    a: Deribit,
    sim: DeribitSim,
    ex: Exchange,
    now: Time,
    out: Out,
    wire: Frames,
    notes: Vec<Note>,
    names: Names,
    live: bool,
    connected: bool,
    show: bool,
}

impl H {
    fn new(cod: bool, page: usize, heartbeat: Span) -> H {
        let ins = suite::instruments();
        H {
            a: Deribit::new(settings(cod, heartbeat), &ins),
            sim: DeribitSim::new("suite", Secret::new("suite-secret"), VENUE, page),
            ex: Exchange::new(ins),
            now: T0,
            out: Out::default(),
            wire: Frames::default(),
            notes: Vec::new(),
            names: Names::default(),
            live: true,
            connected: false,
            show: false,
        }
    }

    fn input(&mut self, i: &InputRef<'_>) {
        self.a.input(i, &mut self.out);
        for e in mem::take(&mut self.out.events) {
            println!("  {}", self.names.event(&e));
        }
        for f in self.out.frames.iter() {
            if self.show
                && let Frame::Text(s) = f
            {
                println!("> {s}");
            }
            if self.live {
                self.sim.frame(&mut self.ex, self.now, f, &mut self.wire);
            }
        }
        self.out.frames.clear();
        if let Some(why) = self.out.close.take() {
            let at = self.now;
            self.input(&InputRef::Link {
                at,
                link: Link::Down {
                    why: why.to_string(),
                },
            });
        }
    }

    fn pump(&mut self) {
        loop {
            self.ex.take_notes(&mut self.notes);
            for n in mem::take(&mut self.notes) {
                if self.connected {
                    self.sim.note(&self.ex, self.now, &n, &mut self.wire);
                }
            }
            if self.wire.is_empty() {
                return;
            }
            let batch = mem::take(&mut self.wire);
            for f in batch.iter() {
                if self.show
                    && let Frame::Text(s) = f
                {
                    println!("< {s}");
                }
                let at = self.now;
                self.input(&InputRef::Frame { at, frame: f });
            }
        }
    }

    fn up(&mut self) {
        self.connected = true;
        self.sim.link_up(&mut self.ex);
        let at = self.now;
        self.input(&InputRef::Link { at, link: Link::Up });
        self.pump();
    }

    fn down(&mut self) {
        self.connected = false;
        self.ex.disconnect();
        let at = self.now;
        self.input(&InputRef::Link {
            at,
            link: Link::Down {
                why: "closed by peer".to_owned(),
            },
        });
    }

    fn cmd(&mut self, c: Command) {
        let at = self.now;
        self.input(&InputRef::Command { at, cmd: c });
        self.pump();
    }

    fn inject(&mut self, s: &str) {
        println!("< {s}");
        let at = self.now;
        self.input(&InputRef::Frame {
            at,
            frame: Frame::Text(s),
        });
    }

    fn fill(&mut self, coid: u64, qty: &str) {
        let t = Target::Label(format!("t.{coid}"));
        self.ex
            .fill(&t, Px::lit("100"), Qty::lit(qty), Liquidity::Maker);
        self.pump();
    }
}

fn buy(coid: u64, px: &str, qty: &str) -> Command {
    Command::Submit(Order {
        coid: ClientOrderId(coid),
        instrument: suite::perp(),
        side: Side::Buy,
        qty: Qty::lit(qty),
        kind: OrderKind::Limit(Px::lit(px)),
        tif: Tif::Gtc,
        post_only: true,
        reduce_only: false,
    })
}

fn login() {
    let mut h = H::new(true, 2, Span::seconds(30));
    h.show = true;
    h.up();
    expect!(
        r#"
          up
        > {"jsonrpc":"2.0","id":1,"method":"public/auth","params":{"grant_type":"client_signature","client_id":"suite","timestamp":1800000000000,"signature":"ebf57c12776f5c74c35e7bb4eae81b434e94932cb370a95fe0fa99042e7ef87a","nonce":"1.1","data":""}}
        < {"jsonrpc":"2.0","id":1,"result":{"access_token":"sim-access","expires_in":31536000,"refresh_token":"sim-refresh","scope":"connection mainaccount trade:read_write","token_type":"bearer"},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        > {"jsonrpc":"2.0","id":2,"method":"public/set_heartbeat","params":{"interval":30}}
        > {"jsonrpc":"2.0","id":3,"method":"private/enable_cancel_on_disconnect","params":{"scope":"connection"}}
        > {"jsonrpc":"2.0","id":4,"method":"public/get_instruments","params":{"currency":"BTC","expired":false}}
        < {"jsonrpc":"2.0","id":2,"result":"ok","usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":3,"result":"ok","usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":4,"result":[{"instrument_name":"BTC-PERP","kind":"future","tick_size":0.500000000,"tick_size_steps":[],"min_trade_amount":10.000000000,"contract_size":10.000000000,"base_currency":"BTC","quote_currency":"USD","settlement_currency":"BTC","settlement_period":"perpetual","instrument_type":"reversed","expiration_timestamp":32503708800000,"is_active":true},{"instrument_name":"BTC-29JAN27-100000-C","kind":"option","tick_size":0.000500000,"tick_size_steps":[],"min_trade_amount":0.100000000,"contract_size":1.000000000,"base_currency":"BTC","quote_currency":"BTC","settlement_currency":"BTC","settlement_period":"month","instrument_type":"reversed","expiration_timestamp":1801382400000,"option_type":"call","strike":100000.000000000,"is_active":true}],"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
          syncing
        > {"jsonrpc":"2.0","id":5,"method":"private/subscribe","params":{"channels":["user.orders.any.any.raw","user.trades.any.any.raw"]}}
        > {"jsonrpc":"2.0","id":6,"method":"private/get_open_orders","params":{}}
        > {"jsonrpc":"2.0","id":7,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_timestamp":1799913600000,"count":1000,"sorting":"asc"}}
        < {"jsonrpc":"2.0","id":5,"result":["user.orders.any.any.raw","user.trades.any.any.raw"],"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":6,"result":[],"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":7,"result":{"trades":[],"has_more":false},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
          ready
        "#
    );
}

fn test_request() {
    let mut h = H::new(false, 2, Span::seconds(30));
    h.up();
    h.show = true;
    h.inject(r#"{"jsonrpc":"2.0","method":"heartbeat","params":{"type":"test_request"}}"#);
    h.inject(r#"{"jsonrpc":"2.0","method":"heartbeat","params":{"type":"heartbeat"}}"#);
    expect!(
        r#"
          up
          syncing
          ready
        < {"jsonrpc":"2.0","method":"heartbeat","params":{"type":"test_request"}}
        > {"jsonrpc":"2.0","id":7,"method":"public/test","params":{}}
        < {"jsonrpc":"2.0","method":"heartbeat","params":{"type":"heartbeat"}}
        "#
    );
}

fn venue_shapes() {
    let mut h = H::new(false, 2, Span::seconds(30));
    h.up();
    h.live = false;
    h.show = true;
    h.cmd(buy(1, "100", "20"));
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","id":7,"result":{"order":{"order_id":"31435","instrument_name":"BTC-PERP","#,
        r#""direction":"buy","order_state":"open","order_type":"limit","time_in_force":"good_til_cancelled","#,
        r#""amount":20,"filled_amount":10,"price":100.0,"average_price":100.0,"label":"t.1","replaced":false},"#,
        r#""trades":[{"trade_id":"48079262","order_id":"31435","instrument_name":"BTC-PERP","direction":"buy","#,
        r#""price":100.0,"amount":10,"fee":1.0e-8,"fee_currency":"BTC","liquidity":"M","timestamp":1800000000000,"#,
        r#""label":"t.1","state":"open","trade_seq":1}]},"usIn":1,"usOut":2,"usDiff":1,"testnet":true}"#
    ));
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.trades.any.any.raw","data":["#,
        r#"{"trade_id":"48079262","order_id":"31435","instrument_name":"BTC-PERP","direction":"buy","#,
        r#""price":100.0,"amount":10,"fee":1.0e-8,"fee_currency":"BTC","liquidity":"M","timestamp":1800000000000,"#,
        r#""label":"t.1","state":"open","trade_seq":1}]}}"#
    ));
    h.cmd(buy(2, "100", "10"));
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.orders.any.any.raw","data":"#,
        r#"{"order_id":"31436","instrument_name":"BTC-PERP","direction":"buy","order_state":"rejected","#,
        r#""amount":10,"price":"market_price","average_price":0.0,"label":"t.2","reject_reason":"risk"}}}"#
    ));
    h.cmd(buy(3, "100", "10"));
    h.inject(r#"{"jsonrpc":"2.0","id":9,"error":{"code":11054,"message":"post_only_reject"},"testnet":true}"#);
    h.cmd(buy(4, "100", "10"));
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","id":10,"error":{"code":10028,"message":"too_many_requests","#,
        r#""data":{"reason":"rate limit"}},"testnet":true}"#
    ));
    h.cmd(Command::Amend {
        coid: ClientOrderId(1),
        px: Some(Px::lit("101")),
        qty: None,
    });
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","id":11,"result":{"order":{"order_id":"31435","instrument_name":"BTC-PERP","#,
        r#""direction":"buy","order_state":"rejected","cancel_reason":"edit_post_only_reject","#,
        r#""time_in_force":"good_til_cancelled","amount":20,"filled_amount":10,"price":100.0,"label":"t.1","#,
        r#""replaced":true},"trades":[]},"testnet":true}"#
    ));
    expect!(
        r#"
          up
          syncing
          ready
        > {"jsonrpc":"2.0","id":7,"method":"private/buy","params":{"instrument_name":"BTC-PERP","amount":20.000000000,"type":"limit","label":"t.1","price":100.000000000,"time_in_force":"good_til_cancelled","post_only":true,"reject_post_only":true}}
        < {"jsonrpc":"2.0","id":7,"result":{"order":{"order_id":"31435","instrument_name":"BTC-PERP","direction":"buy","order_state":"open","order_type":"limit","time_in_force":"good_til_cancelled","amount":20,"filled_amount":10,"price":100.0,"average_price":100.0,"label":"t.1","replaced":false},"trades":[{"trade_id":"48079262","order_id":"31435","instrument_name":"BTC-PERP","direction":"buy","price":100.0,"amount":10,"fee":1.0e-8,"fee_currency":"BTC","liquidity":"M","timestamp":1800000000000,"label":"t.1","state":"open","trade_seq":1}]},"usIn":1,"usOut":2,"usDiff":1,"testnet":true}
          accepted c1 v1
          filled c1 x1 10 @ 100 leaves 10 Maker
        < {"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.trades.any.any.raw","data":[{"trade_id":"48079262","order_id":"31435","instrument_name":"BTC-PERP","direction":"buy","price":100.0,"amount":10,"fee":1.0e-8,"fee_currency":"BTC","liquidity":"M","timestamp":1800000000000,"label":"t.1","state":"open","trade_seq":1}]}}
        > {"jsonrpc":"2.0","id":8,"method":"private/buy","params":{"instrument_name":"BTC-PERP","amount":10.000000000,"type":"limit","label":"t.2","price":100.000000000,"time_in_force":"good_til_cancelled","post_only":true,"reject_post_only":true}}
        < {"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.orders.any.any.raw","data":{"order_id":"31436","instrument_name":"BTC-PERP","direction":"buy","order_state":"rejected","amount":10,"price":"market_price","average_price":0.0,"label":"t.2","reject_reason":"risk"}}}
          rejected c2 venue 0 risk
        > {"jsonrpc":"2.0","id":9,"method":"private/buy","params":{"instrument_name":"BTC-PERP","amount":10.000000000,"type":"limit","label":"t.3","price":100.000000000,"time_in_force":"good_til_cancelled","post_only":true,"reject_post_only":true}}
        < {"jsonrpc":"2.0","id":9,"error":{"code":11054,"message":"post_only_reject"},"testnet":true}
          rejected c3 venue 11054 post_only_reject
        > {"jsonrpc":"2.0","id":10,"method":"private/buy","params":{"instrument_name":"BTC-PERP","amount":10.000000000,"type":"limit","label":"t.4","price":100.000000000,"time_in_force":"good_til_cancelled","post_only":true,"reject_post_only":true}}
        < {"jsonrpc":"2.0","id":10,"error":{"code":10028,"message":"too_many_requests","data":{"reason":"rate limit"}},"testnet":true}
          rejected c4 venue 10028 too_many_requests: {"reason":"rate limit"}
        > {"jsonrpc":"2.0","id":11,"method":"private/edit","params":{"order_id":"31435","amount":20.000000000,"price":101.000000000,"post_only":true,"reject_post_only":true}}
        < {"jsonrpc":"2.0","id":11,"result":{"order":{"order_id":"31435","instrument_name":"BTC-PERP","direction":"buy","order_state":"rejected","cancel_reason":"edit_post_only_reject","time_in_force":"good_til_cancelled","amount":20,"filled_amount":10,"price":100.0,"label":"t.1","replaced":true},"trades":[]},"testnet":true}
          canceled c1
        "#
    );
}

fn faults() {
    let mut h = H::new(false, 2, Span::seconds(30));
    h.up();
    h.live = false;
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.orders.any.any.raw","data":"#,
        r#"{"order_id":"9","instrument_name":"BTC-PERP","direction":"buy","order_state":"frozen","amount":10}}}"#
    ));
    let mut h = H::new(false, 2, Span::seconds(30));
    h.up();
    h.live = false;
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.trades.any.any.raw","data":["#,
        r#"{"trade_id":"1","order_id":"9","instrument_name":"BTC-PERP","direction":"buy","price":100,"#,
        r#""amount":10,"fee":0.0000000001,"fee_currency":"BTC","liquidity":"M","timestamp":0}]}}"#
    ));
    expect!(
        r#"
          up
          syncing
          ready
        < {"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.orders.any.any.raw","data":{"order_id":"9","instrument_name":"BTC-PERP","direction":"buy","order_state":"frozen","amount":10}}}
          down fault: protocol: unknown order_state
          up
          syncing
          ready
        < {"jsonrpc":"2.0","method":"subscription","params":{"channel":"user.trades.any.any.raw","data":[{"trade_id":"1","order_id":"9","instrument_name":"BTC-PERP","direction":"buy","price":100,"amount":10,"fee":0.0000000001,"fee_currency":"BTC","liquidity":"M","timestamp":0}]}}
          down fault: more decimals than Fixed<9>
        "#
    );
}

fn paging() {
    let mut h = H::new(false, 2, Span::seconds(30));
    h.up();
    h.cmd(buy(1, "100", "50"));
    h.down();
    for _ in 0..5 {
        h.fill(1, "10");
    }
    h.show = true;
    h.up();
    expect!(
        r#"
          up
          syncing
          ready
          accepted c1 v1
          down link
          up
        > {"jsonrpc":"2.0","id":8,"method":"public/auth","params":{"grant_type":"client_signature","client_id":"suite","timestamp":1800000000000,"signature":"71e4e2b08efec81e4b0c636df7d6f1cea75929071f757b9e6d075dab955fb5a3","nonce":"2.8","data":""}}
        < {"jsonrpc":"2.0","id":8,"result":{"access_token":"sim-access","expires_in":31536000,"refresh_token":"sim-refresh","scope":"connection mainaccount trade:read_write","token_type":"bearer"},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        > {"jsonrpc":"2.0","id":9,"method":"public/set_heartbeat","params":{"interval":30}}
        > {"jsonrpc":"2.0","id":10,"method":"public/get_instruments","params":{"currency":"BTC","expired":false}}
        < {"jsonrpc":"2.0","id":9,"result":"ok","usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":10,"result":[{"instrument_name":"BTC-PERP","kind":"future","tick_size":0.500000000,"tick_size_steps":[],"min_trade_amount":10.000000000,"contract_size":10.000000000,"base_currency":"BTC","quote_currency":"USD","settlement_currency":"BTC","settlement_period":"perpetual","instrument_type":"reversed","expiration_timestamp":32503708800000,"is_active":true},{"instrument_name":"BTC-29JAN27-100000-C","kind":"option","tick_size":0.000500000,"tick_size_steps":[],"min_trade_amount":0.100000000,"contract_size":1.000000000,"base_currency":"BTC","quote_currency":"BTC","settlement_currency":"BTC","settlement_period":"month","instrument_type":"reversed","expiration_timestamp":1801382400000,"option_type":"call","strike":100000.000000000,"is_active":true}],"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
          syncing
        > {"jsonrpc":"2.0","id":11,"method":"private/subscribe","params":{"channels":["user.orders.any.any.raw","user.trades.any.any.raw"]}}
        > {"jsonrpc":"2.0","id":12,"method":"private/get_open_orders","params":{}}
        > {"jsonrpc":"2.0","id":13,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_timestamp":1799999940000,"count":1000,"sorting":"asc"}}
        < {"jsonrpc":"2.0","id":11,"result":["user.orders.any.any.raw","user.trades.any.any.raw"],"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":12,"result":[],"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        < {"jsonrpc":"2.0","id":13,"result":{"trades":[{"trade_id":"x2","trade_seq":0,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0},{"trade_id":"x3","trade_seq":1,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0}],"has_more":true},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        > {"jsonrpc":"2.0","id":14,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_id":"x3","count":1000,"sorting":"asc"}}
        < {"jsonrpc":"2.0","id":14,"result":{"trades":[{"trade_id":"x3","trade_seq":1,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0},{"trade_id":"x4","trade_seq":2,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0}],"has_more":true},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        > {"jsonrpc":"2.0","id":15,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_id":"x4","count":1000,"sorting":"asc"}}
        < {"jsonrpc":"2.0","id":15,"result":{"trades":[{"trade_id":"x4","trade_seq":2,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0},{"trade_id":"x5","trade_seq":3,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0}],"has_more":true},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
        > {"jsonrpc":"2.0","id":16,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_id":"x5","count":1000,"sorting":"asc"}}
        < {"jsonrpc":"2.0","id":16,"result":{"trades":[{"trade_id":"x5","trade_seq":3,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0},{"trade_id":"x6","trade_seq":4,"order_id":"o1","instrument_name":"BTC-PERP","direction":"buy","price":100.000000000,"amount":10.000000000,"fee":0.000000000,"fee_currency":"BTC","liquidity":"M","state":"filled","timestamp":1800000000000,"label":"t.1","tick_direction":0}],"has_more":false},"usIn":1800000000000000,"usOut":1800000000000000,"usDiff":0,"testnet":true}
          filled c1 x1 10 @ 100 leaves 40 Maker
          filled c1 x2 10 @ 100 leaves 30 Maker
          filled c1 x3 10 @ 100 leaves 20 Maker
          filled c1 x4 10 @ 100 leaves 10 Maker
          filled c1 x5 10 @ 100 leaves 0 Maker
          ready
        "#
    );
}

fn stepped_tick() {
    let mut h = H::new(false, 2, Span::seconds(600));
    h.live = false;
    h.show = true;
    let at = h.now;
    h.input(&InputRef::Link { at, link: Link::Up });
    h.inject(r#"{"jsonrpc":"2.0","id":1,"result":{"access_token":"a","expires_in":900,"refresh_token":"r","scope":"connection trade:read_write","token_type":"bearer"}}"#);
    h.inject(r#"{"jsonrpc":"2.0","id":2,"result":"ok"}"#);
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","id":3,"result":[{"instrument_name":"BTC-29JAN27-100000-C","kind":"option","#,
        r#""tick_size":0.0001,"tick_size_steps":[{"above_price":0.005,"tick_size":0.0005}],"#,
        r#""min_trade_amount":0.1,"contract_size":1.0,"base_currency":"BTC","quote_currency":"BTC","#,
        r#""settlement_currency":"BTC","settlement_period":"month","instrument_type":"reversed","#,
        r#""expiration_timestamp":1801382400000,"option_type":"call","strike":100000.0,"is_active":true}]}"#
    ));
    h.inject(r#"{"jsonrpc":"2.0","id":4,"result":["user.orders.any.any.raw","user.trades.any.any.raw"]}"#);
    h.inject(r#"{"jsonrpc":"2.0","id":5,"result":[]}"#);
    h.inject(r#"{"jsonrpc":"2.0","id":6,"result":{"trades":[],"has_more":false}}"#);
    let opt = |coid, px| {
        Command::Submit(Order {
            coid: ClientOrderId(coid),
            instrument: suite::option(),
            side: Side::Buy,
            qty: Fixed::lit("0.1"),
            kind: OrderKind::Limit(Px::lit(px)),
            tif: Tif::Gtc,
            post_only: false,
            reduce_only: false,
        })
    };
    h.cmd(opt(1, "0.0049"));
    h.cmd(opt(2, "0.0051"));
    h.cmd(opt(3, "0.0055"));
    h.now += Span::seconds(721);
    let at = h.now;
    h.input(&InputRef::Tick { at });
    expect!(
        r#"
          up
        > {"jsonrpc":"2.0","id":1,"method":"public/auth","params":{"grant_type":"client_signature","client_id":"suite","timestamp":1800000000000,"signature":"ebf57c12776f5c74c35e7bb4eae81b434e94932cb370a95fe0fa99042e7ef87a","nonce":"1.1","data":""}}
        < {"jsonrpc":"2.0","id":1,"result":{"access_token":"a","expires_in":900,"refresh_token":"r","scope":"connection trade:read_write","token_type":"bearer"}}
        > {"jsonrpc":"2.0","id":2,"method":"public/set_heartbeat","params":{"interval":300}}
        > {"jsonrpc":"2.0","id":3,"method":"public/get_instruments","params":{"currency":"BTC","expired":false}}
        < {"jsonrpc":"2.0","id":2,"result":"ok"}
        < {"jsonrpc":"2.0","id":3,"result":[{"instrument_name":"BTC-29JAN27-100000-C","kind":"option","tick_size":0.0001,"tick_size_steps":[{"above_price":0.005,"tick_size":0.0005}],"min_trade_amount":0.1,"contract_size":1.0,"base_currency":"BTC","quote_currency":"BTC","settlement_currency":"BTC","settlement_period":"month","instrument_type":"reversed","expiration_timestamp":1801382400000,"option_type":"call","strike":100000.0,"is_active":true}]}
          instrument BTC-29JAN27-100000-C linear 1 premium lot 0.1 settle BTC
          syncing
        > {"jsonrpc":"2.0","id":4,"method":"private/subscribe","params":{"channels":["user.orders.any.any.raw","user.trades.any.any.raw"]}}
        > {"jsonrpc":"2.0","id":5,"method":"private/get_open_orders","params":{}}
        > {"jsonrpc":"2.0","id":6,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_timestamp":1799913600000,"count":1000,"sorting":"asc"}}
        < {"jsonrpc":"2.0","id":4,"result":["user.orders.any.any.raw","user.trades.any.any.raw"]}
        < {"jsonrpc":"2.0","id":5,"result":[]}
        < {"jsonrpc":"2.0","id":6,"result":{"trades":[],"has_more":false}}
          ready
        > {"jsonrpc":"2.0","id":7,"method":"private/buy","params":{"instrument_name":"BTC-29JAN27-100000-C","amount":0.100000000,"type":"limit","label":"t.1","price":0.004900000,"time_in_force":"good_til_cancelled"}}
          rejected c2 denied BadPx
        > {"jsonrpc":"2.0","id":8,"method":"private/buy","params":{"instrument_name":"BTC-29JAN27-100000-C","amount":0.100000000,"type":"limit","label":"t.3","price":0.005500000,"time_in_force":"good_til_cancelled"}}
          unknown c1
          unknown c3
          syncing
        > {"jsonrpc":"2.0","id":9,"method":"private/get_open_orders","params":{}}
        > {"jsonrpc":"2.0","id":10,"method":"private/get_user_trades_by_currency","params":{"currency":"BTC","start_timestamp":1800000659000,"count":1000,"sorting":"asc"}}
        > {"jsonrpc":"2.0","id":11,"method":"public/auth","params":{"grant_type":"client_signature","client_id":"suite","timestamp":1800000721000,"signature":"6c91c6dfdc7a90ec9d0a1facdba8648d4ce22eeaa9b373f13dab12547c1fb1c3","nonce":"1.11","data":""}}
        > {"jsonrpc":"2.0","id":12,"method":"public/test","params":{}}
        "#
    );
}

fn instrument_value() {
    let mut h = H::new(false, 2, Span::seconds(600));
    h.live = false;
    let at = h.now;
    h.input(&InputRef::Link { at, link: Link::Up });
    h.inject(r#"{"jsonrpc":"2.0","id":1,"result":{"access_token":"a","expires_in":900,"refresh_token":"r","scope":"connection trade:read_write","token_type":"bearer"}}"#);
    h.inject(r#"{"jsonrpc":"2.0","id":2,"result":"ok"}"#);
    h.inject(concat!(
        r#"{"jsonrpc":"2.0","id":3,"result":["#,
        r#"{"instrument_name":"BTC-PERPETUAL","kind":"future","tick_size":0.5,"min_trade_amount":10.0,"#,
        r#""contract_size":10.0,"base_currency":"BTC","quote_currency":"USD","settlement_currency":"BTC","#,
        r#""settlement_period":"perpetual","instrument_type":"reversed","expiration_timestamp":32503708800000},"#,
        r#"{"instrument_name":"BTC-11DEC26","kind":"future","tick_size":2.5,"min_trade_amount":10.0,"#,
        r#""contract_size":10.0,"base_currency":"BTC","quote_currency":"USD","settlement_currency":"BTC","#,
        r#""settlement_period":"week","instrument_type":"reversed","expiration_timestamp":1797062400000},"#,
        r#"{"instrument_name":"BTC-11DEC26-40000-C","kind":"option","tick_size":0.0001,"min_trade_amount":0.1,"#,
        r#""contract_size":1.0,"base_currency":"BTC","quote_currency":"BTC","settlement_currency":"BTC","#,
        r#""settlement_period":"week","instrument_type":"reversed","expiration_timestamp":1797062400000,"#,
        r#""option_type":"call","strike":40000.0},"#,
        r#"{"instrument_name":"BTC_USDC-PERPETUAL","kind":"future","tick_size":0.1,"min_trade_amount":0.0001,"#,
        r#""contract_size":0.0001,"base_currency":"BTC","quote_currency":"USDC","settlement_currency":"USDC","#,
        r#""settlement_period":"perpetual","instrument_type":"linear","expiration_timestamp":32503708800000}"#,
        r#"]}"#
    ));
    expect!(
        r#"
          up
        < {"jsonrpc":"2.0","id":1,"result":{"access_token":"a","expires_in":900,"refresh_token":"r","scope":"connection trade:read_write","token_type":"bearer"}}
        < {"jsonrpc":"2.0","id":2,"result":"ok"}
        < {"jsonrpc":"2.0","id":3,"result":[{"instrument_name":"BTC-PERPETUAL","kind":"future","tick_size":0.5,"min_trade_amount":10.0,"contract_size":10.0,"base_currency":"BTC","quote_currency":"USD","settlement_currency":"BTC","settlement_period":"perpetual","instrument_type":"reversed","expiration_timestamp":32503708800000},{"instrument_name":"BTC-11DEC26","kind":"future","tick_size":2.5,"min_trade_amount":10.0,"contract_size":10.0,"base_currency":"BTC","quote_currency":"USD","settlement_currency":"BTC","settlement_period":"week","instrument_type":"reversed","expiration_timestamp":1797062400000},{"instrument_name":"BTC-11DEC26-40000-C","kind":"option","tick_size":0.0001,"min_trade_amount":0.1,"contract_size":1.0,"base_currency":"BTC","quote_currency":"BTC","settlement_currency":"BTC","settlement_period":"week","instrument_type":"reversed","expiration_timestamp":1797062400000,"option_type":"call","strike":40000.0},{"instrument_name":"BTC_USDC-PERPETUAL","kind":"future","tick_size":0.1,"min_trade_amount":0.0001,"contract_size":0.0001,"base_currency":"BTC","quote_currency":"USDC","settlement_currency":"USDC","settlement_period":"perpetual","instrument_type":"linear","expiration_timestamp":32503708800000}]}
          instrument BTC-PERPETUAL inverse 1 variation lot 10 settle BTC
          instrument BTC-11DEC26 inverse 1 variation lot 10 settle BTC
          instrument BTC-11DEC26-40000-C linear 1 premium lot 0.1 settle BTC
          instrument BTC_USDC-PERPETUAL linear 1 variation lot 0.0001 settle USDC
          syncing
        "#
    );
}

expect_test::main!(
    login,
    test_request,
    venue_shapes,
    faults,
    paging,
    stepped_tick,
    instrument_value
);
