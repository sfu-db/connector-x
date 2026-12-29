//! A Postgres connection that reads `COPY` output straight from the socket (#1247).
//!
//! `tokio_postgres` hands every protocol message to the reader separately: its connection task
//! reads and frames the socket, then sends each message through a channel, in a freshly allocated
//! buffer, and the blocking `postgres` client enters the runtime once per message. A `COPY` sends
//! one message per row, so for a wide scan that path cost about as much client CPU as decoding
//! the rows (2.1 s against 0.9 s for a raw read of TPC-H SF1 `lineitem`). This connection reads
//! the socket into one large buffer and finds the messages in place, the way libpq does.
//!
//! It covers the common setups and nothing else: one host, plaintext, and trust, password, MD5
//! or SCRAM-SHA-256 authentication. [`RawConn::connect`] returns [`Connect::Unsupported`] for
//! anything else, notably a server that offers TLS, and the caller then uses its `tokio_postgres`
//! connection as before. So a setup that worked keeps working, and TLS is never given up for
//! plaintext: a plaintext connection is only made where `tokio_postgres` would make one too.

use std::io::{self, BufRead, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::ops::Range;
use std::time::Duration;

use anyhow::anyhow;
use bytes::BytesMut;
use fehler::{throw, throws};
use postgres::config::{
    ChannelBinding, Host, LoadBalanceHosts, SslMode, SslNegotiation, TargetSessionAttrs,
};
use postgres::fallible_iterator::FallibleIterator;
use postgres::Config;
use postgres_protocol::authentication::md5_hash;
use postgres_protocol::authentication::sasl::{self, ScramSha256};
use postgres_protocol::message::backend::{ErrorFields, ErrorResponseBody, Message};
use postgres_protocol::message::frontend;

use super::PostgresSourceError;

const DEFAULT_PORT: u16 = 5432;
/// The socket is read in pieces of up to this size.
const READ_BUFFER: usize = 1 << 20;
/// The request code of `SSLRequest`.
const SSL_REQUEST: i32 = 80877103;

/// The result of [`RawConn::connect`].
pub enum Connect {
    /// Connected and authenticated.
    Ready(RawConn),
    /// The connection needs something this module doesn't do; use `tokio_postgres` instead.
    Unsupported(&'static str),
}

enum Stream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
}

impl Stream {
    /// Bound each read and write; `None` waits indefinitely.
    fn set_timeouts(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Stream::Tcp(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)
            }
            #[cfg(unix)]
            Stream::Unix(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Stream::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Stream::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Tcp(s) => s.flush(),
            #[cfg(unix)]
            Stream::Unix(s) => s.flush(),
        }
    }
}

/// A plaintext connection, outside any transaction until told otherwise.
pub struct RawConn {
    stream: Stream,
    /// Bytes read from the socket; `buf[start..end]` hasn't been handed out yet.
    buf: Vec<u8>,
    start: usize,
    end: usize,
}

impl RawConn {
    /// Connect and authenticate, or say why this module can't.
    #[throws(PostgresSourceError)]
    pub fn connect(config: &Config) -> Connect {
        if let Some(reason) = unsupported(config) {
            return Connect::Unsupported(reason);
        }
        let mut stream = open(config)?;
        // Like libpq's `connect_timeout`, bound the handshake too, not just the TCP connect: a
        // server that accepts the connection but never answers would otherwise hang here.
        let handshake_timeout = config
            .get_connect_timeout()
            .copied()
            .filter(|t| *t > Duration::ZERO);
        stream.set_timeouts(handshake_timeout)?;

        if config.get_ssl_mode() != SslMode::Disable {
            // Ask for TLS the way `tokio_postgres` does; only a refusal lets us go on.
            let mut request = [0u8; 8];
            request[..4].copy_from_slice(&8i32.to_be_bytes());
            request[4..].copy_from_slice(&SSL_REQUEST.to_be_bytes());
            stream.write_all(&request)?;
            let mut answer = [0u8; 1];
            stream.read_exact(&mut answer)?;
            match (answer[0], config.get_ssl_mode()) {
                (b'N', SslMode::Prefer) => {}
                (b'N', _) => return Connect::Unsupported("TLS is required but not offered"),
                (b'S', _) => return Connect::Unsupported("the server offers TLS"),
                _ => throw!(anyhow!("unexpected answer to the TLS request")),
            }
        }

        let mut conn = RawConn {
            stream,
            buf: vec![0; READ_BUFFER],
            start: 0,
            end: 0,
        };
        match conn.startup(config)? {
            None => {
                conn.stream.set_timeouts(None)?;
                Connect::Ready(conn)
            }
            Some(reason) => Connect::Unsupported(reason),
        }
    }

