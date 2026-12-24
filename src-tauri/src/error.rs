use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

pub type Result<T> = std::result::Result<T, AppError>;

#[derive(Debug)]
pub enum AppError {
    Io(String),
    Db(String),
    DatabaseBusy(String),
    Json(String),
    Invalid(String),
    InvalidConfig(String),
    Http(String),
    // Streaming inactivity watchdog fired: the provider sent no bytes/events
    // for the whole timeout. Distinct code so the UI can offer «Повторить».
    LlmTimeout(String),
    NotConfigured,
}

impl AppError {
    // Stable machine code for the frontend (same string the Serialize impl
    // emits as `code`).
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Io(_) => "io",
            AppError::Db(_) | AppError::DatabaseBusy(_) => "db",
            AppError::Json(_) => "json",
            AppError::Invalid(_) => "invalid",
            AppError::InvalidConfig(_) => "invalid-config",
            AppError::Http(_) => "http",
            AppError::LlmTimeout(_) => "llm-timeout",
            AppError::NotConfigured => "not-configured",
        }
    }

    pub fn user_message(&self) -> String {
        const DATABASE_BUSY: &str = "Сейчас приложение занято базой данных, обычно индексацией файлов после запуска. Чат временно недоступен, пока другая операция не завершит запись. Ваши данные не повреждены — повторите запрос через минуту.";
        const DB_ERROR: &str = "Не удалось прочитать или сохранить данные приложения. Попробуйте ещё раз; если ошибка повторяется, пришлите лог.";
        const IO_ERROR: &str = "Не удалось выполнить файловую операцию. Проверьте, что файл существует и доступен для чтения или записи.";
        const INVALID: &str = "Проверьте введённые данные и повторите действие.";
        const INVALID_CONFIG: &str =
            "Настройки приложения неполны или повреждены. Проверьте их в настройках Project-S.";
        const JSON_ERROR: &str = "Не удалось прочитать данные или ответ AI-провайдера. Повторите действие; если ошибка повторяется, пришлите лог.";
        const HTTP_ERROR: &str = "Не удалось получить ответ AI-провайдера. Проверьте баланс, API-ключ и доступность сервиса.";

        match self {
            AppError::DatabaseBusy(_) => DATABASE_BUSY.into(),
            AppError::Db(message) => {
                if is_database_busy(message) {
                    DATABASE_BUSY.into()
                } else {
                    DB_ERROR.into()
                }
            }
            AppError::Io(message) => {
                let text = message.to_lowercase();
                if text.contains("permission denied") || text.contains("access denied") {
                    "Нет доступа к этому файлу или папке. Проверьте права доступа и повторите действие.".into()
                } else if text.contains("no such file") || text.contains("not found") {
                    "Файл или папка не найдены. Обновите список и повторите действие.".into()
                } else if has_cyrillic(message) {
                    message.clone()
                } else {
                    IO_ERROR.into()
                }
            }
            AppError::Json(message) => {
                if has_cyrillic(message) {
                    message.clone()
                } else {
                    JSON_ERROR.into()
                }
            }
            AppError::Invalid(message) => {
                let text = message.to_lowercase();
                if text.contains("path escapes") || text.contains("outside allowed") {
                    "Этот путь находится вне разрешённой папки проекта. Выберите файл внутри проекта.".into()
                } else if text.contains("model not found") {
                    "Модель не найдена. Выберите другую модель в настройках Project-S.".into()
                } else if text.contains("not found") {
                    "Запрошенный элемент не найден. Обновите список и повторите действие.".into()
                } else if text.contains("already exists") {
                    "Такой элемент уже существует. Выберите другое название.".into()
                } else if text.contains("empty") {
                    "Заполните обязательные поля и повторите действие.".into()
                } else if has_cyrillic(message) {
                    message.clone()
                } else {
                    INVALID.into()
                }
            }
            AppError::InvalidConfig(message) => {
                if has_cyrillic(message) {
                    message.clone()
                } else {
                    INVALID_CONFIG.into()
                }
            }
            AppError::Http(message) => http_user_message(message).unwrap_or_else(|| {
                if has_cyrillic(message) {
                    message.clone()
                } else {
                    HTTP_ERROR.into()
                }
            }),
            AppError::LlmTimeout(message) => message.clone(),
            AppError::NotConfigured => {
                "Рабочая папка не выбрана. Выберите её в настройках Project-S.".into()
            }
        }
    }
}

