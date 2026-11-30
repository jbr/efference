//! The web listener question (docs/operating.md, docs/web-bind.md): whether the
//! host serves the web client over TCP, and on what address. Its answer is the
//! `[host]` table, which `render.rs` edits in place.
//!
//! Three choices: no listener, a loopback listener for this machine's browser, or
//! a TLS listener for other devices from a certificate the operator already has.
//! Issuing or renewing that certificate, DNS, and the network it is reached over
//! are outside what setup does. Every address and URL typed here is checked by
//! `HostConfig::listener`, the same rules a launch applies, and the certificate and
//! key are parsed and matched by `TlsPem`, which the launch loads them with, so setup
//! cannot write a table the host refuses for its address, its TLS pair or its public
//! URL.
//!
//! A listener already in the file is never replaced or removed without saying so
//! and asking; backing out leaves the table as it was.

use std::path::PathBuf;

use super::*;
use crate::listeners::tcp::{TlsPem, tls};

const MANUAL: &str = "https://efference.net/remote-access";

/// What the choice is, said before the menu.
const EXPLAIN: &str = "The web client reaches this machine's host over a TCP listener, \
                       which stays off until you turn it on. A browser signed in to it can \
                       do everything you can in your sessions, including approve the \
                       agent's commands.";

/// The suggested loopback address; the port is the only part with no meaning of its own.
const SUGGESTED_LOCAL: &str = "127.0.0.1:7878";

const OFF: &str = "No web listener";
const LOCAL: &str = "Local browser";
const HTTPS: &str = "HTTPS with a certificate";
const KEEP: &str = "Keep current";

/// A one-line description of `host`'s listener, for the settings list and the menu.
pub(super) fn summary(host: &HostConfig) -> String {
    let Some(bind) = host.bind.as_deref().filter(|bind| !bind.trim().is_empty()) else {
        return "off".to_string();
    };
    match (&host.tls_cert, &host.public_url) {
        (Some(_), Some(url)) => format!("HTTPS, {url} (listening on {bind})"),
        (Some(_), None) => format!("HTTPS, listening on {bind}"),
        (None, _) => format!("HTTP, listening on {bind}"),
    }
}

/// The menu. `Ok(None)` leaves `[host]` as it is: the choice was to keep the current
/// listener, to have none where there is none, or a replacement or removal was
/// declined. Esc is [`Cancelled`] and writes nothing.
pub(super) fn ask<P: Prompter>(
    prompter: &mut P,
    current: &HostConfig,
) -> Result<Option<ListenerChange>, Cancelled> {
    let listening = current
        .bind
        .as_deref()
        .is_some_and(|bind| !bind.trim().is_empty());
    prompter.say(Tone::Plain, EXPLAIN);
    let mut choices = Vec::new();
    if listening {
        choices.push(Choice::new(KEEP).detail(summary(current)));
    }
    choices.push(Choice::new(OFF).detail(if listening {
        "removes the listener from the file"
    } else {
        "the host serves its Unix socket only (the default)"
    }));
    choices.push(Choice::new(LOCAL).detail("plain HTTP on this machine's loopback address"));
    choices.push(
        Choice::new(HTTPS)
            .detail("for other devices; you supply the certificate and key you already have"),
    );
    let picked = prompter.select("Web listener", &choices)?;
    let picked = choices[picked].label.as_str();
    if picked == KEEP {
        return Ok(None);
    }
    if picked == OFF {
        if !listening {
            prompter.say(
                Tone::Note,
                &format!("No web listener. `efference setup` turns one on; {MANUAL}"),
            );
            return Ok(None);
        }
        if !prompter.confirm(
            &format!(
                "Remove the web listener ({})? Browsers will no longer reach this host.",
                summary(current)
            ),
            false,
        )? {
            return Ok(None);
        }
        prompter.say(
            Tone::Good,
            "The listener is removed; the host serves its Unix socket only.",
        );
        return Ok(Some(ListenerChange::Off));
    }
    if listening
        && !prompter.confirm(
            &format!("Replace the current listener ({})?", summary(current)),
            false,
        )?
    {
        return Ok(None);
    }
    let host = if picked == LOCAL {
        local(prompter)?
    } else {
        https(prompter)?
    };
    let bound = host
        .listener()
        .ok()
        .flatten()
        .expect("a listener the questions checked");
    prompter.say(Tone::Good, &format!("Web listener: {}.", summary(&host)));
    for line in start_instructions(&bound) {
        prompter.say(Tone::Plain, &line);
    }
    Ok(Some(ListenerChange::Set(host)))
}

/// Plain HTTP on loopback. The address is asked whole, with the suggestion's port
/// as the part to override, so the loopback rule is the validation's and not a
/// second one here.
fn local<P: Prompter>(prompter: &mut P) -> Result<HostConfig, Cancelled> {
    prompter.say(
        Tone::Note,
        "Plain HTTP is accepted on a loopback address only (127.0.0.1 or ::1), which \
         other devices cannot reach.",
    );
    loop {
        let answer = prompter.text("Address to listen on", Some(SUGGESTED_LOCAL))?;
        let candidate = HostConfig {
            bind: Some(answer.trim().to_string()),
            ..HostConfig::default()
        };
        match candidate.listener() {
            Ok(Some(checked)) => {
                return Ok(HostConfig {
                    bind: Some(checked.addr),
                    ..HostConfig::default()
                });
            }
            Ok(None) => prompter.say(Tone::Bad, "An address is required: 127.0.0.1:7878."),
            Err(error) => prompter.say(Tone::Bad, &error),
        }
    }
}