    /// Send the startup message and authenticate. Returns why not, for an authentication method
    /// this module doesn't implement.
    fn startup(&mut self, config: &Config) -> Result<Option<&'static str>, PostgresSourceError> {
        // `unsupported` made sure there is a user.
        let user = config.get_user().unwrap_or_default();
        let mut params = vec![("client_encoding", "UTF8"), ("user", user)];
        if let Some(dbname) = config.get_dbname() {
            params.push(("database", dbname));
        }
        if let Some(options) = config.get_options() {
            params.push(("options", options));
        }
        if let Some(application_name) = config.get_application_name() {
            params.push(("application_name", application_name));
        }
        let mut out = BytesMut::new();
        frontend::startup_message(params, &mut out)?;
        self.send(&mut out)?;

        let password = config.get_password();
        let mut scram: Option<ScramSha256> = None;
        loop {
            let (tag, body) = self.read_message()?;
            let mut message = BytesMut::from(&self.buf[body.start - 5..body.end]);
            let message = Message::parse(&mut message)?
                .ok_or_else(|| anyhow!("incomplete message during startup"))?;
            match (tag, message) {
                (_, Message::AuthenticationOk) => {}
                (_, Message::AuthenticationCleartextPassword) => {
                    let password = password.ok_or_else(|| anyhow!("password missing"))?;
                    frontend::password_message(password, &mut out)?;
                    self.send(&mut out)?;
                }
                (_, Message::AuthenticationMd5Password(body)) => {
                    let password = password.ok_or_else(|| anyhow!("password missing"))?;
                    let hash = md5_hash(user.as_bytes(), password, body.salt());
                    frontend::password_message(hash.as_bytes(), &mut out)?;
                    self.send(&mut out)?;
                }
                (_, Message::AuthenticationSasl(body)) => {
                    let mut offered = false;
                    let mut mechanisms = body.mechanisms();
                    while let Some(mechanism) = mechanisms.next()? {
                        offered |= mechanism == sasl::SCRAM_SHA_256;
                    }
                    if !offered {
                        // Only SCRAM-SHA-256-PLUS, which needs TLS for its channel binding.
                        return Ok(Some("the server offers no SASL mechanism without TLS"));
                    }
                    let password = password.ok_or_else(|| anyhow!("password missing"))?;
                    let state = ScramSha256::new(password, sasl::ChannelBinding::unsupported());
                    frontend::sasl_initial_response(
                        sasl::SCRAM_SHA_256,
                        state.message(),
                        &mut out,
                    )?;
                    self.send(&mut out)?;
                    scram = Some(state);
                }
                (_, Message::AuthenticationSaslContinue(body)) => {
                    let state = scram
                        .as_mut()
                        .ok_or_else(|| anyhow!("unexpected SASL message"))?;
                    state.update(body.data())?;
                    frontend::sasl_response(state.message(), &mut out)?;
                    self.send(&mut out)?;
                }
                (_, Message::AuthenticationSaslFinal(body)) => {
                    scram
                        .take()
                        .ok_or_else(|| anyhow!("unexpected SASL message"))?
                        .finish(body.data())?;
                }
                (_, Message::ErrorResponse(body)) => return Err(db_error(&body)),
                (_, Message::ReadyForQuery(_)) => return Ok(None),
                (_, Message::ParameterStatus(_))
                | (_, Message::BackendKeyData(_))
                | (_, Message::NoticeResponse(_)) => {}
                // GSS, SSPI, Kerberos and anything newer.
                (b'R', _) => return Ok(Some("the server asks for an unsupported authentication")),
                _ => {}
            }
        }
    }

    /// Run `sql`, which may hold several statements, and ignore what it returns.
    #[throws(PostgresSourceError)]
    pub fn batch_execute(&mut self, sql: &str) {
        self.simple_query(sql)?;
    }

    /// Run `sql` and return the first column of its first row, as text.
    #[throws(PostgresSourceError)]
    pub fn query_value(&mut self, sql: &str) -> Option<String> {
        self.simple_query(sql)?
    }

    #[throws(PostgresSourceError)]
    fn simple_query(&mut self, sql: &str) -> Option<String> {
        let mut out = BytesMut::new();
        frontend::query(sql, &mut out)?;
        self.send(&mut out)?;
        let mut value = None;
        let mut error = None;
        loop {
            let (tag, body) = self.read_message()?;
            match tag {
                b'D' if value.is_none() => value = first_value(&self.buf[body])?,
                b'E' => error = Some(self.error_at(body)),
                b'G' | b'H' => throw!(anyhow!("COPY is not expected here")),
                b'Z' => break,
                _ => {}
            }
        }
        if let Some(error) = error {
            throw!(error);
        }
        value
    }

    /// Start `sql`, a `COPY ... TO STDOUT`, and return its data.
    #[throws(PostgresSourceError)]
    pub fn copy_out(&mut self, sql: &str) -> RawCopyOut<'_> {
        let mut out = BytesMut::new();
        frontend::query(sql, &mut out)?;
        self.send(&mut out)?;
        loop {
            let (tag, body) = self.read_message()?;
            match tag {
                b'H' => break,
                b'E' => {
                    let error = self.error_at(body);
                    self.drain()?;
                    throw!(error);
                }
                b'N' | b'S' => {}
                _ => throw!(anyhow!("the query is not a COPY ... TO STDOUT")),
            }
        }
        RawCopyOut {
            conn: self,
            current: 0..0,
            done: false,
        }
    }

    /// Read up to the next ReadyForQuery.
    #[throws(PostgresSourceError)]
    fn drain(&mut self) {
        while self.read_message()?.0 != b'Z' {}
    }

    #[throws(io::Error)]
    fn send(&mut self, out: &mut BytesMut) {
        self.stream.write_all(out)?;
        out.clear();
    }

    /// The next message: its type and where its body is in `self.buf`. The range is valid only
    /// until the next call.
    fn read_message(&mut self) -> io::Result<(u8, Range<usize>)> {
        loop {
            let available = self.end - self.start;
            if available >= 5 {
                let at = self.start;
                let len = u32::from_be_bytes([
                    self.buf[at + 1],
                    self.buf[at + 2],
                    self.buf[at + 3],
                    self.buf[at + 4],
                ]) as usize;
                if len < 4 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid message length",
                    ));
                }
                if available > len {
                    self.start += 1 + len;
                    return Ok((self.buf[at], at + 5..at + 1 + len));
                }
                if 1 + len > self.buf.len() {
                    self.buf.resize((1 + len).next_power_of_two(), 0);
                }
            }
            // Keep the incomplete message, at the front.
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            let n = self.stream.read(&mut self.buf[self.end..])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the server closed the connection",
                ));
            }
            self.end += n;
        }
    }

    fn error_at(&self, body: Range<usize>) -> PostgresSourceError {
        let mut message = BytesMut::from(&self.buf[body.start - 5..body.end]);
        match Message::parse(&mut message) {
            Ok(Some(Message::ErrorResponse(body))) => db_error(&body),
            _ => anyhow!("invalid error message from the server").into(),
        }
    }
}