fn is_database_busy(message: &str) -> bool {
    let text = message.to_lowercase();
    text.contains("database is locked")
        || text.contains("database table is locked")
        || text.contains("database is busy")
        || text.contains("sqlite_busy")
        || text.contains("sqlite_locked")
}

fn has_cyrillic(message: &str) -> bool {
    message.chars().any(|c| matches!(c as u32, 0x0400..=0x04ff))
}

fn http_user_message(message: &str) -> Option<String> {
    let text = message.to_lowercase();
    if text.contains("connection error")
        || text.contains("network")
        || text.contains("dns")
        || text.contains("tls")
    {
        return Some(
            "Не удалось связаться с AI-провайдером. Проверьте интернет и адрес API.".into(),
        );
    }
    let start = text.find("http ")? + 5;
    let status: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let status: u16 = status.parse().ok()?;
    let message = match status {
        401 | 403 => "AI-провайдер отклонил доступ. Проверьте API-ключ и права доступа.".into(),
        429 => "Слишком много запросов к AI-провайдеру. Подождите немного и повторите.".into(),
        400..=499 => format!(
            "AI-провайдер отклонил запрос (HTTP {status}). Проверьте настройки модели и повторите действие."
        ),
        500..=599 => format!(
            "AI-провайдер временно недоступен (HTTP {status}). Попробуйте ещё раз позже."
        ),
        _ => return None,
    };
    Some(message)
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::Io(m) => write!(f, "io error: {m}"),
            AppError::Db(m) | AppError::DatabaseBusy(m) => write!(f, "database error: {m}"),
            AppError::Json(m) => write!(f, "json error: {m}"),
            AppError::Invalid(m) => write!(f, "invalid input: {m}"),
            AppError::InvalidConfig(m) => write!(f, "invalid_config: {m}"),
            AppError::Http(m) => write!(f, "http error: {m}"),
            // The message is already a full user-readable sentence.
            AppError::LlmTimeout(m) => write!(f, "{m}"),
            AppError::NotConfigured => write!(f, "working directory is not configured"),
        }
    }
}

impl std::error::Error for AppError {}

// Serialized for the frontend as { code, message }.
impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let message = self.user_message();
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("code", self.code())?;
        map.serialize_entry("message", &message)?;
        map.end()
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Io(e.to_string())
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        if matches!(
            e.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy) | Some(rusqlite::ErrorCode::DatabaseLocked)
        ) {
            AppError::DatabaseBusy(e.to_string())
        } else {
            AppError::Db(e.to_string())
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::Json(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_lock_has_a_readable_message_and_keeps_technical_details_in_display() {
        let error = AppError::from(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(5),
            Some("database is locked".into()),
        ));
        assert!(matches!(&error, AppError::DatabaseBusy(_)));
        assert_eq!(error.code(), "db");
        let message = error.user_message();
        assert!(message.contains("индексац"), "{message}");
        assert!(!message.contains("database is locked"), "{message}");
        assert!(error.to_string().contains("database is locked"));
        let json = serde_json::to_value(&error).unwrap();
        assert_eq!(json["code"], "db");
        assert_eq!(json["message"].as_str(), Some(message.as_str()));
    }

    #[test]
    fn common_errors_have_human_readable_messages() {
        for error in [
            AppError::Io("disk failure".into()),
            AppError::Db("constraint failed".into()),
            AppError::Json("bad json".into()),
            AppError::Invalid("bad value".into()),
            AppError::InvalidConfig("bad config".into()),
            AppError::Http("connection error: dns failure".into()),
            AppError::NotConfigured,
        ] {
            let message = error.user_message();
            assert!(!message.is_empty(), "{error}");
            assert!(!message.contains("error:"), "{message}");
        }
        assert!(AppError::Http("HTTP 500: upstream down".into())
            .user_message()
            .contains("500"));
        assert!(AppError::NotConfigured
            .user_message()
            .contains("Рабочая папка"));
    }
}
