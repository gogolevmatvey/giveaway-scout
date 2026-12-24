//! Anonymous, read-only package lookup over the Steam connection-manager protocol.
//! Short-lived sessions carry exactly one PICS request. No installed Steam client or credentials.
use futures_util::{SinkExt, StreamExt};
use giveaway_scout_core::PageFetcher;
use giveaway_scout_core::steam_offers::PicsPackage;
use prost::Message;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Read,
    time::Duration,
};
use steam_protos::{
    CMsgClientHello, CMsgClientLogon, CMsgClientPICSProductInfoRequest as Request,
    CMsgClientPICSProductInfoResponse as Response, CMsgMulti, CMsgProtoBufHeader as Header,
    cmsg_client_pics_product_info_request::PackageInfo,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message as Frame, protocol::WebSocketConfig},
};

const DIRECTORY: &str = "https://api.steampowered.com/ISteamDirectory/GetCMList/v1/?cellid=0";
const PROTOCOL_VERSION: u32 = 65580;
const MULTI: u32 = 1;
const HELLO: u32 = 9805;
const LOGON: u32 = 5514;
const LOGON_RESPONSE: u32 = 751;
const LOGGED_OFF: u32 = 757;
const PICS_REQUEST: u32 = 8903;
const PICS_RESPONSE: u32 = 8904;
const ANONYMOUS: u64 = (1u64 << 56) | (10u64 << 52); // Public universe, AnonUser

fn endpoint(value: &str) -> bool {
    let Some(host) = value
        .strip_suffix(":443")
        .or_else(|| value.strip_suffix(":27018"))
    else {
        return false;
    };
    let Some(name) = host.strip_suffix(".steamserver.net") else {
        return false;
    };
    name.starts_with("cm")
        && name.len() <= 63
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}
pub(super) async fn lookup(
    fetcher: &impl PageFetcher,
    ids: &[u32],
) -> Res<HashMap<u32, PicsPackage>> {
    if !(1..=10).contains(&ids.len()) || ids.contains(&0) {
        return Err("invalid package list");
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        let body = fetcher
            .get_text(DIRECTORY)
            .await
            .map_err(|_| "server directory unavailable")?;
        let data: serde_json::Value =
            serde_json::from_str(&body).map_err(|_| "invalid directory")?;
        let response = &data["response"];
        if response["result"] != 1 {
            return Err("server directory failure");
        }
        let servers = response["serverlist_websockets"]
            .as_array()
            .ok_or("missing servers")?;
        let mut seen = HashSet::new();
        let mut endpoints = servers
            .iter()
            .filter_map(|s| s.as_str())
            .filter(|s| endpoint(s) && seen.insert(*s))
            .collect::<Vec<_>>();
        endpoints.sort_by_key(|s| !s.ends_with(":443"));
        let mut failure = "no trusted server";
        for server in endpoints.into_iter().take(2) {
            match session(server, ids).await {
                Err(reason @ ("connection" | "disconnected" | "receive")) => failure = reason,
                answer => return answer,
            }
        }
        Err(failure)
    })
    .await
    .map_err(|_| "timeout")?
}

#[derive(prost::Message, Clone)]
struct LoginResult {
    #[prost(int32, optional, tag = "1")]
    result: Option<i32>,
}

