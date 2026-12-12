mod common;

use std::time::Duration;

use common::{Reply, TestServer};
use metadata_http::{Cancel, HttpClient, decode_capped};

#[derive(serde::Deserialize)]
struct Meta {
    ok: bool,
}

#[test]
fn decode_capped_reuses_connection() {
    const PAD: usize = 256 << 10;
    const N: usize = 5;
    let body = format!("{{\"ok\":true}}{}", " ".repeat(PAD));

    let server = TestServer::start(vec![Reply::ok_json(body)]);
    let client = HttpClient::new(Duration::from_secs(8));
    let cancel = Cancel::background();

    for i in 0..N {
        let response = client
            .get(&cancel, &server.url("/meta"))
            .unwrap_or_else(|err| panic!("fetch {i}: {err}"));
        let meta: Meta = decode_capped(response).unwrap_or_else(|err| panic!("decode {i}: {err}"));
        assert!(meta.ok, "decode {i}: ok=false, want true");
    }

    assert_eq!(
        server.connections(),
        1,
        "server connections = {} over {N} sequential fetches: the bounded post-decode drain must \
         return the connection to the pool",
        server.connections()
    );
}
