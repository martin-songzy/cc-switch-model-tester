//! CC Switch 余额查询。脚本在独立 QuickJS 运行时中执行，只有显式的查询请求可访问网络。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use reqwest::{Client, Method, Url};
use rquickjs::{Context, Function, Object, Persistent, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::domain::{AppType, ProviderSnapshot};

const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Balance {
    pub remaining: f64,
    pub unit: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageQuery {
    enabled: bool,
    #[serde(default)]
    code: String,
    timeout: Option<u64>,
    base_url: Option<String>,
    api_key: Option<String>,
    access_token: Option<String>,
    user_id: Option<String>,
    template_type: Option<String>,
}

#[derive(Deserialize)]
struct ScriptRequest {
    url: String,
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    body: Option<String>,
}

impl UsageQuery {
    pub fn from_provider(meta: &str, snap: &ProviderSnapshot) -> Option<Self> {
        let meta: Value = serde_json::from_str(meta).ok()?;
        let mut query: Self = serde_json::from_value(meta.get("usage_script")?.clone()).ok()?;
        if !query.enabled || (query.code.trim().is_empty() && query.template_type.as_deref() != Some("balance")) {
            return None;
        }
        let fallback_key = match snap.app {
            AppType::Pi => {
                let raw = snap.passthrough["apiKey"].as_str().unwrap_or_default();
                resolve_pi_key(raw)
            }
            _ => snap.credential.as_ref().map(|c| c.secret.clone()).unwrap_or_default(),
        };
        query.api_key = Some(query.api_key.filter(|key| !key.trim().is_empty()).unwrap_or(fallback_key));
        let base_url = query.base_url.filter(|url| !url.trim().is_empty()).unwrap_or_else(|| snap.endpoint.clone());
        query.base_url = Some(base_url.trim().trim_end_matches('/').to_owned());
        Some(query)
    }

    pub async fn fetch(self, client: Client, cancel: CancellationToken) -> Vec<Balance> {
        if self.template_type.as_deref() == Some("balance") {
            return self.fetch_native(&client).await.unwrap_or_default();
        }
        // QuickJS values stay on this worker across the request. HTTP runs on Tokio.
        let executor = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || self.execute_script(client, executor, cancel))
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn execute_script(
        self,
        client: Client,
        executor: tokio::runtime::Handle,
        cancel: CancellationToken,
    ) -> Option<Vec<Balance>> {
        let base = self.base_url.as_deref().unwrap_or_default();
        let script = replace_vars(&self.code, &[
            ("{{baseUrl}}", Some(base)),
            ("{{apiKey}}", self.api_key.as_deref()),
            ("{{accessToken}}", self.access_token.as_deref()),
            ("{{userId}}", self.user_id.as_deref()),
        ]);
        let runtime = Runtime::new().ok()?;
        runtime.set_memory_limit(16 * 1024 * 1024);
        runtime.set_max_stack_size(256 * 1024);
        set_deadline(&runtime, &cancel);
        let context = Context::full(&runtime).ok()?;
        let (request, config) = context.with(|ctx| {
            let config: Object = ctx.eval(script).ok()?;
            let request: Object = config.get("request").ok()?;
            let request_json: String = ctx.json_stringify(request).ok()??.get().ok()?;
            let request: ScriptRequest = serde_json::from_str(&request_json).ok()?;
            Some((request, Persistent::save(&ctx, config)))
        })?;
        let url = validated_url(&request.url, base, self.template_type.as_deref() == Some("custom"))?;
        let method = Method::from_bytes(request.method.to_ascii_uppercase().as_bytes()).ok()?;
        if method != Method::GET && method != Method::POST {
            return None;
        }
        let mut builder = client.request(method, url);
        for (name, value) in request.headers {
            if !name.eq_ignore_ascii_case("host") && !name.eq_ignore_ascii_case("content-length") {
                builder = builder.header(name, value);
            }
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let text = executor.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                response = read_response(builder, self.timeout.unwrap_or(10)) => response,
            }
        })?;
        set_deadline(&runtime, &cancel);
        let result = context.with(|ctx| {
            let config = config.restore(&ctx).ok()?;
            let extractor: Function = config.get("extractor").ok()?;
            let data = ctx.json_parse(text.as_slice()).ok()?;
            let result: rquickjs::Value = extractor.call((data,)).ok()?;
            let result_json: String = ctx.json_stringify(result).ok()??.get().ok()?;
            serde_json::from_str(&result_json).ok()
        })?;
        let mut balances = balances_from_result(result);
        let secrets = [self.api_key.as_deref(), self.access_token.as_deref(), self.user_id.as_deref()];
        for balance in &mut balances {
            if balance.unit.as_ref().is_some_and(|unit| {
                secrets.into_iter().flatten().any(|value| !value.is_empty() && unit.contains(value))
            }) {
                balance.unit = None;
            }
        }
        Some(balances)
    }

    async fn fetch_native(&self, client: &Client) -> Option<Vec<Balance>> {
        let key = self.api_key.as_deref().filter(|key| !key.is_empty())?;
        let base = Url::parse(self.base_url.as_deref()?).ok()?;
        let (kind, url) = native_endpoint(&base)?;
        let request = client.get(url).bearer_auth(key).header("Accept", "application/json");
        let bytes = read_response(request, self.timeout.unwrap_or(15)).await?;
        let response = serde_json::from_slice(&bytes).ok()?;
        let mut balances = native_balances(kind, &response);
        for balance in &mut balances {
            if balance.unit.as_ref().is_some_and(|unit| unit.contains(key)) {
                balance.unit = None;
            }
        }
        Some(balances)
    }
}

