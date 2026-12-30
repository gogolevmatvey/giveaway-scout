//! Anonymous, rate-limited client for the three fixed Steam endpoints. No
//! redirects, cookies or links supplied by publishers are followed.
use flate2::read::MultiGzDecoder;
use giveaway_scout_core::{PageFetchError, PageFetcher};
use reqwest::{Client, header, redirect};
use std::{
    io::Read,
    sync::atomic::{AtomicI64, AtomicUsize, Ordering},
    time::{Duration, UNIX_EPOCH},
};
use time::OffsetDateTime;
use tokio::{sync::Mutex, time::Instant};

const LIMIT: usize = 8 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_millis(1400);

pub(super) struct ClientPages {
    client: Client,
    next: Mutex<Instant>,
    pub retry: AtomicI64,
    pub bytes: AtomicUsize,
    pub calls: AtomicUsize,
}

fn retry_at(value: Option<&str>, now: i64) -> i64 {
    let Some(value) = value else { return now + 60 };
    if let Ok(delta) = value.trim().parse::<u32>() {
        return now + i64::from(delta.max(1));
    }
    httpdate::parse_http_date(value)
        .ok()
        .and_then(|date| date.duration_since(UNIX_EPOCH).ok())
        .and_then(|s| i64::try_from(s.as_secs()).ok())
        .filter(|t| *t > now)
        .unwrap_or(now + 60)
}

fn decode(data: Vec<u8>, encoding: &str) -> Result<String, PageFetchError> {
    let data = if encoding.eq_ignore_ascii_case("gzip") {
        let mut plain = Vec::new();
        MultiGzDecoder::new(&data[..])
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut plain)
            .map_err(|_| PageFetchError::Message("invalid gzip stream".into()))?;
        plain
    } else if encoding.is_empty() || encoding.eq_ignore_ascii_case("identity") {
        data
    } else {
        return Err(PageFetchError::Message(
            "unexpected content encoding".into(),
        ));
    };
    if data.len() > LIMIT {
        return Err(PageFetchError::Message(
            "decompressed response exceeds limit".into(),
        ));
    }
    String::from_utf8(data).map_err(|_| PageFetchError::Message("invalid UTF-8".into()))
}

impl ClientPages {
    pub fn new(timeout: u32) -> Result<Self, PageFetchError> {
        Ok(Self {
            client: Client::builder()
                .https_only(true)
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(u64::from(timeout)))
                .connect_timeout(Duration::from_secs(u64::from(timeout.min(10))))
                .user_agent(concat!("GiveawayScout/", env!("CARGO_PKG_VERSION")))
                .build()?,
            next: Mutex::new(Instant::now()),
            retry: AtomicI64::new(0),
            bytes: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        })
    }
}

impl PageFetcher for ClientPages {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        let mut next = self.next.lock().await;
        if self.retry.load(Ordering::Relaxed) > 0 {
            return Err(PageFetchError::Http {
                status: 429,
                message: "Steam asked us to wait".into(),
            });
        }
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + INTERVAL;
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut response = self
            .client
            .get(url)
            .header(header::ACCEPT_ENCODING, "gzip")
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let retry = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|h| h.to_str().ok());
            if status.as_u16() == 429 || retry.is_some() {
                self.retry.store(
                    retry_at(retry, OffsetDateTime::now_utc().unix_timestamp()),
                    Ordering::Relaxed,
                );
            }
            return Err(PageFetchError::Http {
                status: status.as_u16(),
                message: "Steam News request rejected".into(),
            });
        }
        let mut buffer = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            self.bytes.fetch_add(chunk.len(), Ordering::Relaxed);
            if buffer.len().saturating_add(chunk.len()) > LIMIT {
                return Err(PageFetchError::ResponseTooLarge {
                    url: response.url().clone(),
                    limit: LIMIT,
                });
            }
            buffer.extend_from_slice(&chunk);
        }
        let encoding = response
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        decode(buffer, encoding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn honors_both_retry_formats() {
        assert_eq!(retry_at(Some("120"), 5), 125);
        assert_eq!(
            retry_at(Some("Sun, 06 Nov 1994 08:49:37 GMT"), 0),
            784111777
        );
        assert_eq!(retry_at(None, 5), 65);
    }
    #[test]
    fn bounds_both_streams() {
        for size in [11, LIMIT + 1] {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(&vec![b'a'; size]).unwrap();
            let result = decode(encoder.finish().unwrap(), "gzip");
            assert_eq!(result.is_ok(), size <= LIMIT);
        }
        assert!(decode(vec![0, 255], "gzip").is_err());
        assert!(decode(vec![255], "identity").is_err());
    }
}