const PROTO: u32 = 0x80000000;
const MAX: usize = 8 * 1024 * 1024;
type Res<T> = Result<T, &'static str>;
fn encode(kind: u32, h: &Header, data: &impl Message) -> Frame {
    let mut b = Vec::new();
    b.extend((kind | PROTO).to_le_bytes());
    b.extend((h.encoded_len() as u32).to_le_bytes());
    b.extend(h.encode_to_vec());
    b.extend(data.encode_to_vec());
    Frame::Binary(b.into())
}
fn take<'a>(input: &mut &'a [u8], len: usize) -> Res<&'a [u8]> {
    let part = input.split_off(..len).ok_or("short data")?;
    Ok(part)
}
fn word(buf: &mut &[u8]) -> Res<u32> {
    Ok(u32::from_le_bytes(
        take(buf, 4)?.try_into().map_err(|_| "integer")?,
    ))
}
fn frames(
    mut b: &[u8],
    list: &mut Vec<(u32, Header, Vec<u8>)>,
    budget: &mut usize,
    depth: u8,
) -> Res<()> {
    if depth > 3 || list.len() >= 256 {
        return Err("frame limit");
    }
    *budget = budget.checked_sub(b.len()).ok_or("packet limit")?;
    let raw = word(&mut b)?;
    if raw & PROTO == 0 {
        return Ok(());
    }
    let kind = raw & !PROTO;
    let n = word(&mut b)? as usize;
    let header = take(&mut b, n)?;
    if kind == MULTI {
        let multi = CMsgMulti::decode(b).map_err(|_| "multi")?;
        let input = multi.message_body.ok_or("empty multi")?;
        let size = multi.size_unzipped.unwrap_or(0) as usize;
        let mut output = Vec::new();
        let mut parts = if size == 0 {
            input.as_slice()
        } else {
            if size > *budget {
                return Err("oversized multi");
            }
            flate2::read::GzDecoder::new(input.as_slice())
                .take(size as u64 + 1)
                .read_to_end(&mut output)
                .map_err(|_| "compression")?;
            if output.len() != size {
                return Err("multi size");
            }
            output.as_slice()
        };
        while !parts.is_empty() {
            let len = word(&mut parts)? as usize;
            frames(take(&mut parts, len)?, list, budget, depth + 1)?;
        }
    } else if matches!(kind, LOGON_RESPONSE | PICS_RESPONSE | LOGGED_OFF) {
        let header = Header::decode(header).map_err(|_| "header")?;
        list.push((kind, header, b.to_vec()));
    }
    Ok(())
}

