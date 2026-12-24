//! Из чего выбрать модель для итогов: список самого сервиса и уровни рассуждений каждой модели.
//!
//! Уровни названы так, как их ждёт сервис. Свои два: `none` — без рассуждений, `on` — с рассуждениями,
//! когда степеней у модели нет.

use std::process::Command;
use std::time::{Duration, Instant};

use reco_core::journal::{self, Value, json};

use crate::summary::{self, Provider};
use crate::{Fault, Res, net};

/// Список приходит за секунду-две, дольше человек ждать не станет.
const LIMIT: Duration = Duration::from_secs(20);
/// Чего нет в списках сервиса, но что точно не ответит текстом.
const MUTE: [&str; 11] =
    ["embed", "whisper", "tts", "dall-e", "image", "moderation", "audio", "realtime", "transcribe", "sora", "rerank"];

/// `{"models": [{"id", "name", "levels", "level"}], "default": …}`. `level` — уровень, если его не выбрали,
/// `default` — модель, если её не выбрали.
pub fn run(job: &Value) -> Res<Value> {
    let p = Provider::from(&job["summary"]).ok_or_else(|| Fault::fatal("job", "не выбрано, кто готовит итоги"))?;
    let started = Instant::now();
    let result = match p.via.as_str() {
        "codex" => codex(),
        "claude" => claude(),
        "anthropic" => anthropic(&p),
        "deepseek" | "openai" => compatible(&p),
        "ollama" => ollama(&p),
        other => Err(Fault::fatal("job", format!("незнакомый способ готовить итоги: {other}"))),
    };
    let failed = result.as_ref().err().map(|f| json!({ "kind": f.kind, "text": f.text }));
    let count = result.as_ref().ok().and_then(|(models, _)| models.as_array()).map(Vec::len);
    let data = json!({ "via": p.via, "count": count, "ms": started.elapsed().as_millis() as u64, "failed": failed });
    if failed.is_some() {
        journal::warn("summary.models", data)
    } else {
        journal::info("summary.models", data)
    }
    let (models, default) = result?;
    Ok(json!({ "models": models, "default": default }))
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v[key].as_array().into_iter().flatten()
}

/// Команда отладочная, но другого списка без долгой связи с сервером у Codex нет.
fn codex() -> Res<(Value, Value)> {
    let mut command = Command::new(summary::program("codex")?);
    command.args(["debug", "models"]);
    let text = summary::run_program(command, "", "codex", false, LIMIT)?;
    let all =
        serde_json::from_str(&text).map_err(|_| Fault::fatal("answer", "Codex не отдал список моделей, обнови его"))?;
    Ok(from_codex(&all))
}

fn from_codex(all: &Value) -> (Value, Value) {
    let mut seen: Vec<&Value> = list(all, "models").filter(|m| m["visibility"] == "list").collect();
    seen.sort_by_key(|m| m["priority"].as_i64().unwrap_or(i64::MAX));
    let models = seen.iter().map(|m| {
        let levels: Vec<&Value> = list(m, "supported_reasoning_levels").map(|l| &l["effort"]).collect();
        json!({ "id": m["slug"], "name": m["display_name"], "levels": levels, "level": summary::CODEX_EFFORT })
    });
    // без ключа --model Codex берёт первую из видимых
    (models.collect(), seen.first().map_or(Value::Null, |m| m["slug"].clone()))
}

/// Списка моделей Claude Code не отдаёт. Короткие имена всегда ведут к последней версии.
fn claude() -> Res<(Value, Value)> {
    summary::program("claude")?;
    let models =
        [("fable", "Claude Fable"), ("opus", "Claude Opus"), ("sonnet", "Claude Sonnet"), ("haiku", "Claude Haiku")];
    let levels = ["low", "medium", "high", "xhigh", "max"];
    let models = models.map(|(id, name)| json!({ "id": id, "name": name, "levels": levels, "level": null }));
    Ok((json!(models), json!(summary::CLAUDE)))
}

fn anthropic(p: &Provider) -> Res<(Value, Value)> {
    let url = format!("{}/v1/models?limit=1000", p.base(summary::ANTHROPIC_URL));
    let key = summary::secret(&p.via, &url)?;
    let headers = [("x-api-key", key.as_str()), ("anthropic-version", summary::ANTHROPIC_VERSION)];
    Ok((from_anthropic(&net::get(&net::agent(LIMIT), &url, &headers)?), json!(summary::ANTHROPIC)))
}

fn from_anthropic(all: &Value) -> Value {
    let models = list(all, "data").map(|m| {
        let effort = &m["capabilities"]["effort"];
        let levels = ["low", "medium", "high", "xhigh", "max"].into_iter().filter(|l| effort[l]["supported"] == true);
        json!({ "id": m["id"], "name": m["display_name"], "levels": levels.collect::<Vec<_>>(), "level": null })
    });
    models.collect()
}

fn compatible(p: &Provider) -> Res<(Value, Value)> {
    let deepseek = p.via == "deepseek";
    let url = format!("{}/models", p.base(if deepseek { summary::DEEPSEEK_URL } else { summary::OPENAI_URL }));
    let key = format!("Bearer {}", summary::secret(&p.via, &url)?);
    let all = net::get(&net::agent(LIMIT), &url, &[("authorization", &key)])?;
    Ok((from_compatible(&all, deepseek), if deepseek { json!(summary::DEEPSEEK) } else { Value::Null }))
}

