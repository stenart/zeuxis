// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    thread,
};

fn fixture(responses: Vec<(&str, String, Vec<u8>)>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let responses: Vec<_> = responses
        .into_iter()
        .map(|(path, status, data)| (path.to_owned(), status, data))
        .collect();
    let handle = thread::spawn(move || {
        for (expected, status, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut r = BufReader::new(&stream);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert_eq!(line.split_whitespace().nth(1), Some(expected.as_str()));
            loop {
                line.clear();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    (base, handle)
}
fn local() -> Http {
    Http(
        ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent(),
    )
}
#[test]
fn release_fixture_checks_consent_download_and_rate_limits() -> Result<()> {
    let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(der.as_ref()).unwrap();
    let public = STANDARD.encode(kp.public_key().as_ref());
    let bytes = b"local installer fixture";
    let version = Version::parse("9.1.0")?;
    let raw = serde_json::to_vec(&Manifest::new(
        zeuxis_distribution::NATIVE,
        version.clone(),
        bytes,
    ))?;
    let signature = kp.sign(&raw).as_ref().to_vec();
    let release = serde_json::to_vec(
        &serde_json::json!({"tag_name":"v9.1.0","prerelease":false,"draft":false,"assets":[{"name":SETUP},{"name":MANIFEST},{"name":SIGNATURE}]}),
    )?;
    let (base, server) = fixture(vec![
        ("/latest", "200 OK".into(), release),
        (
            "/rate",
            "429 Too Many Requests\r\nRetry-After: 7200".into(),
            vec![],
        ),
    ]);
    let t = now();
    let Checked::Found(Some(offer)) = check(&local(), &format!("{base}/latest"))? else {
        panic!("Missing release")
    };
    let Checked::Retry(at) = check(&local(), &format!("{base}/rate"))? else {
        panic!("Missing backoff")
    };
    assert!(at >= t + 7200);
    server.join().unwrap();
    assert!(check(&local(), &base).is_err());
    let manifest_path = format!("/{MANIFEST}");
    let sig_path = format!("/{SIGNATURE}");
    let setup_path = format!("/{SETUP}");
    let responses = || {
        vec![
            (manifest_path.as_str(), "200 OK".into(), raw.clone()),
            (sig_path.as_str(), "200 OK".into(), signature.clone()),
            (setup_path.as_str(), "200 OK".into(), bytes.to_vec()),
        ]
    };
    let (base, server) = fixture(responses());
    let data = download(&local(), &base, &offer, &public)?;
    server.join().unwrap();
    assert_eq!(data.bytes, bytes);
    let mut bad = responses();
    bad[1].2[0] ^= 1;
    bad.pop();
    let (base, server) = fixture(bad);
    assert!(download(&local(), &base, &offer, &public).is_err());
    server.join().unwrap();
    let mut wrong_target = Manifest::new(zeuxis_distribution::NATIVE, version, bytes);
    wrong_target.target = if cfg!(target_arch = "aarch64") {
        zeuxis_distribution::X64
    } else {
        zeuxis_distribution::ARM64
    }
    .triple
    .into();
    let raw = serde_json::to_vec(&wrong_target)?;
    let mut bad = responses();
    bad[1].2 = kp.sign(&raw).as_ref().to_vec();
    bad[0].2 = raw;
    bad.pop();
    let (base, server) = fixture(bad);
    assert!(download(&local(), &base, &offer, &public).is_err());
    server.join().unwrap();
    assert!(Offer::parse("v0.0.1", &Version::parse(CURRENT)?).is_none());
    let mut bad = responses();
    bad[2].2[0] ^= 1;
    let (base, server) = fixture(bad);
    assert!(download(&local(), &base, &offer, &public).is_err());
    server.join().unwrap();
    Ok(())
}
#[test]
fn intervals_visibility_and_standalone_requests() {
    let cache = Cache {
        last: 100,
        ..Default::default()
    };
    for (i, hours) in Interval::ALL.into_iter().zip([6, 12, 24, 168]) {
        assert!(!cache.due(99 + hours * 3600, i));
        assert!(cache.due(100 + hours * 3600, i));
    }
    let mut u = Updates::new(std::ptr::null_mut());
    let mut s = Settings::default();
    assert_eq!(s.update_interval, Interval::Daily);
    assert!(!u.active(&s));
    u.tick(&s).unwrap();
    assert!(u.worker.is_none());
    let current = Version::parse(CURRENT).unwrap();
    assert!(Offer::parse("v9.0.0-beta.1", &current).is_none());
    assert!(Offer::parse(CURRENT, &current).is_none());
    u.eligible = true;
    u.cache.offer = Offer::parse("v9.1.0", &current);
    assert!(u.offer(&s).is_some());
    u.cache.announced = Some(Version::parse("9.1.0").unwrap());
    assert!(u.announcement(&s).is_none());
    assert!(u.offer(&s).is_some());
    s.auto_update = false;
    assert!(u.offer(&s).is_none());
    u.tick(&s).unwrap();
    assert!(u.worker.is_none());
}