/// TLS from a certificate and key the operator already has. The browser URL and
/// the listen address are separate questions: the URL is what browsers open and
/// what a request's Host must match, and the address is where the host binds, which
/// can differ from it.
fn https<P: Prompter>(prompter: &mut P) -> Result<HostConfig, Cancelled> {
    prompter.say(
        Tone::Note,
        "efference serves a certificate you already have; it does not issue or renew \
         one. The host reads the files once, at start.",
    );
    // Each file is checked as it is given, then the two as the pair the host loads;
    // after a pair that does not match, both are asked for again.
    let (tls_cert, tls_key) = loop {
        let (cert, cert_pem) = pem_file(
            prompter,
            "Certificate chain (PEM file)",
            "certificate",
            |pem| tls::certificates(pem).map(drop),
        )?;
        let (key, key_pem) = pem_file(prompter, "Private key (PEM file)", "private key", |pem| {
            tls::private_key(pem).map(drop)
        })?;
        match TlsPem::parse(&cert_pem, &key_pem) {
            Ok(_) => break (cert, key),
            Err(why) => prompter.say(
                Tone::Bad,
                &format!("{} and {}: {why}", cert.display(), key.display()),
            ),
        }
    };
    let public_url = loop {
        let answer = prompter.text("Address browsers open (https://name[:port])", None)?;
        match checked_public_url(&answer, true) {
            Ok(url) => break url,
            Err(error) => prompter.say(Tone::Bad, &error),
        }
    };
    prompter.say(
        Tone::Note,
        "The address to listen on is separate from the one browsers open. Bind the address \
         of the network devices reach this machine on, not 0.0.0.0, which serves the \
         sign-in page on every network this machine is on.",
    );
    let suggested = suggested_bind(&public_url);
    loop {
        let answer = prompter.text("Address to listen on", Some(&suggested))?;
        let candidate = HostConfig {
            bind: Some(answer.trim().to_string()),
            public_url: Some(public_url.clone()),
            tls_cert: Some(tls_cert.clone()),
            tls_key: Some(tls_key.clone()),
        };
        match candidate.listener() {
            Ok(Some(checked)) => {
                return Ok(HostConfig {
                    bind: Some(checked.addr),
                    ..candidate
                });
            }
            Ok(None) => prompter.say(Tone::Bad, "An address is required: name-or-ip:port."),
            Err(error) => prompter.say(Tone::Bad, &error),
        }
    }
}

/// The URL's own name and port (443 when it has none), which is the address a
/// certificate for that name is reached at; the operator overrides it.
pub(super) fn suggested_bind(public_url: &str) -> String {
    let authority = public_url
        .split_once("://")
        .map_or(public_url, |(_, rest)| rest);
    if authority.contains(':') && !authority.ends_with(']') {
        authority.to_string()
    } else {
        format!("{authority}:443")
    }
}

/// A path to a PEM file that reads and passes `check`, the host's own parse of that
/// file, with its contents. The path is kept as typed so a leading `~/` stays in the
/// file as the host expands it.
fn pem_file<P: Prompter>(
    prompter: &mut P,
    question: &str,
    what: &str,
    check: impl Fn(&[u8]) -> Result<(), String>,
) -> Result<(PathBuf, Vec<u8>), Cancelled> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    loop {
        let answer = prompter.text(question, None)?;
        let answer = answer.trim();
        if answer.is_empty() {
            prompter.say(Tone::Bad, &format!("A {what} file is required."));
            continue;
        }
        let path = PathBuf::from(answer);
        let read = std::fs::read(crate::platform::home::expand(&path, home.as_deref()))
            .map_err(|error| format!("cannot be read: {error}"))
            .and_then(|pem| check(&pem).map(|()| pem));
        match read {
            Ok(pem) => return Ok((path, pem)),
            Err(why) => prompter.say(Tone::Bad, &format!("{answer}: {why}")),
        }
    }
}

/// How to start the host and get a browser signed in, for the listener just chosen.
fn start_instructions(bound: &CheckedBind) -> Vec<String> {
    let url = &bound.public_url;
    if bound.tls {
        vec![
            format!(
                "Start the host with `efference --host`. It prints a sign-in link at {url}: \
                 open it on the device you want signed in within about a minute and a half, \
                 or open {url} there and approve the code the page shows by running \
                 `efference devices approve` on this machine."
            ),
            format!(
                "A host that is already running reads this table at its next start. \
                 Renewing the certificate also means restarting it. {MANUAL}"
            ),
        ]
    } else {
        vec![
            "Start the host with `efference --host --open`. It prints a sign-in link and \
             opens it in your browser; the link works once, for about a minute and a half."
                .to_string(),
            format!(
                "Without --open, open the printed link yourself, or open {url} and approve \
                 the code the page shows with `efference devices approve`. A host that is \
                 already running reads this table at its next start. {MANUAL}"
            ),
        ]
    }
}