/// The data of a `COPY ... TO STDOUT`, one `CopyData` message at a time.
pub struct RawCopyOut<'a> {
    conn: &'a mut RawConn,
    /// The rest of the current `CopyData` body, in `conn.buf`.
    current: Range<usize>,
    done: bool,
}

impl BufRead for RawCopyOut<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.current.is_empty() && !self.done {
            let (tag, body) = self.conn.read_message()?;
            match tag {
                b'd' => self.current = body,
                b'Z' => self.done = true,
                b'E' => {
                    let error = self.conn.error_at(body);
                    self.done = true;
                    return Err(io::Error::other(error.to_string()));
                }
                // CopyDone, CommandComplete, notices.
                _ => {}
            }
        }
        Ok(&self.conn.buf[self.current.clone()])
    }

    fn consume(&mut self, amt: usize) {
        self.current.start += amt;
    }
}

impl Read for RawCopyOut<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let data = self.fill_buf()?;
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        self.consume(n);
        Ok(n)
    }
}

/// Why `config` needs `tokio_postgres`, if it does.
fn unsupported(config: &Config) -> Option<&'static str> {
    if config.get_user().is_none() {
        return Some("no user name");
    }
    if config.get_hosts().len() != 1 || config.get_ports().len() > 1 {
        return Some("more than one host or port");
    }
    if !config.get_hostaddrs().is_empty() {
        return Some("hostaddr is set");
    }
    if config.get_target_session_attrs() != TargetSessionAttrs::Any {
        return Some("target_session_attrs is set");
    }
    if config.get_load_balance_hosts() != LoadBalanceHosts::Disable {
        return Some("load_balance_hosts is set");
    }
    if config.get_channel_binding() == ChannelBinding::Require {
        return Some("channel binding is required");
    }
    if config.get_ssl_negotiation() != SslNegotiation::Postgres {
        return Some("direct TLS negotiation");
    }
    if !matches!(
        config.get_ssl_mode(),
        SslMode::Disable | SslMode::Prefer | SslMode::Require
    ) {
        return Some("an unknown sslmode");
    }
    None
}