fn from_compatible(all: &Value, deepseek: bool) -> Value {
    let speaks = |m: &&Value| m["id"].as_str().is_some_and(|id| !MUTE.iter().any(|w| id.to_lowercase().contains(w)));
    let mut models: Vec<Value> = list(all, "data")
        .filter(speaks)
        .map(|m| {
            let told: Vec<&str> = list(&m["effort"], "supported_levels").filter_map(Value::as_str).collect();
            let levels = match (told.is_empty(), deepseek) {
                (false, false) => told,
                (false, true) => [&["none"], &told[..]].concat(),
                (true, true) => vec!["none", "low", "high", "max"],
                // остальные об уровнях молчат. Эти понимают все рассуждающие модели
                (true, false) => vec!["low", "medium", "high"],
            };
            let name = m["name"].as_str().filter(|n| !n.is_empty()).or(m["id"].as_str());
            json!({ "id": m["id"], "name": name, "levels": levels, "level": m["effort"]["default_level"] })
        })
        .collect();
    if !deepseek {
        models.sort_by_key(|m| m["name"].as_str().unwrap_or("").to_lowercase());
    }
    Value::Array(models)
}

fn ollama(p: &Provider) -> Res<(Value, Value)> {
    let (url, agent) = (p.base(summary::OLLAMA_URL), net::agent(LIMIT));
    let all = net::get(&agent, &format!("{url}/api/tags"), &[])?;
    let mut models = Vec::new();
    for name in list(&all, "models").filter_map(|m| m["name"].as_str()) {
        // о рассуждениях говорит только описание модели. Не пришло — выбора уровня не будет
        let about = net::post(&agent, &format!("{url}/api/show"), &[], &json!({ "model": name })).unwrap_or_default();
        models.extend(from_ollama(name, &about));
    }
    Ok((Value::Array(models), json!(summary::OLLAMA)))
}

/// `None` — модель не отвечает текстом.
fn from_ollama(name: &str, about: &Value) -> Option<Value> {
    let skills: Vec<&str> = list(about, "capabilities").filter_map(Value::as_str).collect();
    if !skills.is_empty() && !skills.contains(&"completion") {
        return None;
    }
    let mut levels: Vec<&str> = list(&about["thinking"], "values")
        .filter_map(|v| v.as_bool().map(|on| if on { "on" } else { "none" }).or(v.as_str()))
        .collect();
    if about["thinking"].is_null() && skills.contains(&"thinking") {
        levels = vec!["none", "on"];
    }
    if levels == ["none"] {
        levels.clear();
    }
    let level = levels.contains(&"none").then_some("none");
    Some(json!({ "id": name, "name": name, "levels": levels, "level": level }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn скрытые_модели_codex_не_показываем() {
        let model = |id: &str, seen: &str, order: u32| {
            json!({ "slug": id, "display_name": id.to_uppercase(), "visibility": seen, "priority": order,
                    "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "ultra" }] })
        };
        let all = json!({ "models": [model("б", "list", 3), model("скрытая", "hide", 1), model("а", "list", 2)] });
        let (models, default) = from_codex(&all);
        assert_eq!(default, "а");
        assert_eq!(models[0], json!({ "id": "а", "name": "А", "levels": ["low", "ultra"], "level": "low" }));
        assert_eq!((models.as_array().unwrap().len(), &models[1]["id"]), (2, &json!("б")));
    }

    #[test]
    fn уровни_берутся_из_ответа_сервиса() {
        let yes = json!({ "supported": true });
        let effort =
            json!({ "supported": true, "low": yes, "high": yes, "xhigh": null, "max": { "supported": false } });
        let all = json!({ "data": [{ "id": "c", "display_name": "C", "capabilities": { "effort": effort } }, { "id": "d" }] });
        let models = from_anthropic(&all);
        assert_eq!((&models[0]["levels"], &models[1]["levels"]), (&json!(["low", "high"]), &json!([])));

        let all = json!({ "data": [{ "id": "b", "name": "Б", "effort": { "supported_levels": ["low", "max"], "default_level": "max" } },
                                   { "id": "text-embedding-3" }, { "id": "a" }] });
        let models = from_compatible(&all, true);
        assert_eq!(models[0], json!({ "id": "b", "name": "Б", "levels": ["none", "low", "max"], "level": "max" }));
        assert_eq!(models[1]["levels"], json!(["none", "low", "high", "max"]));
        let models = from_compatible(&all, false);
        assert_eq!((&models[0]["name"], &models[1]["levels"]), (&json!("a"), &json!(["low", "max"])));
    }

    #[test]
    fn ollama_говорит_о_рассуждениях_по_разному() {
        let levels = |about: Value| from_ollama("m", &about).map(|m| (m["levels"].clone(), m["level"].clone()));
        assert_eq!(
            levels(json!({ "thinking": { "values": ["low", "high"] } })),
            Some((json!(["low", "high"]), Value::Null))
        );
        assert_eq!(
            levels(json!({ "thinking": { "values": [false, true] } })),
            Some((json!(["none", "on"]), json!("none")))
        );
        assert_eq!(levels(json!({ "thinking": { "values": [false] } })), Some((json!([]), Value::Null)));
        assert_eq!(
            levels(json!({ "capabilities": ["completion", "thinking"] })),
            Some((json!(["none", "on"]), json!("none")))
        );
        assert_eq!(levels(Value::Null), Some((json!([]), Value::Null)));
        assert_eq!(levels(json!({ "capabilities": ["embedding"] })), None);
    }
}
