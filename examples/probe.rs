use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::rc::Rc;
use std::time::SystemTime;

use async_kernel::{PipeReader, TimeSource, pipe};
use async_ssl::Roots;
use async_unix::{Config, Handle, Runtime};
use async_websocket::{ClientConfig, Message, Url, Writer};
use jsonaf::Json;
use log_syntax::{Level, display, error, info};
use thread_log::{Log, Text};
use time_ns::{Span, Time, WallClock};
use venue_deribit::{Account, Credentials};

const PERP: &str = "BTC-PERPETUAL";
const ALL: [&str; 11] = [
    "P10", "P2", "P5", "P9", "P1", "P3", "P6", "P7", "P8", "P4", "P11",
];
const DAY: i64 = 86_400_000;
static NULL: Json = Json::Null;
const REDACT: [&str; 7] = [
    "access_token",
    "refresh_token",
    "signature",
    "client_id",
    "user_id",
    "username",
    "ip",
];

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

fn redact(j: &mut Json) {
    match j {
        Json::Object(o) => {
            for (k, v) in o {
                if REDACT.contains(&k.as_str()) {
                    *v = Json::String("<redacted>".to_owned());
                } else {
                    redact(v);
                }
            }
        }
        Json::Array(a) => a.iter_mut().for_each(redact),
        _ => {}
    }
}

fn at<'a>(j: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(j, |j, k| j.get(k))
}