/// Open the socket. (`Host::Unix` exists only on Unix; elsewhere every host is TCP.)
#[throws(PostgresSourceError)]
fn open(config: &Config) -> Stream {
    let port = config.get_ports().first().copied().unwrap_or(DEFAULT_PORT);
    let timeout = config.get_connect_timeout().copied();
    match &config.get_hosts()[0] {
        Host::Tcp(host) => {
            let mut last_error = None;
            for addr in (host.as_str(), port).to_socket_addrs()? {
                let attempt = match timeout {
                    Some(timeout) if timeout > Duration::ZERO => {
                        TcpStream::connect_timeout(&addr, timeout)
                    }
                    _ => TcpStream::connect(addr),
                };
                match attempt {
                    Ok(stream) => {
                        stream.set_nodelay(true)?;
                        return Stream::Tcp(stream);
                    }
                    Err(e) => last_error = Some(e),
                }
            }
            throw!(last_error.unwrap_or_else(|| io::Error::new(
                io::ErrorKind::NotFound,
                format!("cannot resolve {host}")
            )))
        }
        #[cfg(unix)]
        Host::Unix(dir) => {
            let path = dir.join(format!(".s.PGSQL.{port}"));
            Stream::Unix(std::os::unix::net::UnixStream::connect(path)?)
        }
    }
}

/// The first column of a `DataRow` body, as text.
#[throws(PostgresSourceError)]
fn first_value(body: &[u8]) -> Option<String> {
    if body.len() < 6 || i16::from_be_bytes([body[0], body[1]]) < 1 {
        return None;
    }
    let len = i32::from_be_bytes([body[2], body[3], body[4], body[5]]);
    if len < 0 {
        return None;
    }
    let value = body
        .get(6..6 + len as usize)
        .ok_or_else(|| anyhow!("truncated data row"))?;
    Some(String::from_utf8(value.to_vec()).map_err(|e| anyhow!(e))?)
}

/// The server's error, formatted like `tokio_postgres` formats it.
fn db_error(body: &ErrorResponseBody) -> PostgresSourceError {
    let (mut severity, mut message, mut detail, mut hint) = (None, None, None, None);
    let mut fields: ErrorFields<'_> = body.fields();
    while let Ok(Some(field)) = fields.next() {
        let value = String::from_utf8_lossy(field.value_bytes()).into_owned();
        match field.type_() {
            b'S' => severity = Some(value),
            b'M' => message = Some(value),
            b'D' => detail = Some(value),
            b'H' => hint = Some(value),
            _ => {}
        }
    }
    let mut text = format!(
        "db error: {}: {}",
        severity.as_deref().unwrap_or("ERROR"),
        message.as_deref().unwrap_or("")
    );
    if let Some(detail) = detail {
        text.push_str(&format!("\nDETAIL: {detail}"));
    }
    if let Some(hint) = hint {
        text.push_str(&format!("\nHINT: {hint}"));
    }
    anyhow!(text).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str) -> Config {
        url.parse().unwrap()
    }

    #[test]
    fn plain_single_host_configs_are_supported() {
        assert_eq!(
            unsupported(&config("postgresql://u:p@localhost:5432/db")),
            None
        );
        assert_eq!(
            unsupported(&config("postgresql://u@localhost/db?sslmode=require")),
            None
        );
        assert_eq!(
            unsupported(&config("host=/var/run/postgresql user=u dbname=db")),
            None
        );
    }

    #[test]
    fn other_configs_are_left_to_tokio_postgres() {
        for (url, reason) in [
            ("host=a,b user=u", "more than one host or port"),
            ("host=a hostaddr=127.0.0.1 user=u", "hostaddr is set"),
            (
                "host=a user=u target_session_attrs=read-write",
                "target_session_attrs is set",
            ),
            (
                "host=a user=u channel_binding=require",
                "channel binding is required",
            ),
            ("host=a dbname=db", "no user name"),
        ] {
            assert_eq!(unsupported(&config(url)), Some(reason), "{url}");
        }
    }

    #[test]
    fn reads_the_first_value_of_a_data_row() {
        let mut row = vec![];
        row.extend(2i16.to_be_bytes());
        row.extend(3i32.to_be_bytes());
        row.extend(b"123");
        row.extend((-1i32).to_be_bytes());
        assert_eq!(first_value(&row).unwrap().as_deref(), Some("123"));

        let mut null = vec![];
        null.extend(1i16.to_be_bytes());
        null.extend((-1i32).to_be_bytes());
        assert_eq!(first_value(&null).unwrap(), None);
    }
}
