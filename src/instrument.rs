use time_ns::Time;
use venue::{
    Amount, Instrument, InstrumentId, InstrumentKind, Margin, Px, Right, Symbol, Value, VenueId,
};

use crate::wire::InstrumentMsg;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ticks {
    pub base: Px,
    pub steps: Vec<(Px, Px)>,
}

impl Ticks {
    pub fn tick_at(&self, px: Px) -> Px {
        self.steps
            .iter()
            .rev()
            .find(|(above, _)| px > *above)
            .map_or(self.base, |s| s.1)
    }
}

pub(crate) fn ms(t: i64) -> Time {
    Time::from_unix_ns(t.saturating_mul(1_000_000))
}

pub(crate) fn map(m: &InstrumentMsg<'_>, venue: VenueId) -> Option<(Instrument, Ticks)> {
    let sym = Symbol::new;
    let kind = match (m.kind, m.settlement_period) {
        ("future", Some("perpetual")) => InstrumentKind::Perp,
        ("future", _) => InstrumentKind::Future,
        ("spot", _) => InstrumentKind::Spot,
        ("option", _) => InstrumentKind::Option {
            strike: m.strike?,
            right: match m.option_type? {
                "call" => Right::Call,
                "put" => Right::Put,
                _ => return None,
            },
        },
        _ => return None,
    };
    let base = sym(m.base_currency)?;
    let one = Amount::lit("1");
    let (value, margin) = match kind {
        InstrumentKind::Perp | InstrumentKind::Future => (
            if m.instrument_type == Some("reversed") {
                Value::Inverse(one)
            } else {
                Value::Linear(one)
            },
            Margin::Variation,
        ),
        InstrumentKind::Option { .. } | InstrumentKind::Spot => {
            (Value::Linear(one), Margin::Premium)
        }
    };
    let expiry = match kind {
        InstrumentKind::Perp | InstrumentKind::Spot => None,
        _ => Some(ms(m.expiration_timestamp)),
    };
    let inst = Instrument {
        id: InstrumentId {
            venue,
            symbol: sym(m.instrument_name)?,
        },
        kind,
        tick: m.tick_size,
        lot: m.min_trade_amount,
        min_qty: m.min_trade_amount,
        value,
        margin,
        base,
        quote: sym(m.quote_currency)?,
        settle: m.settlement_currency.map_or(Some(base), sym)?,
        expiry,
    };
    let ticks = Ticks {
        base: m.tick_size,
        steps: m
            .tick_size_steps
            .iter()
            .map(|s| (s.above_price, s.tick_size))
            .collect(),
    };
    Some((inst, ticks))
}
