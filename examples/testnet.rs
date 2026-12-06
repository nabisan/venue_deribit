use std::env;
use std::num::NonZero;
use std::process::exit;
use std::rc::Rc;

use async_kernel::{PipeReader, pipe};
use async_ssl::Roots;
use async_unix::{Config, Handle, Runtime};
use async_websocket::{ClientConfig, Url};
use fixed::Rounding;
use log_syntax::{Level, debug, display, error, info};
use thread_log::{Log, Text};
use time_ns::{Span, WallClock};
use venue::budget::Budget;
use venue::shell;
use venue::{
    ClientOrderId, Command, Event, InstrumentId, MarketEvent, Order, OrderEvent, OrderKind, Px,
    Qty, SessionEvent, Side, Stream, SubKey, Symbol, Tag, Tif, VenueId,
};
use venue_deribit::{Account, Credentials, Deribit, Settings};

const VENUE: VenueId = VenueId(1);

fn stderr_log() -> Log {
    let capacity = NonZero::new(256).expect("nonzero");
    Log::new(
        WallClock,
        Level::Info,
        capacity,
        vec![Box::new(Text::stderr())],
        |_| {},
    )
    .expect("log")
}

struct Engine {
    log: Rc<Log>,
    events: PipeReader<Event>,
    tick: Option<Px>,
    perp: InstrumentId,
}

impl Engine {
    async fn until<T>(&mut self, mut pick: impl FnMut(&Event) -> Option<T>) -> Result<T, String> {
        while let Some(e) = self.events.read().await {
            if let Event::Instrument(i) = &e {
                if i.id == self.perp {
                    self.tick = Some(i.tick);
                }
                continue;
            }
            info!(*self.log, "event", e = debug(&e));
            if let Some(t) = pick(&e) {
                return Ok(t);
            }
        }
        Err("event pipe closed".to_owned())
    }
}

fn order_failed(e: &Event) -> Option<Result<(), String>> {
    match e {
        Event::Order(
            OrderEvent::Rejected { reason, .. }
            | OrderEvent::AmendRejected { reason, .. }
            | OrderEvent::CancelRejected { reason, .. },
        ) => Some(Err(format!("{reason:?}"))),
        Event::Order(OrderEvent::Filled { .. }) => Some(Err("probe order filled".to_owned())),
        _ => None,
    }
}

async fn probe(h: Handle, log: Rc<Log>, url: Url, s: Settings) -> Result<(), String> {
    let cfg = Rc::new(ClientConfig::new(&Roots::Bundled).map_err(|e| e.to_string())?);
    let url = Rc::new(url);
    let (commands, cmd_rx) = pipe(64);
    let (ev_tx, events) = pipe(4096);
    let k = h.clone();
    let connect = move || {
        let (k, url, cfg) = (k.clone(), url.clone(), cfg.clone());
        async move { venue_deribit::connect(&k, &url, &cfg).await }
    };
    let task = h.kernel().spawn(shell::run(
        h.kernel().clone(),
        Deribit::new(s, &[]),
        connect,
        Span::seconds(5),
        cmd_rx,
        ev_tx,
        |_| {},
    ));
    let perp = InstrumentId {
        venue: VENUE,
        symbol: Symbol::new("BTC-PERPETUAL").expect("symbol"),
    };
    let mut eng = Engine {
        log: log.clone(),
        events,
        tick: None,
        perp,
    };
    let send = |c| commands.write(c).map_err(|_| "shell stopped".to_owned());
    eng.until(|e| matches!(e, Event::Session(SessionEvent::Ready { .. })).then_some(()))
        .await?;
    let tick = eng.tick.ok_or("BTC-PERPETUAL not listed")?;
    send(Command::Subscribe(SubKey {
        instrument: perp,
        stream: Stream::Quotes,
    }))?;
    let bid = eng
        .until(|e| match e {
            Event::Market(MarketEvent::Quote {
                instrument,
                bid: Some((px, _)),
                ..
            }) if *instrument == perp => Some(*px),
            _ => None,
        })
        .await?;
    let px = bid
        .div::<0, 9>(fixed::Fixed::<0>::lit("2"), Rounding::Down)
        .and_then(|p| p.round_to(tick, Rounding::Down))
        .ok_or("price out of range")?;
    info!(*log, "probe price", bid = display(bid), px = display(px));
    let coid = ClientOrderId(1);
    send(Command::Submit(Order {
        coid,
        instrument: perp,
        side: Side::Buy,
        qty: Qty::lit("10"),
        kind: OrderKind::Limit(px),
        tif: Tif::Gtc,
        post_only: true,
        reduce_only: false,
    }))?;
    eng.until(|e| match e {
        Event::Order(OrderEvent::Accepted { .. }) => Some(Ok(())),
        _ => order_failed(e),
    })
    .await??;
    send(Command::Amend {
        coid,
        px: Some(px - tick),
        qty: Some(Qty::lit("20")),
    })?;
    eng.until(|e| match e {
        Event::Order(OrderEvent::Amended { .. }) => Some(Ok(())),
        _ => order_failed(e),
    })
    .await??;
    send(Command::Cancel { coid })?;
    eng.until(|e| match e {
        Event::Order(OrderEvent::Canceled { .. }) => Some(Ok(())),
        _ => order_failed(e),
    })
    .await??;
    commands.close();
    drop(task.await);
    Ok(())
}

fn main() {
    let log = Rc::new(stderr_log());
    let account = Account::Testnet;
    let path = env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .or_else(|| account.path())
        .expect("a home directory");
    let creds = match Credentials::load(&path) {
        Ok(c) => c,
        Err(e) => {
            error!(*log, "credentials", error = display(e));
            log.flush();
            exit(2);
        }
    };
    let url = Url::parse(account.url()).expect("url");
    let settings = Settings {
        client_id: creds.client_id,
        secret: creds.secret,
        currencies: vec![Symbol::new("BTC").expect("symbol")],
        venue: VENUE,
        tag: Tag::new("probe").expect("tag"),
        heartbeat: Span::seconds(30),
        ack_timeout: Span::seconds(5),
        budget: Budget::new(20, Span::milliseconds(50), 5),
        lookback: Span::seconds(3600),
        page: 1000,
        cancel_on_disconnect: true,
        trading: true,
    };
    let mut rt = Runtime::new(&Config::default()).expect("runtime");
    let h = rt.handle();
    let r = rt
        .block_on(probe(h, log.clone(), url, settings))
        .expect("runs");
    match r {
        Ok(()) => info!(*log, "probe passed: submit, amend, cancel"),
        Err(e) => {
            error!(*log, "probe failed", error = display(e));
            log.flush();
            exit(1);
        }
    }
    log.flush();
}
