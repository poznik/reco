//! Запросы по HTTPS. Сертификаты проверяет Windows.

use std::time::Duration;

use reco_core::journal::Value;
use ureq::Agent;
use ureq::config::{Config, ConfigBuilder};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::{Fault, Res};

/// `answer` — сколько ждать начала ответа: языковой модели нужны минуты.
pub fn agent(answer: Duration) -> Agent {
    config(answer).build().into()
}

/// Без переадресаций: их разбирает тот, кто спрашивает.
pub fn direct(answer: Duration) -> Agent {
    config(answer).max_redirects(0).https_only(true).build().into()
}

fn config(answer: Duration) -> ConfigBuilder<ureq::typestate::AgentScope> {
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    Config::builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(answer))
        // начал отвечать и замолчал: без этого очередь ждала бы его час
        .timeout_per_read(Some(answer))
        .http_status_as_error(false)
        .user_agent("reco")
}

/// Сеть пропала или сервис не ответил: стоит подождать.
pub fn offline(e: &ureq::Error) -> Fault {
    Fault::again("offline", format!("нет связи: {e}"))
}

/// Отправляет JSON и читает JSON. Ошибку сервиса переводит в причину для человека.
pub fn post(agent: &Agent, url: &str, headers: &[(&str, &str)], body: &Value) -> Res<Value> {
    let mut request = agent.post(url).header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    read(request.send(body.to_string()).map_err(|e| offline(&e))?)
}

pub fn get(agent: &Agent, url: &str, headers: &[(&str, &str)]) -> Res<Value> {
    let mut request = agent.get(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    read(request.call().map_err(|e| offline(&e))?)
}

fn read(mut answer: ureq::http::Response<ureq::Body>) -> Res<Value> {
    let status = answer.status().as_u16();
    let text = answer.body_mut().read_to_string().map_err(|e| match e {
        // связь есть, и новая попытка по этой причине длилась бы вечно
        ureq::Error::BodyExceedsLimit(_) => Fault::again("answer", "ответ сервиса слишком велик"),
        e => offline(&e),
    })?;
    if (200..300).contains(&status) {
        return serde_json::from_str(&text).map_err(|e| Fault::again("answer", format!("ответ не читается: {e}")));
    }
    let value: Value = serde_json::from_str(&text).unwrap_or_default();
    // только пояснение сервиса и коротко: в нём не должно оказаться текста встречи
    let error = &value["error"];
    let why = error["message"].as_str().or(error.as_str()).unwrap_or("без пояснения");
    let why: String = why.chars().take(200).collect();
    Err(match status {
        401 | 403 => Fault::fatal("key", format!("сервис не принял ключ ({status}): {why}")),
        402 => Fault::fatal("money", format!("на счёте сервиса нет денег: {why}")),
        400 | 404 | 413 | 422 => Fault::fatal("refused", format!("сервис отклонил запрос ({status}): {why}")),
        429 => Fault::again("limit", format!("исчерпан лимит сервиса: {why}")),
        _ => Fault::again("service", format!("сервис не справился ({status}): {why}")),
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    use super::*;

    /// Сервис, который отвечает одним и тем же и дальше молчит, не закрывая связь.
    fn service(answer: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut guest, _) = listener.accept().unwrap();
            let _ = guest.read(&mut [0; 4096]);
            let _ = guest.write_all(&answer);
            std::thread::sleep(Duration::from_secs(20));
        });
        url
    }

    fn head(length: usize) -> Vec<u8> {
        format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n").into_bytes()
    }

    #[test]
    fn замолчавший_сервис_очередь_не_держит() {
        for started in [Vec::new(), head(100), [head(100), b"{\"a\":".to_vec()].concat()] {
            let from = Instant::now();
            let fault = get(&agent(Duration::from_secs(1)), &service(started), &[]).unwrap_err();
            assert!(fault.kind == "offline" && from.elapsed() < Duration::from_secs(5), "{}", fault.text);
        }
    }

    #[test]
    fn огромный_ответ_не_похож_на_обрыв_сети() {
        let size = 11 << 20;
        let url = service([head(size), vec![b' '; size]].concat());
        assert_eq!(get(&agent(Duration::from_secs(10)), &url, &[]).unwrap_err().kind, "answer");
    }
}
