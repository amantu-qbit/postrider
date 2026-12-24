//! With a name server on this computer, so that real messages go back and forth.

use super::*;
use hickory_resolver::{
    config::{ConnectionConfig, NameServerConfig, ResolverConfig},
    proto::{
        op::{Message, OpCode, ResponseCode},
        rr::{
            Record,
            rdata::{CNAME, MX, SRV, TXT},
        },
    },
};
use pr_types::ErrorKind;
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
};

enum Answer {
    Is(Vec<RData>),
    NoSuchName,
    Failure,
    Silence,
}

type Asked = Arc<Mutex<Vec<String>>>;

/// Returns a resolver that asks this server, and the questions as they come.
async fn server(
    answer: impl Fn(&str, RecordType) -> Answer + Send + Sync + 'static,
) -> (SystemDns, Asked) {
    let (tcp, udp, address) = loop {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = tcp.local_addr().unwrap();
        // Somebody else may have the same number for the other protocol.
        if let Ok(udp) = UdpSocket::bind(address).await {
            break (tcp, udp, address);
        }
    };
    let (answer, asked) = (Arc::new(answer), Asked::default());
    let reply = {
        let asked = asked.clone();
        Arc::new(move |question: &[u8], how: &str| -> Option<Message> {
            let question = Message::from_vec(question).unwrap();
            let query = question.queries[0].clone();
            asked
                .lock()
                .unwrap()
                .push(format!("{how} {} {}", query.query_type(), query.name()));
            let mut reply = Message::response(question.metadata.id, OpCode::Query);
            reply.metadata.recursion_available = true;
            match answer(&query.name().to_string(), query.query_type()) {
                Answer::Is(data) => {
                    let name = query.name();
                    reply.add_answers(
                        data.into_iter()
                            .map(|d| Record::from_rdata(name.clone(), 60, d)),
                    );
                }
                Answer::NoSuchName => reply.metadata.response_code = ResponseCode::NXDomain,
                Answer::Failure => reply.metadata.response_code = ResponseCode::ServFail,
                Answer::Silence => return None,
            }
            reply.add_query(query);
            Some(reply)
        })
    };
    let over_tcp = reply.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = tcp.accept().await {
            while let Ok(length) = stream.read_u16().await {
                let mut question = vec![0; length.into()];
                stream.read_exact(&mut question).await.unwrap();
                let reply = over_tcp(&question, "TCP").unwrap().to_vec().unwrap();
                stream
                    .write_u16(reply.len().try_into().unwrap())
                    .await
                    .unwrap();
                stream.write_all(&reply).await.unwrap();
            }
        }
    });
    tokio::spawn(async move {
        let mut buffer = [0; 1500];
        loop {
            let (n, client) = udp.recv_from(&mut buffer).await.unwrap();
            let Some(reply) = reply(&buffer[..n], "UDP") else {
                continue;
            };
            let mut bytes = reply.to_vec().unwrap();
            if bytes.len() > 1200 {
                bytes = reply.truncate().to_vec().unwrap();
            }
            udp.send_to(&bytes, client).await.unwrap();
        }
    });
    let connections = [ConnectionConfig::udp(), ConnectionConfig::tcp()].map(|mut c| {
        c.port = address.port();
        c
    });
    let here = NameServerConfig::new(IpAddr::V4(Ipv4Addr::LOCALHOST), true, connections.into());
    // What many offices have.
    let search = vec![Name::from_ascii("office.test.").unwrap()];
    let config = ResolverConfig::from_parts(None, search, vec![here]);
    let mut builder = TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
    builder.options_mut().timeout = Duration::from_millis(1);
    builder.options_mut().attempts = 1;
    (SystemDns::with(builder).unwrap(), asked)
}

fn name(text: &str) -> Name {
    Name::from_ascii(text).unwrap()
}

/// A long text comes in several parts.
fn text(parts: &[&str]) -> RData {
    RData::TXT(TXT::try_new(parts.iter().map(|p| p.as_bytes())).unwrap())
}