fn show(j: &Json, path: &[&str]) -> String {
    match at(j, path) {
        None => "-".to_owned(),
        Some(Json::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    }
}

fn num(j: &Json, path: &[&str]) -> Option<f64> {
    at(j, path)?.as_num()?.as_str().parse().ok()
}

fn outcome(reply: &Json) -> String {
    if let Some(e) = reply.get("error") {
        return format!(
            "error {} {} {}",
            show(e, &["code"]),
            show(e, &["message"]),
            show(e, &["data"])
        );
    }
    let r = reply.get("result").unwrap_or(&NULL);
    let o = r.get("order").unwrap_or(r);
    if o.get("order_state").is_some() {
        format!(
            "ok order_state={} cancel_reason={} filled={} trades={}",
            show(o, &["order_state"]),
            show(o, &["cancel_reason"]),
            show(o, &["filled_amount"]),
            r.get("trades")
                .and_then(Json::as_array)
                .map_or(0, <[Json]>::len)
        )
    } else {
        format!("ok {r}")
    }
}

fn px(x: f64) -> String {
    format!("{:.1}", (x * 2.0).floor() / 2.0)
}

struct Wire {
    w: Writer,
    rx: PipeReader<String>,
    ts: TimeSource,
    t0: Time,
    next: u64,
    held: Vec<Json>,
    lines: Vec<String>,
    mute: bool,
    fees: Vec<String>,
    labels: u32,
    run: i64,
}

impl Wire {
    fn ms(&self) -> i64 {
        (self.ts.now() - self.t0).ns() / 1_000_000
    }

    fn rec(&mut self, dir: char, j: &Json) {
        let t = self.ms();
        if self.mute {
            self.lines.push(format!("{dir} +{t}ms <withheld>"));
            return;
        }
        self.lines.push(format!("{dir} +{t}ms {j}"));
    }

    fn label(&mut self) -> String {
        self.labels += 1;
        format!("probe.{}.{}", self.run, self.labels)
    }

    fn send(&mut self, method: &str, params: &str) -> Result<u64, String> {
        self.next += 1;
        let id = self.next;
        let text =
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        let mut j = Json::parse(&text).map_err(|e| format!("request {method}: {e:?}"))?;
        redact(&mut j);
        self.rec('>', &j);
        self.w.text(&text).map_err(|e| e.to_string())?;
        Ok(id)
    }

    async fn frame(&mut self, within: Span) -> Result<Option<Json>, String> {
        let Ok(got) = self.ts.with_timeout(within, self.rx.read()).await else {
            return Ok(None);
        };
        let text = got.ok_or("connection closed")?;
        let mut j = Json::parse(&text).map_err(|e| format!("frame: {e:?}"))?;
        redact(&mut j);
        self.rec('<', &j);
        if let Some(Json::Array(ts)) = at(&j, &["params", "data"]) {
            self.fees.extend(
                ts.iter()
                    .filter_map(|t| Some(t.get("fee")?.as_num()?.as_str().to_owned())),
            );
        }
        if j.get("method").and_then(Json::as_str) == Some("heartbeat") {
            self.send("public/test", "{}")?;
        }
        Ok(Some(j))
    }

    async fn call(&mut self, method: &str, params: &str) -> Result<Json, String> {
        let id = self.send(method, params)?;
        loop {
            let j = self
                .frame(Span::seconds(10))
                .await?
                .ok_or_else(|| format!("{method}: no reply in 10 s"))?;
            if j.get("id")
                .and_then(Json::as_num)
                .map(|n| n.as_str().to_owned())
                == Some(id.to_string())
            {
                return Ok(j);
            }
            self.held.push(j);
        }
    }

    async fn drain(&mut self, span: Span) -> Result<Vec<Json>, String> {
        let end = self.ts.now() + span;
        let mut out = std::mem::take(&mut self.held);
        while self.ts.now() < end {
            match self.frame(end - self.ts.now()).await? {
                Some(j) => out.push(j),
                None => break,
            }
        }
        Ok(out)
    }

    async fn ok(&mut self, method: &str, params: &str) -> Result<Json, String> {
        let r = self.call(method, params).await?;
        match r.get("result") {
            Some(v) => Ok(v.clone()),
            None => Err(format!("{method}: {}", outcome(&r))),
        }
    }

    async fn touch(&mut self) -> Result<(f64, f64), String> {
        let t = self
            .ok(
                "public/ticker",
                &format!(r#"{{"instrument_name":"{PERP}"}}"#),
            )
            .await?;
        match (num(&t, &["best_bid_price"]), num(&t, &["best_ask_price"])) {
            (Some(b), Some(a)) => Ok((b, a)),
            _ => Err("no two-sided perp book".to_owned()),
        }
    }

    async fn position(&mut self) -> Result<f64, String> {
        let p = self
            .ok(
                "private/get_position",
                &format!(r#"{{"instrument_name":"{PERP}"}}"#),
            )
            .await?;
        num(&p, &["size"]).ok_or_else(|| "position without size".to_owned())
    }

    async fn order(&mut self, side: &str, fields: &str) -> Result<Json, String> {
        let label = self.label();
        self.call(
            &format!("private/{side}"),
            &format!(r#"{{"instrument_name":"{PERP}","label":"{label}",{fields}}}"#),
        )
        .await
    }

    async fn rest(&mut self) -> Result<String, String> {
        let (bid, _) = self.touch().await?;
        let r = self
            .order(
                "buy",
                &format!(
                    r#""amount":10,"type":"limit","price":{},"post_only":true"#,
                    px(bid / 2.0)
                ),
            )
            .await?;
        Ok(show(&r, &["result", "order", "order_id"]))
    }

    async fn restore(&mut self, start: f64) -> Result<(), String> {
        let d = self.position().await? - start;
        if d.abs() >= 10.0 {
            let side = if d > 0.0 { "sell" } else { "buy" };
            let r = self
                .order(side, &format!(r#""amount":{},"type":"market""#, d.abs()))
                .await?;
            self.lines
                .push(format!("# restore position: {}", outcome(&r)));
        }
        Ok(())
    }
}

async fn auth(w: &mut Wire, c: &Credentials) -> Result<(), String> {
    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let ts = i64::try_from(ts).map_err(|e| e.to_string())?;
    let nonce = format!("probe{ts}");
    let sig = c.secret.sign(ts, &nonce);
    w.mute = true;
    let r = w
        .ok(
            "public/auth",
            &format!(
                r#"{{"grant_type":"client_signature","client_id":"{}","timestamp":{ts},"signature":"{sig}","nonce":"{nonce}","data":""}}"#,
                c.client_id
            ),
        )
        .await;
    w.mute = false;
    let r = r?;
    let scope = show(&r, &["scope"]);
    if !scope.contains("trade:read_write") {
        return Err(format!("key lacks trade:read_write (scope {scope})"));
    }
    w.ok("public/set_heartbeat", r#"{"interval":30}"#).await?;
    Ok(())
}

async fn p1(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let voi = w.rest().await?;
    let by = format!(r#"{{"order_id":"{voi}"}}"#);
    w.ok("private/cancel", &by).await?;
    let r = w.call("private/cancel", &by).await?;
    f.push(format!("cancel a cancelled order: {}", outcome(&r)));
    let edit = format!(r#"{{"order_id":"{voi}","amount":10,"price":1000.0}}"#);
    let r = w.call("private/edit", &edit).await?;
    f.push(format!("edit a cancelled order: {}", outcome(&r)));
    let start = w.position().await?;
    let (_, ask) = w.touch().await?;
    let r = w
        .order(
            "buy",
            &format!(
                r#""amount":10,"type":"limit","price":{},"time_in_force":"immediate_or_cancel""#,
                px(ask * 1.01)
            ),
        )
        .await?;
    let voi = show(&r, &["result", "order", "order_id"]);
    f.push(format!("taker ioc buy: {}", outcome(&r)));
    let by = format!(r#"{{"order_id":"{voi}"}}"#);
    let r = w.call("private/cancel", &by).await?;
    f.push(format!("cancel a filled order: {}", outcome(&r)));
    let edit = format!(r#"{{"order_id":"{voi}","amount":10,"price":1000.0}}"#);
    let r = w.call("private/edit", &edit).await?;
    f.push(format!("edit a filled order: {}", outcome(&r)));
    w.restore(start).await
}

async fn p2(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let (bid, ask) = w.touch().await?;
    for tif in ["immediate_or_cancel", "fill_or_kill"] {
        let r = w
            .order(
                "buy",
                &format!(
                    r#""amount":10,"type":"limit","price":{},"time_in_force":"{tif}""#,
                    px(bid / 2.0)
                ),
            )
            .await?;
        f.push(format!("unfilled {tif}: {}", outcome(&r)));
    }
    let voi = w.rest().await?;
    let edit = format!(
        r#"{{"order_id":"{voi}","amount":10,"price":{},"post_only":true,"reject_post_only":true}}"#,
        px(ask + 50.0)
    );
    let r = w.call("private/edit", &edit).await?;
    f.push(format!("crossing reject_post_only edit: {}", outcome(&r)));
    let r = w
        .call("private/cancel", &format!(r#"{{"order_id":"{voi}"}}"#))
        .await?;
    f.push(format!("cancel after it: {}", outcome(&r)));
    Ok(())
}

async fn p3(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let chans = format!(r#"{{"channels":["user.orders.{PERP}.raw","user.trades.{PERP}.raw"]}}"#);
    w.ok("private/subscribe", &chans).await?;
    w.drain(Span::milliseconds(500)).await?;
    let start = w.position().await?;
    let (_, ask) = w.touch().await?;
    let id = w.next + 1;
    w.order(
        "buy",
        &format!(
            r#""amount":10,"type":"limit","price":{},"time_in_force":"immediate_or_cancel""#,
            px(ask * 1.01)
        ),
    )
    .await?;
    let mut seq = std::mem::take(&mut w.held);
    seq.extend(w.drain(Span::seconds(2)).await?);
    let mut order = vec![format!("reply(id {id})")];
    let before = seq.len();
    order.splice(
        0..0,
        seq.iter().take(before).filter_map(|j| {
            let ch = show(j, &["params", "channel"]);
            (ch != "-").then(|| {
                if ch.starts_with("user.orders") {
                    format!(
                        "user.orders({})",
                        show(j, &["params", "data", "order_state"])
                    )
                } else {
                    "user.trades".to_owned()
                }
            })
        }),
    );
    f.push(format!(
        "notes held while waiting for the reply come first: {}",
        order.join(" → ")
    ));
    w.restore(start).await?;
    w.drain(Span::seconds(1)).await?;
    w.ok("private/unsubscribe", &chans).await?;
    Ok(())
}

async fn p4(w: &mut Wire, f: &mut Vec<String>, dir: &Path) -> Result<(), String> {
    let p1 = dir.join("P1.txt");
    let Ok(text) = fs::read_to_string(&p1) else {
        f.push("skipped: run P1 first".to_owned());
        return Ok(());
    };
    let age = fs::metadata(&p1)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .map_or(0, |d| d.as_secs() / 60);
    if age <= 30 {
        f.push(format!("skipped: P1 capture is {age} min old, need > 30"));
        return Ok(());
    }
    let ids: BTreeSet<&str> = text
        .match_indices(r#""order_id":""#)
        .filter_map(|(i, m)| text[i + m.len()..].split('"').next())
        .collect();
    for voi in ids {
        let r = w
            .call(
                "private/get_order_state",
                &format!(r#"{{"order_id":"{voi}"}}"#),
            )
            .await?;
        f.push(format!(
            "get_order_state {voi} after {age} min: {}",
            outcome(&r)
        ));
    }
    Ok(())
}

async fn p5(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let start = w.position().await?;
    let (bid, ask) = w.touch().await?;
    let cases = [
        (
            "reduce_only buy with no long",
            "buy",
            format!(
                r#""amount":10,"type":"limit","price":{},"time_in_force":"immediate_or_cancel","reduce_only":true"#,
                px(ask * 1.01)
            ),
        ),
        (
            "amount below minimum",
            "buy",
            format!(r#""amount":5,"type":"limit","price":{}"#, px(bid / 2.0)),
        ),
        (
            "buy far above the band",
            "buy",
            format!(r#""amount":10,"type":"limit","price":{}"#, px(ask * 10.0)),
        ),
        (
            "post_only through the touch, no reject flag",
            "buy",
            format!(
                r#""amount":10,"type":"limit","price":{},"post_only":true"#,
                px(ask + 50.0)
            ),
        ),
        (
            "price off the tick",
            "buy",
            format!(
                r#""amount":10,"type":"limit","price":{:.2}"#,
                (bid / 2.0).floor() + 0.25
            ),
        ),
    ];
    for (what, side, fields) in cases {
        let r = w.order(side, &fields).await?;
        f.push(format!("{what}: {}", outcome(&r)));
        let voi = show(&r, &["result", "order", "order_id"]);
        if show(&r, &["result", "order", "order_state"]) == "open" {
            w.call("private/cancel", &format!(r#"{{"order_id":"{voi}"}}"#))
                .await?;
        }
    }
    w.restore(start).await
}

async fn p6(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let start = w.position().await?;
    let r = w.order("buy", r#""amount":10,"type":"market""#).await?;
    f.push(format!("market, no time_in_force: {}", outcome(&r)));
    let r = w
        .order(
            "sell",
            r#""amount":10,"type":"market","time_in_force":"immediate_or_cancel""#,
        )
        .await?;
    f.push(format!("market, immediate_or_cancel: {}", outcome(&r)));
    let r = w
        .order(
            "buy",
            r#""amount":10,"type":"market","time_in_force":"good_til_cancelled""#,
        )
        .await?;
    f.push(format!("market, good_til_cancelled: {}", outcome(&r)));
    w.restore(start).await
}

fn decimals(s: &str) -> usize {
    let mant = s.split(['e', 'E']).next().unwrap_or(s);
    mant.split_once('.').map_or(0, |(_, d)| d.len())
}

async fn p7(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let r = w
        .ok(
            "private/get_user_trades_by_currency",
            r#"{"currency":"BTC","count":200,"sorting":"desc"}"#,
        )
        .await?;
    let mut widest: Vec<(&str, usize, String)> = Vec::new();
    let trades = r.get("trades").and_then(Json::as_array).unwrap_or(&[]);
    for key in ["fee", "price", "amount", "index_price", "mark_price", "iv"] {
        let mut best = (0, String::new());
        for t in trades {
            if let Some(n) = t.get(key).and_then(Json::as_num) {
                let d = decimals(n.as_str());
                if d > best.0 {
                    best = (d, n.as_str().to_owned());
                }
            }
        }
        widest.push((key, best.0, best.1));
    }
    let live = w.fees.iter().map(|s| decimals(s)).max().unwrap_or(0);
    f.push(format!(
        "{} trades read; fees seen live this run: {} (max {live} decimals)",
        trades.len(),
        w.fees.len()
    ));
    for (k, d, s) in widest {
        f.push(format!(
            "{k}: max {d} decimals ({s}){}",
            if d > 9 { "  > Fixed<9>" } else { "" }
        ));
    }
    Ok(())
}

async fn p8(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let now = i64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis(),
    )
    .map_err(|e| e.to_string())?;
    let from = now - 30 * 24 * 3600 * 1000;
    let mut sets = Vec::new();
    for hist in [false, true] {
        let r = w
            .ok(
                "private/get_user_trades_by_currency",
                &format!(
                    r#"{{"currency":"BTC","start_timestamp":{from},"count":1000,"sorting":"asc","historical":{hist}}}"#
                ),
            )
            .await?;
        let ts = r.get("trades").and_then(Json::as_array).unwrap_or(&[]);
        let ids: BTreeSet<String> = ts.iter().map(|t| show(t, &["trade_id"])).collect();
        let oldest = ts
            .first()
            .and_then(|t| t.get("timestamp")?.as_num()?.as_str().parse::<i64>().ok())
            .map_or("-".to_owned(), |t| {
                let d = now - t;
                format!("{}.{} h ago", d / 3_600_000, d % 3_600_000 / 360_000)
            });
        f.push(format!(
            "historical={hist}: {} trades, has_more={}, oldest {oldest}",
            ids.len(),
            show(&r, &["has_more"])
        ));
        sets.push(ids);
    }
    f.push(format!(
        "in both: {}, only historical=false: {}, only historical=true: {}",
        sets[0].intersection(&sets[1]).count(),
        sets[0].difference(&sets[1]).count(),
        sets[1].difference(&sets[0]).count()
    ));
    Ok(())
}

async fn p9(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let (bid, _) = w.touch().await?;
    for detailed in [None, Some(true)] {
        let label = w.label();
        let r = w
            .call(
                "private/buy",
                &format!(
                    r#"{{"instrument_name":"{PERP}","label":"{label}","amount":10,"type":"limit","price":{},"post_only":true}}"#,
                    px(bid / 2.0)
                ),
            )
            .await?;
        let voi = show(&r, &["result", "order", "order_id"]);
        let extra = detailed.map_or(String::new(), |d| format!(r#","detailed":{d}"#));
        let r = w
            .call(
                "private/cancel_by_label",
                &format!(r#"{{"label":"{label}","currency":"BTC"{extra}}}"#),
            )
            .await?;
        f.push(format!(
            "cancel_by_label detailed={detailed:?}: {}",
            outcome(&r)
        ));
        if r.get("error").is_some() {
            w.call("private/cancel", &format!(r#"{{"order_id":"{voi}"}}"#))
                .await?;
        }
    }
    let r = w
        .call(
            "private/cancel_by_label",
            &format!(r#"{{"label":"probe.none.{}","currency":"BTC"}}"#, w.run),
        )
        .await?;
    f.push(format!("cancel_by_label, no such label: {}", outcome(&r)));
    Ok(())
}

async fn p10(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    w.mute = true;
    let r = w
        .ok(
            "private/get_account_summary",
            r#"{"currency":"BTC","extended":true}"#,
        )
        .await;
    w.mute = false;
    let limits = r?.get("limits").cloned().unwrap_or(Json::Null);
    w.lines.push(format!("# limits {limits}"));
    for (k, v) in limits.as_object().unwrap_or(&[]) {
        f.push(format!("{k}: {v}"));
    }
    Ok(())
}

async fn p11(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    let end = w.ts.now().unix_ns() / 1_000_000;
    let start = end - 30 * DAY;
    for cur in ["BTC", "USDC"] {
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut cont = String::new();
        loop {
            let params = format!(
                r#"{{"currency":"{cur}","start_timestamp":{start},"end_timestamp":{end},"count":1000{cont}}}"#
            );
            let r = w.ok("private/get_transaction_log", &params).await?;
            if let Some(Json::Array(logs)) = r.get("logs") {
                for row in logs {
                    *kinds.entry(show(row, &["type"])).or_default() += 1;
                }
            }
            match r.get("continuation").and_then(Json::as_num) {
                Some(c) => cont = format!(r#","continuation":{}"#, c.as_str()),
                None => break,
            }
            w.drain(Span::seconds(1)).await?;
        }
        if kinds.is_empty() {
            f.push(format!("{cur}: no rows in 30 days"));
        }
        for (k, n) in kinds {
            f.push(format!("{cur} {k}: {n}"));
        }
    }
    Ok(())
}

async fn buy_at_ask(w: &mut Wire, name: &str, amount: &str) -> Result<String, String> {
    let t = w
        .ok(
            "public/ticker",
            &format!(r#"{{"instrument_name":"{name}"}}"#),
        )
        .await?;
    let ask = num(&t, &["best_ask_price"]).ok_or_else(|| format!("{name}: no ask"))?;
    let label = w.label();
    let r = w
        .call(
            "private/buy",
            &format!(
                r#"{{"instrument_name":"{name}","label":"{label}","amount":{amount},"type":"limit","price":{ask},"time_in_force":"immediate_or_cancel"}}"#
            ),
        )
        .await?;
    Ok(format!(
        "buy {amount} {name} @ {ask}: {} filled {}",
        outcome(&r),
        show(&r, &["result", "order", "filled_amount"])
    ))
}

async fn positions(w: &mut Wire) -> Result<Vec<(String, f64)>, String> {
    let p = w
        .ok("private/get_positions", r#"{"currency":"BTC"}"#)
        .await?;
    let Json::Array(rows) = &p else {
        return Err("get_positions: not an array".to_owned());
    };
    Ok(rows
        .iter()
        .filter_map(|r| Some((show(r, &["instrument_name"]), num(r, &["size"])?)))
        .filter(|(_, s)| *s != 0.0)
        .collect())
}

async fn p12(w: &mut Wire, f: &mut Vec<String>) -> Result<(), String> {
    for (name, size) in positions(w).await? {
        let r = w
            .call(
                "private/close_position",
                &format!(r#"{{"instrument_name":"{name}","type":"market"}}"#),
            )
            .await?;
        f.push(format!("close {name} {size}: {}", outcome(&r)));
    }
    let open = w.ok("private/get_open_orders", "{}").await?;
    if let Json::Array(o) = &open {
        f.push(format!("open orders left untouched: {}", o.len()));
    }
    f.push(buy_at_ask(w, PERP, "10").await?);
    let idx = w
        .ok("public/get_index_price", r#"{"index_name":"btc_usd"}"#)
        .await?;
    let s = num(&idx, &["index_price"]).ok_or("no index price")?;
    let now = w.ts.now().unix_ns() / 1_000_000;
    let ins = w
        .ok(
            "public/get_instruments",
            r#"{"currency":"BTC","kind":"option","expired":false}"#,
        )
        .await?;
    let Json::Array(ins) = &ins else {
        return Err("get_instruments: not an array".to_owned());
    };
    let calls: Vec<(i64, f64, String)> = ins
        .iter()
        .filter(|i| show(i, &["option_type"]) == "call")
        .filter_map(|i| {
            Some((
                show(i, &["expiration_timestamp"]).parse().ok()?,
                num(i, &["strike"])?,
                show(i, &["instrument_name"]),
            ))
        })
        .filter(|(e, _, _)| *e > now + 3_600_000 && *e < now + 2 * DAY)
        .collect();
    let first = calls.iter().map(|c| c.0).min().ok_or("no daily calls")?;
    let day: Vec<&(i64, f64, String)> = calls.iter().filter(|c| c.0 == first).collect();
    let itm = day
        .iter()
        .filter(|c| c.1 <= s * 0.97)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .ok_or("no ITM daily call")?;
    let otm = day
        .iter()
        .filter(|c| c.1 >= s * 1.03)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .ok_or("no OTM daily call")?;
    f.push(format!("index {s}"));
    f.push(buy_at_ask(w, &itm.2, "0.1").await?);
    f.push(buy_at_ask(w, &otm.2, "0.1").await?);
    for (name, size) in positions(w).await? {
        f.push(format!("holding {name} {size}"));
    }
    Ok(())
}

async fn probe(w: &mut Wire, name: &str, dir: &Path) -> Result<Vec<String>, String> {
    let mut f = Vec::new();
    match name {
        "P1" => p1(w, &mut f).await,
        "P2" => p2(w, &mut f).await,
        "P3" => p3(w, &mut f).await,
        "P4" => p4(w, &mut f, dir).await,
        "P5" => p5(w, &mut f).await,
        "P6" => p6(w, &mut f).await,
        "P7" => p7(w, &mut f).await,
        "P8" => p8(w, &mut f).await,
        "P9" => p9(w, &mut f).await,
        "P10" => p10(w, &mut f).await,
        "P11" => p11(w, &mut f).await,
        "P12" => p12(w, &mut f).await,
        _ => Err(format!("unknown probe {name}")),
    }?;
    Ok(f)
}

async fn run(
    h: Handle,
    log: Rc<Log>,
    creds: Credentials,
    names: Vec<String>,
    dir: PathBuf,
) -> Result<(), String> {
    let url = Url::parse(Account::Testnet.url()).map_err(|e| format!("{e:?}"))?;
    let cfg = ClientConfig::new(&Roots::Bundled).map_err(|e| e.to_string())?;
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&(url.host.as_str(), url.port))
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("no address")?;
    let (mut r, w, _) = async_websocket::connect(&h, addr, &url, &cfg)
        .await
        .map_err(|e| e.to_string())?;
    let (tx, rx) = pipe(4096);
    let reader = h.spawn(async move {
        while let Ok(Some(m)) = r.read().await {
            if let Message::Text(t) = m
                && tx.write(t.to_owned()).is_err()
            {
                break;
            }
        }
    });
    let ts = h.time_source();
    let t0 = ts.now();
    let mut wire = Wire {
        w,
        rx,
        ts,
        t0,
        next: 0,
        held: Vec::new(),
        lines: Vec::new(),
        mute: false,
        fees: Vec::new(),
        labels: 0,
        run: t0.unix_ns() / 1_000_000,
    };
    auth(&mut wire, &creds).await?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut failed = 0;
    for name in names {
        wire.lines.clear();
        wire.held.clear();
        let res = probe(&mut wire, &name, &dir).await;
        let mut text = String::new();
        match &res {
            Ok(f) => {
                for l in f {
                    info!(*log, "finding", probe = display(&name), says = display(l));
                    writeln!(text, "# {name} {l}").expect("String write");
                }
            }
            Err(e) => {
                failed += 1;
                error!(
                    *log,
                    "probe failed",
                    probe = display(&name),
                    error = display(e)
                );
                writeln!(text, "# {name} FAILED {e}").expect("String write");
            }
        }
        for l in &wire.lines {
            writeln!(text, "{l}").expect("String write");
        }
        fs::write(dir.join(format!("{name}.txt")), text).map_err(|e| e.to_string())?;
    }
    let _ = wire.w.close(async_websocket::Code::NORMAL, "").await;
    drop(wire);
    reader.await;
    if failed > 0 {
        return Err(format!("{failed} probe(s) failed"));
    }
    Ok(())
}

fn main() {
    let log = Rc::new(stderr_log());
    let mut names: Vec<String> = std::env::args().skip(1).collect();
    if names.is_empty() {
        names = ALL.iter().map(|s| (*s).to_owned()).collect();
    }
    let path = Account::Testnet.path().expect("a home directory");
    let creds = match Credentials::load(&path) {
        Ok(c) => c,
        Err(e) => {
            error!(*log, "credentials", error = display(e));
            log.flush();
            exit(2);
        }
    };
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/probe");
    let mut rt = Runtime::new(&Config::default()).expect("runtime");
    let h = rt.handle();
    let r = rt
        .block_on(run(h, log.clone(), creds, names, dir.clone()))
        .expect("runs");
    match r {
        Ok(()) => info!(*log, "probes done", fixtures = display(dir.display())),
        Err(e) => {
            error!(*log, "probes", error = display(e));
            log.flush();
            exit(1);
        }
    }
    log.flush();
}
