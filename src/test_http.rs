use crate::{StripeClient, StripeClientConfig, STRIPE_API_VERSION};
use serde_json::Value;
use std::collections::BTreeMap;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) key: Option<String>,
    pub(crate) fields: BTreeMap<String, String>,
    pub(crate) expansions: Vec<String>,
}

pub(crate) fn endpoint(response: Value) -> (StripeClient, thread::JoinHandle<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    let test_key = ["sk", "test", "loopback"].join("_");
    let config = StripeClientConfig::with_api_base(&test_key, base).unwrap();
    let task = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&socket);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut words = line.split_whitespace();
        let method = words.next().unwrap().to_owned();
        let target = words.next().unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut key = None;
        let mut length = 0;
        let mut authorized = false;
        let mut versioned = false;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            match name.to_ascii_lowercase().as_str() {
                "authorization" => authorized = value.trim() == format!("Bearer {test_key}"),
                "stripe-version" => versioned = value.trim() == STRIPE_API_VERSION,
                "content-length" => length = value.trim().parse::<usize>().unwrap(),
                "idempotency-key" => key = Some(value.trim().to_owned()),
                _ => {}
            }
        }
        assert!(authorized && versioned);
        assert!(length <= 16_384);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        if method == "GET" {
            assert!(body.is_empty());
        } else {
            assert!(query.is_empty());
        }
        let mut fields = BTreeMap::new();
        let mut expansions = Vec::new();
        for (name, value) in
            url::form_urlencoded::parse(query.as_bytes()).chain(url::form_urlencoded::parse(&body))
        {
            if name == "expand[]" {
                expansions.push(value.into_owned());
            } else {
                assert!(fields
                    .insert(name.into_owned(), value.into_owned())
                    .is_none());
            }
        }
        let data = response.to_string();
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            data.len(), data
        ).unwrap();
        Request {
            method,
            path: path.into(),
            key,
            fields,
            expansions,
        }
    });
    (StripeClient::new(config).unwrap(), task)
}
