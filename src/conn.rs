use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::net::ToSocketAddrs;
use std::rc::Rc;

use async_kernel::Ivar;
use async_unix::Handle;
use async_websocket::{ClientConfig, Code, Message, Reader, Url, Writer};
use persistent_connection::Closable;
use venue::Frame;
use venue::shell::{Conn, Kind};

struct Inner {
    reader: RefCell<Option<Reader>>,
    writer: Writer,
    closed: Ivar<()>,
}

#[derive(Clone)]
pub struct Ws(Rc<Inner>);

impl fmt::Debug for Ws {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ws")
            .field("closed", &self.0.closed.is_full())
            .finish_non_exhaustive()
    }
}

pub async fn connect(h: &Handle, url: &Url, cfg: &ClientConfig) -> Result<Ws, String> {
    let addr = (url.host.as_str(), url.port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or_else(|| format!("{} has no address", url.host))?;
    let (r, w, _) = async_websocket::connect(h, addr, url, cfg)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Ws(Rc::new(Inner {
        reader: RefCell::new(Some(r)),
        writer: w,
        closed: Ivar::new(),
    })))
}

impl Closable for Ws {
    async fn close(&self) {
        let _ = self.0.writer.close(Code::NORMAL, "").await;
        let _ = self.0.closed.fill(());
    }

    fn is_closed(&self) -> bool {
        self.0.closed.is_full()
    }

    fn close_finished(&self) -> impl Future<Output = ()> + 'static {
        self.0.closed.read()
    }
}

impl Conn for Ws {
    fn recv(&self, mut buf: Vec<u8>) -> impl Future<Output = (Vec<u8>, Option<Kind>)> + 'static {
        let me = self.clone();
        async move {
            let Some(mut r) = me.0.reader.borrow_mut().take() else {
                return (buf, None);
            };
            let kind = loop {
                match r.read().await {
                    Ok(Some(Message::Text(t))) => {
                        buf.clear();
                        buf.extend_from_slice(t.as_bytes());
                        break Some(Kind::Text);
                    }
                    Ok(Some(Message::Binary(b))) => {
                        buf.clear();
                        buf.extend_from_slice(b);
                        break Some(Kind::Binary);
                    }
                    Ok(Some(Message::Pong(_))) => {}
                    Ok(None) | Err(_) => break None,
                }
            };
            if kind.is_some() {
                *me.0.reader.borrow_mut() = Some(r);
            } else {
                let _ = me.0.closed.fill(());
            }
            (buf, kind)
        }
    }

    fn send(&self, f: Frame<'_>) -> impl Future<Output = Result<(), String>> {
        let r = match f {
            Frame::Text(s) => self.0.writer.text(s),
            Frame::Binary(b) => self.0.writer.binary(b),
        };
        std::future::ready(r.map_err(|e| e.to_string()))
    }
}