#[tokio::test]
async fn records_are_understood() {
    let (dns, asked) = server(|name_, kind| {
        Answer::Is(match kind {
            RecordType::MX => vec![
                RData::MX(MX::new(20, name("b.mx.TEST."))),
                RData::MX(MX::new(10, name("a.mx.test."))),
                // The domain wants no mail at all (RFC 7505).
                RData::MX(MX::new(0, Name::root())),
            ],
            RecordType::SRV if name_.starts_with("_imaps") => {
                vec![RData::SRV(SRV::new(1, 2, 993, name("imap.test.")))]
            }
            RecordType::SRV => vec![RData::SRV(SRV::new(0, 0, 0, Name::root()))],
            RecordType::TXT => vec![text(&["v=spf1 include:", "a.test -all"])],
            RecordType::CNAME => vec![RData::CNAME(CNAME(name("autodiscover.outlook.com.")))],
            _ => panic!("{kind}"),
        })
    })
    .await;
    let mx = |preference, host: &str| Mx {
        preference,
        host: host.into(),
    };
    assert_eq!(
        dns.mx("example.com").await.unwrap(),
        [mx(20, "b.mx.test"), mx(10, "a.mx.test")]
    );
    let srv = dns.srv("_imaps._tcp.example.com").await.unwrap();
    assert_eq!(
        srv,
        [Srv {
            priority: 1,
            weight: 2,
            port: 993,
            host: "imap.test".into()
        }]
    );
    // This one states that there is no such service.
    assert_eq!(dns.srv("_pop3._tcp.example.com").await.unwrap()[0].host, "");
    assert_eq!(
        dns.txt("example.com").await.unwrap(),
        ["v=spf1 include:a.test -all"]
    );
    assert_eq!(
        dns.cname("autodiscover.example.com")
            .await
            .unwrap()
            .as_deref(),
        Some("autodiscover.outlook.com")
    );
    assert_eq!(asked.lock().unwrap()[0], "UDP MX example.com.");
    assert!(dns.goes_around_proxy());
}

#[tokio::test]
async fn nothing_there_is_not_an_error() {
    let (dns, asked) = server(|name, _| {
        if name.contains("empty") {
            Answer::Is(vec![])
        } else {
            Answer::NoSuchName
        }
    })
    .await;
    for name in ["empty.example.com", "nothing.example.com"] {
        assert!(dns.mx(name).await.unwrap().is_empty() && dns.srv(name).await.unwrap().is_empty());
        assert!(
            dns.txt(name).await.unwrap().is_empty() && dns.cname(name).await.unwrap().is_none()
        );
    }
    // The domains of the office were left out, which would have told the wrong people.
    let asked = asked.lock().unwrap().clone();
    assert!(
        asked.iter().all(|q| q.ends_with(".example.com.")),
        "{asked:?}"
    );
    // What cannot be asked is not there.
    let asked_before = asked.len();
    for name in ["a..b", &"x".repeat(64), &"abc.".repeat(80)] {
        assert!(dns.mx(name).await.unwrap().is_empty(), "{name}");
    }
    assert_eq!(asked.len(), asked_before);
}

#[tokio::test]
async fn nobody_there_is_an_error() {
    let (dns, _) = server(|name, _| {
        if name.contains("silent") {
            Answer::Silence
        } else {
            Answer::Failure
        }
    })
    .await;
    assert_eq!(
        dns.mx("example.com").await.unwrap_err().kind,
        ErrorKind::Network
    );
    let started = Instant::now();
    let e = dns.mx("silent.example.com").await.unwrap_err();
    assert!(
        e.kind.is_transient() && started.elapsed() < Duration::from_secs(8),
        "{e:?} after {:?}",
        started.elapsed()
    );
    // The same if this computer does not know whom to ask.
    let lost: Result<SystemDns> = Err(Error::network("no configuration"));
    for error in [
        lost.mx("example.com").await.unwrap_err(),
        lost.srv("_imaps._tcp.example.com").await.unwrap_err(),
        lost.txt("example.com").await.unwrap_err(),
        lost.cname("autodiscover.example.com").await.unwrap_err(),
    ] {
        assert_eq!(error.message, "no configuration");
    }
    let found: Result<SystemDns> = Ok(dns);
    let error = found.mx("example.com").await.unwrap_err();
    assert_ne!(error.message, "no configuration");
    assert!(found.goes_around_proxy() && lost.goes_around_proxy());
}

#[tokio::test]
async fn an_answer_that_is_too_long_for_one_packet_comes_all_the_same() {
    let long = |i| text(&[&format!("{i} {}", "x".repeat(200))]);
    let (dns, asked) = server(move |_, _| Answer::Is((0..30).map(long).collect())).await;
    assert_eq!(dns.txt("example.com").await.unwrap().len(), 30);
    assert!(asked.lock().unwrap().iter().any(|q| q.starts_with("TCP ")));
}
