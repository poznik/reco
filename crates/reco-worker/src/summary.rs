//! Итоги встречи. Текст получает тот, кого выбрал пользователь: подписка, ключ или Ollama.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use reco_core::journal::{self, Value, json};
use reco_core::library;
use reco_core::summary::{About, TEMPLATE, prompt, tidy};
use reco_core::talk::{self, Names};
use reco_win::child::Family;
use reco_win::secrets;
use reco_win::system::Waited;

use crate::{Fault, Res, net, save};

/// У каких сервисов бывает ключ.
pub const KEYS: [&str; 3] = ["deepseek", "openai", "anthropic"];
/// Дольше этого ответа не ждём.
const LIMIT: Duration = Duration::from_secs(600);
/// То же, когда просят думать как можно глубже.
const DEEP_LIMIT: Duration = Duration::from_secs(1_200);
/// Предел длины ответа, в частях слов. Рассуждения модели тоже входят.
const ANSWER: u32 = 16_000;
/// То же для глубоких рассуждений. Столько умеет каждая модель, у которой есть их уровни.
const DEEP_ANSWER: u32 = 64_000;

pub const OPENAI_URL: &str = "https://api.openai.com/v1";
pub const DEEPSEEK_URL: &str = "https://api.deepseek.com";
pub const ANTHROPIC_URL: &str = "https://api.anthropic.com";
pub const OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Модели, если человек не выбрал свою.
pub const CLAUDE: &str = "sonnet";
pub const DEEPSEEK: &str = "deepseek-flash";
pub const ANTHROPIC: &str = "claude-opus-5-6";
pub const OLLAMA: &str = "qwen3:8b";
/// Пересказу долгие рассуждения не нужны, а лимит подписки они тратят.
pub const CODEX_EFFORT: &str = "low";

/// Кто готовит итоги.
pub struct Provider {
    pub via: String,
    model: Option<String>,
    url: Option<String>,
    /// Уровень рассуждений, как его называет сервис.
    effort: Option<String>,
}

impl Provider {
    pub fn from(v: &Value) -> Option<Self> {
        let text = |key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Self { via: text("via")?, model: text("model"), url: text("url"), effort: text("effort") })
    }

    /// Адрес сервиса: свой или обычный.
    pub fn base<'a>(&'a self, usual: &'a str) -> &'a str {
        self.url.as_deref().unwrap_or(usual).trim_end_matches('/')
    }

    fn deep(&self) -> bool {
        self.effort.as_deref().is_some_and(|e| ["xhigh", "max", "ultra"].contains(&e))
    }

    fn limit(&self) -> Duration {
        if self.deep() { DEEP_LIMIT } else { LIMIT }
    }

    fn ask(&self, prompt: &str) -> Res<String> {
        match self.via.as_str() {
            "codex" => codex(prompt, self),
            "claude" => claude(prompt, self),
            "anthropic" => anthropic(prompt, self),
            "openai" => compatible(prompt, self, OPENAI_URL, None),
            "deepseek" => compatible(prompt, self, DEEPSEEK_URL, Some(DEEPSEEK)),
            "ollama" => ollama(prompt, self),
            other => Err(Fault::fatal("job", format!("незнакомый способ готовить итоги: {other}"))),
        }
    }
}

fn is_file(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}

/// Ищет программу там же, где консоль, и в обычных местах установки: у значка в трее
/// переменная PATH бывает старее, чем установленная программа.
pub fn program(name: &str) -> Res<PathBuf> {
    let var = |key: &str| std::env::var_os(key).map(PathBuf::from).unwrap_or_default();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    dirs.extend([var("APPDATA").join("npm"), var("USERPROFILE").join(".local").join("bin")]);
    let found = dirs.iter().find_map(|d| ["exe", "cmd"].iter().find_map(|e| is_file(d.join(name).with_extension(e))));
    found.ok_or_else(|| Fault::fatal("no-program", format!("программа {name} не найдена")))
}