pub fn http_client(proxy: Option<&str>) -> Option<Client> {
    let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = proxy.map(str::trim).filter(|proxy| !proxy.is_empty()) {
        builder = if proxy.eq_ignore_ascii_case("direct") {
            builder.no_proxy()
        } else {
            builder.proxy(reqwest::Proxy::all(proxy).ok()?)
        };
    }
    builder.build().ok()
}

fn set_deadline(runtime: &Runtime, cancel: &CancellationToken) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancel = cancel.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        cancel.is_cancelled() || Instant::now() > deadline
    })));
}

fn replace_vars(code: &str, vars: &[(&str, Option<&str>)]) -> String {
    let mut output = String::new();
    let mut rest = code;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        if let Some((token, value)) = vars.iter().find_map(|&(token, value)| {
            value.filter(|_| rest.starts_with(token)).map(|value| (token, value))
        }) {
            for ch in value.chars() {
                match ch {
                    '\\' | '"' | '\'' | '`' | '$' => { output.push('\\'); output.push(ch); }
                    '\n' => output.push_str("\\n"),
                    '\r' => output.push_str("\\r"),
                    '\0' => output.push_str("\\u0000"),
                    '\u{2028}' => output.push_str("\\u2028"),
                    '\u{2029}' => output.push_str("\\u2029"),
                    _ => output.push(ch),
                }
            }
            rest = &rest[token.len()..];
        } else {
            output.push_str("{{");
            rest = &rest[2..];
        }
    }
    output.push_str(rest);
    output
}

fn resolve_pi_key(key: &str) -> String {
    if key.starts_with('!') {
        return String::new();
    }
    let mut resolved = String::new();
    let mut rest = key;
    while let Some(offset) = rest.find('$') {
        resolved.push_str(&rest[..offset]);
        rest = &rest[offset + 1..];
        if let Some(ch @ ('$' | '!')) = rest.chars().next() {
            resolved.push(ch);
            rest = &rest[1..];
            continue;
        }
        let is_name_start = |ch: char| ch.is_ascii_alphabetic() || ch == '_';
        let is_name_char = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
        let name = if let Some(braced) = rest.strip_prefix('{') {
            braced.split_once('}').filter(|(name, _)| name.starts_with(is_name_start) && name.chars().all(is_name_char))
        } else if rest.starts_with(is_name_start) {
            let end = rest.find(|ch| !is_name_char(ch)).unwrap_or(rest.len());
            Some(rest.split_at(end))
        } else {
            None
        };
        if let Some((name, after)) = name {
            let Ok(value) = std::env::var(name) else { return String::new() };
            if value.is_empty() { return String::new() }
            resolved.push_str(&value);
            rest = after;
        } else {
            resolved.push('$');
        }
    }
    resolved.push_str(rest);
    resolved
}

fn validated_url(raw: &str, base: &str, custom: bool) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if !custom {
        let host = url.host_str()?.trim_matches(['[', ']']);
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback());
        if url.scheme() != "https" && !loopback {
            return None;
        }
        if !base.is_empty() && Url::parse(base).ok()?.origin() != url.origin() {
            return None;
        }
    }
    Some(url)
}

async fn read_response(builder: reqwest::RequestBuilder, seconds: u64) -> Option<Vec<u8>> {
    let mut response = builder.timeout(Duration::from_secs(seconds.clamp(2, 30))).send().await.ok()?;
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > MAX_RESPONSE_BYTES as u64) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

fn balances_from_result(result: Value) -> Vec<Balance> {
    let rows = match result {
        Value::Array(rows) => rows,
        row => vec![row],
    };
    rows.into_iter().filter_map(|row| {
        if row["isValid"] == false {
            return None;
        }
        Some(Balance {
            remaining: row["remaining"].as_f64()?,
            unit: row["unit"].as_str().map(str::trim)
                .filter(|unit| !unit.is_empty() && unit.chars().count() <= 24)
                .map(crate::redact::redact_text),
        })
    }).collect()
}

