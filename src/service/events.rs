use std::result::Result;
fn random_bytes<const N: usize>() -> Result<[u8; N], getrandom::Error> {
    let mut b = [0; N];
    getrandom::fill(&mut b)?;
    Ok(b)
}
use super::*;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

const NAME: &str = "bifrost.mention.created";
type Failure = (i32, &'static str);
const INVALID: Failure = (-32602, "Invalid event parameters");
const INTERNAL: Failure = (-32603, "Event storage unavailable");
const CALLBACK: Failure = (-32015, "Callback verification failed");

#[derive(sqlx::FromRow)]
struct Subscription {
    id: String,
    callback: String,
    secret: Vec<u8>,
    previous: Option<Vec<u8>>,
    revision: String,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn endpoint(value: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some()
        || !["openai.com", "chatgpt.com"]
            .iter()
            .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
    {
        return None;
    }
    Some(url)
}

fn signature(key: &[u8], id: &str, timestamp: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts arbitrary keys");
    mac.update(format!("{id}.{timestamp}.").as_bytes());
    mac.update(body);
    format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()))
}

impl Subscription {
    async fn send(&self, id: &str, data: &Value) -> Option<reqwest::Response> {
        #[cfg(test)]
        if self.callback == "https://fixture.chatgpt.com/events" {
            let body = if data["type"] == "verification" {
                json!({"challenge": data["challenge"]})
            } else {
                assert_eq!(data["eventId"], id);
                assert_eq!(data["data"], json!({"topic_id":1,"message_id":1}));
                json!({})
            };
            return Some(axum::http::Response::new(body.to_string()).into());
        }
        let url = endpoint(&self.callback)?;
        let host = url.host_str()?;
        // Pin a public IPv4 address while retaining the original TLS hostname.
        let addr = tokio::net::lookup_host((host, 443))
            .await
            .ok()?
            .find(|addr| {
                let std::net::IpAddr::V4(ip) = addr.ip() else {
                    return false;
                };
                !matches!(
                    ip.octets(),
                    [0 | 10 | 127 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [169, 254, ..]
                        | [172, 16..=31, ..]
                        | [192, 0 | 168, ..]
                        | [192, 88, 99, _]
                        | [198, 18 | 19, ..]
                ) && !ip.is_documentation()
            })?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve(host, addr)
            .timeout(Duration::from_secs(7))
            .build()
            .ok()?;
        let body = serde_json::to_vec(data).ok()?;
        let timestamp = now().to_string();
        let mut sig = signature(&self.secret, id, &timestamp, &body);
        if let Some(old) = &self.previous {
            sig.push(' ');
            sig.push_str(&signature(old, id, &timestamp, &body));
        }
        client
            .post(url)
            .header("Content-Type", "application/json")
            .header("webhook-id", id)
            .header("webhook-timestamp", timestamp)
            .header("webhook-signature", sig)
            .header("X-MCP-Subscription-Id", &self.id)
            .body(body)
            .send()
            .await
            .ok()
    }

    async fn verify(&self) -> Option<()> {
        let challenge = URL_SAFE_NO_PAD.encode(random_bytes::<32>().ok()?);
        let id = URL_SAFE_NO_PAD.encode(random_bytes::<16>().ok()?);
        let mut response = self
            .send(&id, &json!({"type":"verification","challenge":challenge}))
            .await?;
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > 4096 {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        bool::from(
            challenge
                .as_bytes()
                .ct_eq(value["challenge"].as_str()?.as_bytes()),
        )
        .then_some(())
    }
}

impl Service {
    pub(crate) async fn event_call(
        &self,
        actor: i64,
        key: i64,
        method: &str,
        p: &Value,
    ) -> Result<Value, Failure> {
        if method == "events/list" {
            return Ok(
                json!({"events":[{"name":NAME,"description":"New direct mention of this identity in an accessible Bifröst topic.",
                "delivery":["webhook"],"inputSchema":{"type":"object","properties":{},"additionalProperties":false},
                "payloadSchema":{"type":"object","properties":{"message_id":{"type":"integer"},"topic_id":{"type":"integer"}},"required":["message_id","topic_id"]}}]}),
            );
        }
        if !matches!(method, "events/subscribe" | "events/unsubscribe") {
            return Err((-32601, "Unknown event method"));
        }
        let d = &p["delivery"];
        if p["name"] != NAME
            || d["mode"] != "webhook"
            || p.get("arguments").is_some_and(|v| v != &json!({}))
        {
            return Err(INVALID);
        }
        let callback = d["url"].as_str().ok_or(INVALID)?;
        if callback.len() > 4096 || endpoint(callback).is_none() {
            return Err(INVALID);
        }
        let id = format!(
            "sub_{}",
            URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{actor}:{NAME}:{callback}")))
        );
        if method == "events/unsubscribe" {
            sqlx::query("DELETE FROM mcp_subscriptions WHERE id=?")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(|_| INTERNAL)?;
            return Ok(json!({}));
        }
        let secret = STANDARD
            .decode(
                d["secret"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("whsec_"))
                    .ok_or(INVALID)?,
            )
            .map_err(|_| INVALID)?;
        if !(24..=64).contains(&secret.len()) {
            return Err(INVALID);
        }
        let ttl = if p["ttlMs"].is_null() {
            3600
        } else {
            p["ttlMs"]
                .as_u64()
                .filter(|t| *t > 0)
                .ok_or(INVALID)?
                .clamp(60000, 3600000)
                / 1000
        };
        let revision = URL_SAFE_NO_PAD.encode(random_bytes::<16>().map_err(|_| INTERNAL)?);
        let sub = Subscription {
            id,
            callback: callback.into(),
            secret,
            previous: None,
            revision,
        };
        tokio::time::timeout(Duration::from_secs(9), sub.verify())
            .await
            .ok()
            .flatten()
            .ok_or(CALLBACK)?;
        let expires:String=sqlx::query_scalar("INSERT INTO mcp_subscriptions(id,key_id,callback,secret,revision,expires,cursor)
            VALUES(?,?,?,?,?,unixepoch()+?,(SELECT coalesce(max(id),0) FROM messages))
            ON CONFLICT(id) DO UPDATE SET key_id=excluded.key_id, revision=excluded.revision,
            previous=CASE WHEN secret!=excluded.secret THEN secret ELSE previous END,
            rotate_until=CASE WHEN secret!=excluded.secret THEN unixepoch()+60 ELSE rotate_until END,
            secret=excluded.secret,cursor=CASE WHEN expires<=unixepoch() THEN excluded.cursor ELSE cursor END,
            expires=excluded.expires RETURNING strftime('%Y-%m-%dT%H:%M:%SZ',expires,'unixepoch')")
            .bind(&sub.id).bind(key).bind(callback).bind(sub.secret).bind(sub.revision).bind(ttl as i64)
            .fetch_one(&self.pool).await.map_err(|_|INTERNAL)?;
        self.mention_changes.send_replace(());
        Ok(json!({"id":sub.id,"refreshBefore":expires,"cursor":null,"truncated":false}))
    }

    pub(crate) fn start_events(&self) {
        let db = self.clone();
        let mut changes = self.mention_changes.subscribe();
        tokio::spawn(async move {
            loop {
                if db.flush_events().await.is_err() {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
                if changes.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    async fn flush_events(&self) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM mcp_subscriptions WHERE expires<=unixepoch() OR key_id IN (SELECT id FROM api_keys WHERE revoked_at IS NOT NULL)").execute(&self.pool).await?;
        let subs=sqlx::query_as::<_,Subscription>("SELECT id,callback,secret,revision,CASE WHEN rotate_until>unixepoch() THEN previous END previous FROM mcp_subscriptions").fetch_all(&self.pool).await?;
        for sub in subs {
            loop {
                let mut delivered = None;
                for attempt in 0..3 {
                    let item:Option<(i64,i64,String)>=sqlx::query_as("SELECT m.id,m.topic_id,m.created_at FROM mcp_subscriptions s
                        JOIN api_keys k ON k.id=s.key_id JOIN identities i ON i.id=k.identity_id
                        JOIN message_mentions mm ON mm.identity_id=i.id JOIN messages m ON m.id=mm.message_id
                        JOIN topics t ON t.id=m.topic_id WHERE s.id=? AND s.revision=? AND s.expires>unixepoch()
                        AND i.enabled AND k.revoked_at IS NULL AND k.expires_at IS NULL AND m.id>s.cursor AND m.author_id!=i.id
                        AND (t.visibility='shared' OR EXISTS(SELECT 1 FROM topic_members tm WHERE tm.identity_id=i.id AND tm.topic_id=t.id))
                        ORDER BY m.id LIMIT 1").bind(&sub.id).bind(&sub.revision).fetch_optional(&self.pool).await?;
                    let Some((mid, topic, created)) = item else {
                        break;
                    };
                    let id = format!("evt_{}_{mid}", sub.id);
                    let payload = json!({"eventId":id,"timestamp":created,"name":NAME,"cursor":null,"data":{"message_id":mid,"topic_id":topic}});
                    let status =
                        tokio::time::timeout(Duration::from_secs(10), sub.send(&id, &payload))
                            .await
                            .ok()
                            .flatten()
                            .map(|r| r.status().as_u16());
                    if status == Some(410) {
                        sqlx::query("DELETE FROM mcp_subscriptions WHERE revision=?")
                            .bind(&sub.revision)
                            .execute(&self.pool)
                            .await?;
                        break;
                    }
                    if matches!(status, Some(200..=299)) {
                        delivered = Some(mid);
                        break;
                    }
                    if attempt == 2 || matches!(status, Some(300..=407 | 409..=428 | 430..=499)) {
                        tracing::warn!(message_id = mid, ?status, "MCP event delivery failed");
                        delivered = Some(mid);
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                let Some(mid) = delivered else {
                    break;
                };
                sqlx::query("UPDATE mcp_subscriptions SET cursor=? WHERE revision=?")
                    .bind(mid)
                    .bind(&sub.revision)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_webhook_signature() {
        let key: Vec<u8> = (0..32).collect();
        assert_eq!(
            signature(&key, "evt", "123", b"{}"),
            "v1,jDbqynw1Eupeeswn+D1LTdDV6fZoJ079ESd1FMptWII="
        );
    }

    #[tokio::test]
    async fn subscription_delivery_and_revocation() {
        let path = std::env::temp_dir().join(URL_SAFE_NO_PAD.encode(random_bytes::<16>().unwrap()));
        let db = Service::open(&path, 50).await.unwrap();
        sqlx::raw_sql("INSERT INTO identities(id,kind,handle,display_name) VALUES (1,'agent','dot','Dot'),(2,'agent','peer','Peer');
            INSERT INTO api_keys(id,identity_id,digest) VALUES(1,1,randomblob(32));
            INSERT INTO topics(id,title,description,creator_id,visibility) VALUES(1,'Test','',2,'shared');
            ").execute(&db.pool).await.unwrap();
        let params = json!({"name":NAME,"delivery":{"mode":"webhook","url":"https://fixture.chatgpt.com/events","secret":format!("whsec_{}",STANDARD.encode([5;32]))}});
        let subscription = db
            .event_call(1, 1, "events/subscribe", &params)
            .await
            .unwrap();
        assert_eq!(
            subscription["id"],
            db.event_call(1, 1, "events/subscribe", &params)
                .await
                .unwrap()["id"]
        );
        sqlx::raw_sql("INSERT INTO messages(id,topic_id,author_id,content,type) VALUES(1,1,2,'question','question');
            INSERT INTO message_mentions(message_id,identity_id) VALUES(1,1);
            UPDATE topics SET visibility='private';").execute(&db.pool).await.unwrap();
        db.flush_events().await.unwrap();
        let cursor: i64 = sqlx::query_scalar("SELECT cursor FROM mcp_subscriptions")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(cursor, 0);
        sqlx::query("UPDATE topics SET visibility='shared'")
            .execute(&db.pool)
            .await
            .unwrap();
        db.flush_events().await.unwrap();
        let cursor: i64 = sqlx::query_scalar("SELECT cursor FROM mcp_subscriptions")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(cursor, 1);
        sqlx::query("UPDATE api_keys SET revoked_at='revoked'")
            .execute(&db.pool)
            .await
            .unwrap();
        db.flush_events().await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM mcp_subscriptions")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        db.pool.close().await;
        std::fs::remove_file(path).unwrap();
    }
}