/// Запускает программу в пустой папке: чужих файлов она там не увидит.
/// `file` — ответ она кладёт в файл сама, ключом `-o`.
pub fn run_program(mut command: Command, prompt: &str, name: &str, file: bool, limit: Duration) -> Res<String> {
    let room = std::env::temp_dir().join(format!("reco-summary-{}", std::process::id()));
    fs::create_dir_all(&room)?;
    let answer = room.join("answer.txt");
    command.current_dir(&room).stdin(Stdio::piped()).stderr(Stdio::piped());
    if file {
        command.arg("-o").arg(&answer).arg("-").stdout(Stdio::null());
    } else {
        command.stdout(Stdio::from(fs::File::create(&answer)?));
    }
    let started = Instant::now();
    let mut family = Family::spawn(&mut command, true, true)?;
    let mut input = family.child.stdin.take().expect("ввод подключён");
    let mut errors = family.child.stderr.take().expect("вывод подключён");
    let text = prompt.to_owned();
    // пишем и читаем в отдельных потоках: заполненный канал остановил бы обе программы
    std::thread::spawn(move || input.write_all(text.as_bytes()));
    let errors = std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = std::io::Read::read_to_end(&mut errors, &mut all);
        String::from_utf8_lossy(&all).into_owned()
    });
    let mut waited = Waited::new();
    let status = loop {
        if let Some(status) = family.child.try_wait()? {
            break status;
        }
        if waited.step() > limit {
            family.kill();
            let _ = fs::remove_dir_all(&room);
            return Err(Fault::again("slow", format!("{name} не ответил за {} с", limit.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    // потомки могли пережить программу и держать вывод открытым
    family.kill();
    let errors = errors.join().unwrap_or_default();
    let said = fs::read_to_string(&answer).unwrap_or_default();
    let _ = fs::remove_dir_all(&room);
    journal::debug(
        "summary.program",
        json!({ "name": name, "code": status.code(), "ms": started.elapsed().as_millis() as u64, "chars": said.chars().count() }),
    );
    if status.success() && !said.trim().is_empty() {
        return Ok(said);
    }
    Err(explain(name, &format!("{errors}\n{}", if status.success() { "" } else { &said })))
}

/// Переводит жалобу программы в причину. Сам её вывод никуда не пишем: в нём может быть текст встречи.
fn explain(name: &str, output: &str) -> Fault {
    let low = output.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    if has(&["not logged in", "login", "log in", "unauthorized", "401", "authentication"]) {
        Fault::fatal("login", format!("в {name} нужно войти заново"))
    } else if has(&["usage limit", "rate limit", "limit reached", "quota", "429", "too many requests"]) {
        Fault::again("limit", format!("исчерпан лимит {name}"))
    } else if has(&["model"]) && has(&["not supported", "not found", "does not exist", "invalid model"]) {
        Fault::fatal("model", format!("{name} не знает выбранную модель"))
    } else if has(&["connect", "network", "dns", "timed out", "timeout", "offline", "unreachable"]) {
        Fault::again("offline", format!("{name} не достучался до сервиса"))
    } else {
        Fault::again("program", format!("{name} завершился с ошибкой"))
    }
}

fn codex(prompt: &str, p: &Provider) -> Res<String> {
    let mut command = Command::new(program("codex")?);
    // настройки и правила пользователя не нужны: из-за них запускались бы лишние инструменты
    command.args(["exec", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--skip-git-repo-check"]);
    command.args(["--sandbox", "read-only", "--color", "never", "-c"]);
    command.arg(format!("model_reasoning_effort={}", p.effort.as_deref().unwrap_or(CODEX_EFFORT)));
    if let Some(model) = &p.model {
        command.args(["--model", model]);
    }
    run_program(command, prompt, "codex", true, p.limit())
}

fn claude(prompt: &str, p: &Provider) -> Res<String> {
    let mut command = Command::new(program("claude")?);
    command.args(["--print", "--safe-mode", "--tools", "", "--no-session-persistence", "--output-format", "text"]);
    command.args(["--model", p.model.as_deref().unwrap_or(CLAUDE)]);
    if let Some(effort) = &p.effort {
        command.args(["--effort", effort]);
    }
    run_program(command, prompt, "claude", false, p.limit())
}

/// Ключ сервиса. Серверу на этом же ПК он обычно не нужен.
pub fn secret(via: &str, url: &str) -> Res<String> {
    let host = url.split("://").nth(1).unwrap_or("").split(['/', ':']).next().unwrap_or("");
    match secrets::read(via) {
        Some(key) => Ok(key),
        None if ["127.0.0.1", "localhost"].contains(&host) => Ok("none".into()),
        None => Err(Fault::fatal("no-key", format!("нет ключа {via}, его спросит команда reco-worker key {via}"))),
    }
}

fn cut() -> Fault {
    Fault::again("cut", "ответ не поместился в предел длины")
}

/// Сервис, который понимает запросы OpenAI.
fn compatible(prompt: &str, p: &Provider, url: &str, model: Option<&str>) -> Res<String> {
    let model = p.model.as_deref().or(model).ok_or_else(|| Fault::fatal("model", "не выбрана модель для итогов"))?;
    let url = format!("{}/chat/completions", p.base(url));
    let key = format!("Bearer {}", secret(&p.via, &url)?);
    let mut body = json!({ "model": model, "messages": [{ "role": "user", "content": prompt }] });
    if let Some(effort) = &p.effort {
        body["reasoning_effort"] = json!(effort);
    }
    let answer = net::post(&net::agent(p.limit()), &url, &[("authorization", &key)], &body)?;
    let choice = &answer["choices"][0];
    if choice["finish_reason"] == "length" {
        return Err(cut());
    }
    choice["message"]["content"].as_str().map(str::to_owned).ok_or_else(|| Fault::again("answer", "пустой ответ"))
}

/// Официальная библиотека для Rust тянет асинхронную среду, а запрос здесь один и тем же способом,
/// что и к остальным сервисам.
fn anthropic(prompt: &str, p: &Provider) -> Res<String> {
    let url = format!("{}/v1/messages", p.base(ANTHROPIC_URL));
    let key = secret(&p.via, &url)?;
    let headers = [("x-api-key", key.as_str()), ("anthropic-version", ANTHROPIC_VERSION)];
    let mut body = json!({
        "model": p.model.as_deref().unwrap_or(ANTHROPIC), "max_tokens": if p.deep() { DEEP_ANSWER } else { ANSWER },
        "messages": [{ "role": "user", "content": prompt }],
    });
    if let Some(effort) = &p.effort {
        body["output_config"] = json!({ "effort": effort });
    }
    let answer = net::post(&net::agent(p.limit()), &url, &headers, &body)?;
    match answer["stop_reason"].as_str() {
        Some("max_tokens") => return Err(cut()),
        Some("refusal") => return Err(Fault::fatal("refused", "модель отказалась готовить итоги этой встречи")),
        _ => {}
    }
    let blocks = answer["content"].as_array().into_iter().flatten();
    let text: String = blocks.filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
    if text.is_empty() { Err(Fault::again("answer", "пустой ответ")) } else { Ok(text) }
}

fn ollama(prompt: &str, p: &Provider) -> Res<String> {
    let url = p.base(OLLAMA_URL);
    // русский текст — около трёх знаков на часть слова. Лишнего не просим: память растёт с этим числом
    let need = prompt.chars().count() / 3 + 4_000;
    let room = need.next_multiple_of(4_096).max(8_192);
    if room > 131_072 {
        return Err(Fault::fatal("long", "встреча слишком длинная для модели на этом ПК"));
    }
    let think = match p.effort.as_deref() {
        None | Some("none") => json!(false),
        Some("on") => json!(true),
        Some(level) => json!(level),
    };
    let body = json!({
        "model": p.model.as_deref().unwrap_or(OLLAMA), "stream": false, "think": think,
        "options": { "num_ctx": room }, "messages": [{ "role": "user", "content": prompt }],
    });
    let answer = net::post(&net::agent(p.limit()), &format!("{url}/api/chat"), &[], &body)?;
    if answer["done_reason"] == "length" {
        return Err(cut());
    }
    answer["message"]["content"].as_str().map(str::to_owned).ok_or_else(|| Fault::again("answer", "пустой ответ"))
}

fn read_json(path: &Path) -> Res<Value> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| Fault::fatal("folder", format!("{}: {e}", path.file_name().unwrap_or_default().display())))
}

/// Просит итоги у основного, а после его отказа — у запасного.
fn answer(job: &Value, prompt: &str, accept: fn(&str) -> Result<String, String>) -> Res<(String, String)> {
    let list: Vec<Provider> = [&job["summary"], &job["backup"]].into_iter().filter_map(Provider::from).collect();
    let mut last = Fault::fatal("job", "не выбрано, кто готовит итоги");
    for (n, provider) in list.iter().enumerate() {
        // со второго раза модель обычно соблюдает строение ответа
        for attempt in 1..=2 {
            let started = Instant::now();
            let result = provider.ask(prompt).and_then(|text| {
                accept(&text).map_err(|e| Fault::again("answer", format!("ответ не того строения: {e}")))
            });
            let failed = result.as_ref().err().map(|f| json!({ "kind": f.kind, "text": f.text }));
            let data = json!({ "via": provider.via, "model": provider.model, "effort": provider.effort, "backup": n > 0, "attempt": attempt,
                "prompt_chars": prompt.chars().count(), "ms": started.elapsed().as_millis() as u64, "failed": failed });
            if failed.is_some() {
                journal::warn("summary.asked", data)
            } else {
                journal::info("summary.asked", data)
            }
            match result {
                Ok(text) => return Ok((text, provider.via.clone())),
                Err(f) => {
                    let again = f.kind == "answer";
                    last = f;
                    if !again {
                        break;
                    }
                }
            }
        }
    }
    Err(last)
}

pub fn run(folder: &Path, job: &Value) -> Res<Value> {
    let transcript = read_json(&folder.join("transcript.json"))?;
    let meta = read_json(&folder.join("meta.json")).unwrap_or_default();
    let segments = talk::read(&transcript).ok_or_else(|| Fault::fatal("folder", "transcript.json не читается"))?;
    if segments.is_empty() {
        return Err(Fault::fatal("empty", "во встрече нет ни одного слова"));
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let mut names = Names::read(&read_json(&folder.join("speakers.json")).unwrap_or_default());
    names.me = names.me.or_else(|| text(&job["me"]));
    let people = meta["calendar"]["attendees"].as_array().into_iter().flatten();
    let about = About {
        people: people.filter_map(|p| text(p).or_else(|| text(&p["name"]))).collect(),
        started: text(&meta["started"]).unwrap_or_default(),
        minutes: meta["duration_seconds"].as_u64().unwrap_or(0) / 60,
        me: names.me().to_owned(),
    };
    let old = fs::read_to_string(folder.join("summary.md")).ok();
    let template = text(&job["template"]).unwrap_or_else(|| TEMPLATE.into());
    let prompt = prompt(&about, &template, &talk::lines(&segments, &names, false));
    let (summary, via) = answer(job, &prompt, tidy)?;
    // модель думает минуту и дольше, за это время человек успевает подписать голоса
    let now = Names::read(&read_json(&folder.join("speakers.json")).unwrap_or_default());
    // а в прежних итогах успевает что-то исправить: новые напишет сервис, а исправленное рукой не вернёт никто
    let edited = fs::read_to_string(folder.join("summary.md")).ok().filter(|t| !t.trim().is_empty());
    if let (Some(old), Some(edited)) = (&old, edited)
        && edited != *old
        && edited != library::renamed(old, &segments, &names, &now)
    {
        return Ok(json!({ "via": via, "kept": true }));
    }
    let ready = library::renamed(&summary, &segments, &names, &now);
    save(folder, "summary.md", &ready)?;
    Ok(json!({ "via": via, "chars": ready.chars().count(), "renamed": ready != summary }))
}

/// Короткий настоящий запрос: проверяет вход, ключ и модель.
pub fn check(job: &Value) -> Res<Value> {
    let accept = |text: &str| if text.trim().is_empty() { Err("пусто".to_owned()) } else { Ok(text.to_owned()) };
    let (_, via) = answer(job, "Ответь одним словом: готово.", accept)?;
    Ok(json!({ "via": via }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn причины_отказа_понятны() {
        let kind = |text| explain("codex", text).kind;
        assert_eq!(kind("Error: Not logged in. Please run codex login"), "login");
        assert_eq!(kind("You've hit your usage limit. Try again at 18:00"), "limit");
        assert_eq!(kind("error sending request: failed to connect"), "offline");
        assert_eq!(kind("что-то ещё"), "program");
        assert!(!explain("codex", "usage limit").text.contains("usage"));
    }

    #[test]
    fn без_выбора_итоги_не_просим() {
        assert_eq!(answer(&json!({}), "", tidy).unwrap_err().kind, "job");
        assert_eq!(answer(&json!({"summary": {"via": "почта"}}), "", tidy).unwrap_err().kind, "job");
    }
}
