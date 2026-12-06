use time_ns::Span;
use venue::Instrument;
use venue::suite::{self, Fixture, VENUE};
use venue_deribit::{CAPS, Deribit, DeribitSim, Secret, Settings};

const ID: &str = "suite";
const SECRET: &str = "suite-secret";

fn settings(s: &suite::Settings) -> Settings {
    Settings {
        client_id: ID.to_owned(),
        secret: Secret::new(SECRET),
        currencies: vec![venue::Symbol::new("BTC").expect("currency")],
        venue: VENUE,
        tag: s.tag,
        heartbeat: s.heartbeat,
        ack_timeout: s.ack_timeout,
        budget: s.budget,
        lookback: Span::days(1),
        page: 1000,
        cancel_on_disconnect: false,
        trading: true,
    }
}

struct DeribitFixture;

impl Fixture for DeribitFixture {
    type A = Deribit;
    type S = DeribitSim;

    fn adapter(&self, s: &suite::Settings, instruments: &[Instrument]) -> Deribit {
        Deribit::new(settings(s), instruments)
    }

    fn sim(&self, _: &suite::Settings) -> DeribitSim {
        DeribitSim::new(ID, Secret::new(SECRET), VENUE, 2)
    }
}

#[test]
fn conformance() {
    suite::run_all(&DeribitFixture, CAPS);
}
