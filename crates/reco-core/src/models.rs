//! Каталог моделей. Файлы закреплены на версию и сверяются по контрольной сумме.

use std::path::{Path, PathBuf};

pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// Хранилище на Hugging Face и версия в нём.
    repo: &'static str,
    revision: &'static str,
    file: &'static str,
    pub bytes: u64,
    /// Сумма того, что скачивается.
    pub sha256: &'static str,
    /// Веса авторов, из которых файл собирает сам Reco. `None` — скачивается готовый.
    raw: Option<Raw>,
}

struct Raw {
    file: &'static str,
    bytes: u64,
}

impl Model {
    pub fn url(&self) -> String {
        let file = self.raw.as_ref().map_or(self.file, |r| r.file);
        format!("https://huggingface.co/{}/resolve/{}/{file}", self.repo, self.revision)
    }

    /// Сколько скачивать.
    pub fn load(&self) -> u64 {
        self.raw.as_ref().map_or(self.bytes, |r| r.bytes)
    }

    /// Куда скачивать. У готовой модели это её место, у весов авторов — файл рядом.
    pub fn loaded(&self, dir: &Path) -> PathBuf {
        dir.join(self.raw.as_ref().map_or(self.file, |r| r.file))
    }

    /// Скачанное ещё нужно перевести в формат движка.
    pub fn is_raw(&self) -> bool {
        self.raw.is_some()
    }

    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(self.file)
    }

    /// Скачан целиком. Сумму сверяет само скачивание: до проверки у файла другое имя.
    pub fn is_ready(&self, dir: &Path) -> bool {
        self.path(dir).metadata().is_ok_and(|m| m.len() == self.bytes)
    }
}

/// Модели, которые превращают речь в текст. Первая — по умолчанию.
pub static TEXT: [Model; 2] = [
    Model {
        id: "gigaam-v4",
        name: "GigaAM v4",
        about: "Русский вперемешку с английским, час речи за 2–3 минуты",
        repo: "handy-computer/gigaam-v4-e2e-rnnt-gguf",
        revision: "442d9ac7b0e71f6db48ad8021600a51bf48509c8",
        file: "gigaam-v4-e2e-rnnt-Q8_0.gguf",
        bytes: 255_076_352,
        sha256: "debd6179b9948beba5c60c0944285e577f732610dd50dee1233884e4b46e3e29",
        raw: None,
    },
    Model {
        id: "gigaam-multilingual-v2",
        name: "GigaAM Multilingual v2",
        about: "Чуть точнее, но втрое медленнее и занимает 1 ГБ памяти",
        repo: "handy-computer/gigaam-multilingual-v2-e2e-rnnt-gguf",
        revision: "900498822f139362454a97a487a9e9778ca57b01",
        file: "gigaam-multilingual-v2-e2e-rnnt-Q8_0.gguf",
        bytes: 827_548_800,
        sha256: "7918692c4479aef98a73df426df7d0487919676880f5ce667d8c484413cfaf03",
        raw: None,
    },
];

/// Находит, где на дорожке речь.
pub static SPEECH: Model = Model {
    id: "silero-vad",
    name: "Silero VAD",
    about: "Находит речь среди тишины",
    repo: "handy-computer/silero-vad-v6.2-gguf",
    revision: "a9b2d61c20ae4ddf3644edb34969e8185a485448",
    file: "silero-vad-v6.2-F32.gguf",
    bytes: 1_241_056,
    sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
    raw: None,
};

/// Различает голоса собеседников.
pub static VOICES: Model = Model {
    id: "nemotron-diarization",
    name: "Nemotron 3 Diarization",
    about: "Различает до восьми голосов",
    repo: "handy-computer/Nemotron-3-Diarization-gguf",
    revision: "dfb4385f5adcd8a108821404b787dbf3835b4590",
    file: "Nemotron-3-Diarization-Q8_0.gguf",
    bytes: 108_664_384,
    sha256: "8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028",
    raw: None,
};

/// Снимает отпечаток голоса: по нему человек узнаётся в других встречах.
pub static PEOPLE: Model = Model {
    id: "ecapa-voxceleb",
    name: "ECAPA-TDNN",
    about: "Узнаёт знакомые голоса",
    repo: "speechbrain/spkrec-ecapa-voxceleb",
    revision: "0f99f2d0ebe89ac095bcc5903c4dd8f72b367286",
    file: "ecapa-voxceleb-F16.gguf",
    bytes: 44_927_264,
    sha256: "0575cb64845e6b9a10db9bcb74d5ac32b326b8dc90352671d345e2ee3d0126a2",
    raw: Some(Raw { file: "embedding_model.ckpt", bytes: 83_316_686 }),
};

/// Все модели каталога.
pub fn all() -> impl Iterator<Item = &'static Model> {
    TEXT.iter().chain([&SPEECH, &VOICES, &PEOPLE])
}

/// Модель живого текста: только она умеет слушать на ходу.
pub static LIVE: &Model = &TEXT[0];

/// Чего не хватает для живого текста.
pub fn missing_live(dir: &Path) -> Vec<&'static Model> {
    [&SPEECH, LIVE].into_iter().filter(|m| !m.is_ready(dir)).collect()
}

/// Модель текста по имени из настроек. Незнакомое имя — модель по умолчанию.
pub fn text(id: &str) -> &'static Model {
    TEXT.iter().find(|m| m.id == id).unwrap_or(&TEXT[0])
}

/// Всё, что нужно для расшифровки.
pub fn needed(text_id: &str, voices: bool) -> Vec<&'static Model> {
    let mut list = vec![&SPEECH, text(text_id)];
    if voices {
        list.push(&VOICES);
    }
    list
}

/// Чего не хватает в папке моделей.
pub fn missing(dir: &Path, text_id: &str, voices: bool) -> Vec<&'static Model> {
    needed(text_id, voices).into_iter().filter(|m| !m.is_ready(dir)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn каталог_и_чего_не_хватает() {
        assert_eq!(text("такой нет").id, "gigaam-v4");
        assert_eq!(text("gigaam-multilingual-v2").bytes, 827_548_800);
        let dir = std::env::temp_dir().join("reco-models-нет-такой-папки");
        assert_eq!(missing(&dir, "gigaam-v4", false).len(), 2);
        assert_eq!(missing(&dir, "gigaam-v4", true).iter().map(|m| m.bytes).sum::<u64>(), 364_981_792);
        assert!(all().all(|m| m.sha256.len() == 64 && m.url().starts_with("https://")));
        assert!(PEOPLE.url().ends_with("/embedding_model.ckpt") && PEOPLE.load() > PEOPLE.bytes);
        assert!(!needed("gigaam-v4", true).iter().any(|m| m.is_raw()), "без отпечатков расшифровка идёт");
    }
}