// CC Switch 4.0.52 的原生余额模板。套餐窗口限额没有站点余额，保持空白。
fn native_endpoint(base: &Url) -> Option<(&str, String)> {
    if base.scheme() != "https" || !base.username().is_empty() || base.password().is_some() {
        return None;
    }
    let host = base.host_str()?.trim_end_matches('.');
    let (kind, path) = match host {
        "api.deepseek.com" => ("deepseek", "https://api.deepseek.com/user/balance"),
        "api.stepfun.com" | "api.stepfun.ai" => ("stepfun", "https://api.stepfun.com/v1/accounts"),
        "api.siliconflow.cn" => ("siliconflow-cn", "https://api.siliconflow.cn/v1/user/info"),
        "api.siliconflow.com" => ("siliconflow", "https://api.siliconflow.com/v1/user/info"),
        "openrouter.ai" => ("openrouter", "https://openrouter.ai/api/v1/credits"),
        "api.novita.ai" => ("novita", "https://api.novita.ai/v3/user/balance"),
        "api.xiaomimimo.com" => ("mimo", "https://api.xiaomimimo.com/v1/platform/balance"),
        host if ["88api.ai", "88api.net"].iter().any(|domain| {
            host == *domain || host.strip_suffix(*domain).is_some_and(|prefix| prefix.ends_with('.'))
        }) => return Some(("88api", base.join("/api/usage/token/").ok()?.to_string())),
        _ => return None,
    };
    Some((kind, path.to_owned()))
}

fn native_balances(kind: &str, response: &Value) -> Vec<Balance> {
    let number = |value: &Value| value.as_f64().or_else(|| value.as_str()?.parse().ok()).filter(|n| n.is_finite());
    let data = &response["data"];
    let balances = || -> Option<Value> {
        let (remaining, unit) = match kind {
            "openrouter" => {
                let data = response.get("data").unwrap_or(response);
                (number(&data["total_credits"])? - number(&data["total_usage"])?, "USD")
            }
            "stepfun" => (number(&response["balance"])?, "CNY"),
            "siliconflow-cn" => (number(&data["totalBalance"])?, "CNY"),
            "siliconflow" => (number(&data["totalBalance"])?, "USD"),
            "novita" => (number(&response["availableBalance"])? / 10_000.0, "USD"),
            "88api" if response["code"] == true => {
                let wallet = number(&data["user_quota"]["total_available"]);
                let remaining = wallet.or_else(|| (data["unlimited_quota"] == false).then(|| number(&data["total_available"])).flatten())?;
                (remaining / 500_000.0, "CNY")
            }
            "deepseek" => return Some(Value::Array(response["balance_infos"].as_array()?.iter().filter_map(|row| {
                Some(json!({"remaining":number(&row["total_balance"])?,"unit":row["currency"]}))
            }).collect())),
            "mimo" => return Some(Value::Array(response["balance_infos"].as_array()?.iter().filter_map(|row| {
                let remaining = number(&row["total_available"])? - number(&row["frozen_balance"]).unwrap_or_default();
                Some(json!({"remaining":remaining,"unit":row["currency"].as_str().unwrap_or("CNY")}))
            }).collect())),
            _ => return None,
        };
        Some(json!({"remaining": remaining, "unit": unit}))
    };
    balances().map(balances_from_result).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_zero_and_multiple_wallets() {
        let balances = balances_from_result(json!([
            {"remaining":0,"unit":"USD"}, {"remaining":2.5,"unit":"CNY"},
            {"remaining":99,"isValid":false}, {"remaining":null}
        ]));
        assert_eq!(balances.len(), 2);
        assert_eq!(balances[0].remaining, 0.0);
        assert_eq!(balances[1].unit.as_deref(), Some("CNY"));
    }

    #[test]
    fn validates_origin_and_expands_variables_once() {
        assert!(validated_url("https://example.com/account", "https://example.com/v1", false).is_some());
        assert!(validated_url("https://other.com/account", "https://example.com", false).is_none());
        assert!(validated_url("http://example.com/account", "http://example.com", false).is_none());
        assert_eq!(replace_vars("'{{apiKey}}' '{{baseUrl}}'", &[("{{apiKey}}", Some("'{{baseUrl}}")), ("{{baseUrl}}", Some("b"))]), "'\\'{{baseUrl}}' 'b'");
    }

    #[tokio::test]
    async fn runs_configured_script_against_mock_site() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap().to_lowercase();
            assert!(request.starts_with("get /usage "));
            assert!(request.contains("authorization: bearer test"));
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\n{\"n\":0}").await.unwrap();
        });
        let query = UsageQuery {
            enabled: true, timeout: Some(3), api_key: Some("test".into()),
            base_url: Some(format!("http://{address}")), access_token: None, user_id: None,
            template_type: None,
            code: "({request:{url:'{{baseUrl}}/usage',method:'GET',headers:{Authorization:'Bearer {{apiKey}}'}},extractor:r=>({remaining:r.n,unit:'USD'})})".into(),
        };
        let balances = query.fetch(http_client(Some("direct")).unwrap(), CancellationToken::new()).await;
        server.abort();
        assert_eq!(balances.len(), 1);
        assert_eq!(balances[0].remaining, 0.0);
    }
}