async fn session(server: &str, ids: &[u32]) -> Res<HashMap<u32, PicsPackage>> {
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(MAX))
        .max_frame_size(Some(MAX));
    let (mut socket, _) =
        connect_async_with_config(format!("wss://{server}/cmsocket/"), Some(cfg), false)
            .await
            .map_err(|_| "connection")?;
    let version = Some(PROTOCOL_VERSION);
    socket
        .send(encode(
            HELLO,
            &Header::default(),
            &CMsgClientHello {
                protocol_version: version,
            },
        ))
        .await
        .map_err(|_| "hello")?;
    let login = Header {
        steamid: Some(ANONYMOUS),
        client_sessionid: Some(0),
        ..Default::default()
    };
    socket
        .send(encode(
            LOGON,
            &login,
            &CMsgClientLogon {
                protocol_version: version,
                client_language: Some("english".into()),
                ..Default::default()
            },
        ))
        .await
        .map_err(|_| "login")?;
    let mut result = HashMap::new();
    let mut seen = HashSet::new();
    let mut requested = false;
    let mut budget = MAX;
    let job = Some(1u64);
    while let Some(frame) = socket.next().await {
        let Frame::Binary(data) = frame.map_err(|_| "receive")? else {
            continue;
        };
        let mut packets = Vec::new();
        frames(&data, &mut packets, &mut budget, 0)?;
        for (kind, h, body) in packets {
            match kind {
                LOGON_RESPONSE if !requested => {
                    let status =
                        LoginResult::decode(body.as_slice()).map_err(|_| "login status")?;
                    if status.result != Some(1)
                        || h.steamid.is_none()
                        || h.client_sessionid.is_none()
                    {
                        return Err("login rejected");
                    }
                    let header = Header {
                        steamid: h.steamid,
                        client_sessionid: h.client_sessionid,
                        jobid_source: job,
                        ..Default::default()
                    };
                    let req = Request {
                        packages: ids
                            .iter()
                            .map(|&id| PackageInfo {
                                packageid: Some(id),
                                access_token: Some(0),
                            })
                            .collect(),
                        ..Default::default()
                    };
                    socket
                        .send(encode(PICS_REQUEST, &header, &req))
                        .await
                        .map_err(|_| "request")?;
                    requested = true;
                }
                PICS_RESPONSE if requested && h.jobid_target == job => {
                    let reply = Response::decode(body.as_slice()).map_err(|_| "reply")?;
                    if reply.meta_data_only == Some(true) {
                        return Err("metadata only");
                    }
                    for unknown in reply.unknown_packageids {
                        if !ids.contains(&unknown) || !seen.insert(unknown) {
                            return Err("unexpected package");
                        }
                    }
                    for p in reply.packages {
                        let id = p.packageid.ok_or("package id")?;
                        if !ids.contains(&id) || !seen.insert(id) {
                            return Err("package mismatch");
                        }
                        if p.missing_token != Some(true)
                            && let (Some(data), Some(change)) = (p.buffer, p.change_number)
                        {
                            match package(&data, id, change) {
                                Ok(parsed) => {
                                    result.insert(id, parsed);
                                }
                                Err(reason) => log::debug!("Steam package {id}: {reason}"),
                            }
                        }
                    }
                    if !reply.response_pending.unwrap_or(false) {
                        if seen.len() != ids.len() {
                            return Err("incomplete");
                        }
                        let _ = socket.close(None).await;
                        return Ok(result);
                    }
                }
                LOGGED_OFF => return Err("logged off"),
                _ => {}
            }
        }
    }
    Err("disconnected")
}
fn cstring<'a>(buf: &mut &'a [u8]) -> Res<&'a str> {
    let len = buf.iter().position(|b| *b == 0).ok_or("unfinished key")?;
    let v = take(buf, len + 1)?;
    std::str::from_utf8(&v[..len]).map_err(|_| "invalid string")
}
fn package(mut buf: &[u8], id: u32, change_number: u32) -> Res<PicsPackage> {
    if buf.len() > 256 * 1024 || word(&mut buf)? != 1 {
        return Err("invalid binary package");
    }
    let mut path = Vec::new();
    let mut appids = BTreeMap::new();
    let mut values = HashMap::new();
    // Binary KeyValues has a u32 version prefix. Traverse iteratively, reading only
    // direct package fields. Nested values with the same names cannot grant a game.
    let mut entries = 0;
    let mut nodes = HashSet::new();
    let mut ended = false;
    while !buf.is_empty() {
        entries += 1;
        if entries > 8192 {
            return Err("key count");
        }
        let kind = take(&mut buf, 1)?[0];
        if kind == 8 {
            if path.pop().is_none() {
                ended = true;
                break;
            }
            continue;
        }
        let key = cstring(&mut buf)?;
        if kind == 0 {
            if path.len() >= 16 || path.is_empty() && (key != id.to_string() || entries != 1) {
                return Err("key path");
            }
            if path.len() == 1 && matches!(key, "appids" | "extended") && !nodes.insert(key) {
                return Err("duplicate node");
            }
            path.push(key);
            continue;
        }
        let value = match kind {
            1 => cstring(&mut buf)?.to_owned(),
            2 => word(&mut buf)?.to_string(),
            3 | 4 | 6 => {
                take(&mut buf, 4)?;
                continue;
            }
            7 | 10 => {
                take(&mut buf, 8)?;
                continue;
            }
            _ => return Err("unknown value type"),
        };
        match path.as_slice() {
            [_, "appids"] => {
                let slot = key.parse::<u32>().map_err(|_| "app index")?;
                let app = value.parse::<u32>().map_err(|_| "appid")?;
                if app == 0 || appids.insert(slot, app).is_some() {
                    return Err("invalid app list");
                }
            }
            _ => {
                let license = path.len() == 1 && matches!(key, "billingtype" | "licensetype");
                let flag = matches!(path.as_slice(), [_, "extended"])
                    && matches!(
                        key,
                        "expirytime"
                            | "starttime"
                            | "freepromotion"
                            | "expirytimefromactivation"
                            | "freeweekend"
                    );
                if (license || flag) && values.insert(key, value).is_some() {
                    return Err("duplicate package field");
                }
            }
        }
    }
    if !path.is_empty()
        || !ended
        || !buf.is_empty()
        || appids.is_empty()
        || appids.keys().copied().ne(0..appids.len() as u32)
    {
        return Err("truncated package");
    }
    let field = |key: &str| values.get(key).map(|s| s.as_str()).unwrap_or("");
    let promotion = field("freepromotion") == "1"
        && field("billingtype") == "0"
        && field("licensetype") == "1"
        && !values.contains_key("expirytimefromactivation")
        && !values.contains_key("freeweekend");
    Ok(PicsPackage {
        id,
        appids: appids.into_values().collect(),
        start: field("starttime").parse().map_err(|_| "start")?,
        expiry: field("expirytime").parse().map_err(|_| "expiry")?,
        promotion,
        change_number,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Vec<u8> {
        let mut data = 1u32.to_le_bytes().to_vec();
        data.extend(b"\0" as &[u8]);
        data.extend(b"42\0\x02billingtype\0");
        data.extend(0u32.to_le_bytes());
        data.extend(b"\x02licensetype\0");
        data.extend(1u32.to_le_bytes());
        data.extend(b"\x00appids\0\x020\0");
        data.extend(17u32.to_le_bytes());
        data.extend(b"\x021\0");
        data.extend(22u32.to_le_bytes());
        data.push(8);
        data.extend(b"\x00extended\0\x01freepromotion\x001\0\x01starttime\x00100\0\x01expirytime\x00200\0\x08\x08\x08");
        data
    }
    #[test]
    fn accepts_only_complete_package_trees() {
        let data = sample();
        let p = package(&data, 42, 3).unwrap();
        assert_eq!(p.appids, [17, 22]);
        assert!(p.promotion);
        assert_eq!((p.start, p.expiry), (100, 200));
        for size in 0..data.len() {
            assert!(
                package(&data[..size], 42, 3).is_err(),
                "truncated to {size}"
            )
        }
        assert!(package(&data, 17, 3).is_err());
        let mut deeper = 1u32.to_le_bytes().to_vec();
        deeper.extend(b"\x0042\x00");
        deeper.extend(b"\x00x\x00".repeat(17));
        deeper.extend([8; 19]);
        assert_eq!(package(&deeper, 42, 3), Err("key path"));
        let mut corrupt = data;
        corrupt[1] = 7;
        assert!(package(&corrupt, 42, 3).is_err());
    }
    #[test]
    fn rejects_untrusted_directory_addresses() {
        assert!(endpoint("cmp2-ams1.steamserver.net:443"));
        for value in [
            "cmp2-ams1.steamserver.net:80",
            "cm.test.invalid:443",
            "cm@127.0.0.1:443",
            "cmx.steamserver.net:443/path.steamserver.net:443",
            "cmx.steamserver.net.evil.org:443",
        ] {
            assert!(!endpoint(value));
        }
    }
    #[test]
    fn multi_messages_require_exact_lengths_and_a_bounded_budget() {
        let response = encode(PICS_RESPONSE, &Header::default(), &Response::default()).into_data();
        let mut inner = (response.len() as u32).to_le_bytes().to_vec();
        inner.extend(&response);
        let mut outputs = Vec::new();
        let batch = encode(
            MULTI,
            &Header::default(),
            &CMsgMulti {
                message_body: Some(inner),
                size_unzipped: None,
            },
        )
        .into_data();
        let mut budget = MAX;
        frames(&batch, &mut outputs, &mut budget, 0).unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].0, PICS_RESPONSE);
        let mut exhausted = batch.len();
        assert!(frames(&batch, &mut outputs, &mut exhausted, 0).is_err());
        assert!(frames(&batch[..batch.len() - 1], &mut outputs, &mut budget, 0).is_err());
        let forged = encode(
            MULTI,
            &Header::default(),
            &CMsgMulti {
                message_body: Some(vec![0]),
                size_unzipped: Some(u32::MAX),
            },
        )
        .into_data();
        assert!(frames(&forged, &mut outputs, &mut budget, 0).is_err());
    }
}
