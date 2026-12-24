export const DATABASE_BUSY_MESSAGE =
  "Сейчас приложение занято базой данных, обычно индексацией файлов после запуска. Чат временно недоступен, пока другая операция не завершит запись. Ваши данные не повреждены — повторите запрос через минуту.";

const FILE_ERROR_MESSAGE =
  "Не удалось выполнить файловую операцию. Проверьте, что файл существует и доступен для чтения или записи.";
const DATABASE_ERROR_MESSAGE =
  "Не удалось прочитать или сохранить данные приложения. Попробуйте ещё раз; если ошибка повторяется, пришлите лог.";
const INVALID_ERROR_MESSAGE = "Проверьте введённые данные и повторите действие.";
const INVALID_CONFIG_ERROR_MESSAGE =
  "Настройки приложения неполны или повреждены. Проверьте их в настройках Project-S.";
const PROVIDER_ERROR_MESSAGE =
  "Не удалось получить ответ AI-провайдера. Проверьте баланс, API-ключ и доступность сервиса.";

// The backend rejects with { code, message }; normalize it for every screen.
export function toMessage(e: unknown): string {
  let message = "Неизвестная ошибка";
  if (e && typeof e === "object" && "message" in e) {
    const m = (e as { message?: unknown }).message;
    if (typeof m === "string" && m) message = m;
  } else if (typeof e === "string" && e) {
    message = e;
  }

  const text = message.toLowerCase();
  if (
    text.includes("database is locked") ||
    text.includes("database table is locked") ||
    text.includes("database is busy") ||
    text.includes("sqlite_busy") ||
    text.includes("sqlite_locked")
  ) {
    return DATABASE_BUSY_MESSAGE;
  }
  if (text.includes("path escapes") || text.includes("outside allowed")) {
    return "Этот путь находится вне разрешённой папки проекта. Выберите файл внутри проекта.";
  }
  if (text.includes("working directory is not configured")) {
    return "Рабочая папка не выбрана. Выберите её в настройках Project-S.";
  }
  if (text.includes("permission denied") || text.includes("access denied")) {
    return "Нет доступа к этому файлу или папке. Проверьте права доступа и повторите действие.";
  }
  if (text.startsWith("http error:") || text.startsWith("connection error:")) {
    return PROVIDER_ERROR_MESSAGE;
  }
  if (text.includes("model not found") || text.includes("модель не найдена")) {
    return "Модель не найдена. Выберите другую модель в настройках Project-S.";
  }
  if (
    text.includes("no such file") ||
    text.includes("file not found") ||
    text.includes("folder not found") ||
    text.includes("directory not found") ||
    (text.includes("path") && text.includes("not found"))
  ) {
    return "Файл или папка не найдены. Обновите список и повторите действие.";
  }
  if (text.includes("not found")) {
    return "Запрошенный элемент не найден. Обновите список и повторите действие.";
  }
  if (
    (text.startsWith("invalid input:") || text.startsWith("invalid_config:")) &&
    text.includes("already exists")
  ) {
    return "Такой элемент уже существует. Выберите другое название.";
  }
  if (
    (text.startsWith("invalid input:") || text.startsWith("invalid_config:")) &&
    text.includes("empty")
  ) {
    return "Заполните обязательные поля и повторите действие.";
  }
  if (text.startsWith("io error:") || text.startsWith("os error")) return FILE_ERROR_MESSAGE;
  if (text.startsWith("database error:") || text.includes("sqlite")) return DATABASE_ERROR_MESSAGE;
  if (text.startsWith("json error:")) {
    return "Не удалось прочитать данные или ответ AI-провайдера. Повторите действие; если ошибка повторяется, пришлите лог.";
  }
  if (text.startsWith("invalid_config:")) return INVALID_CONFIG_ERROR_MESSAGE;
  if (text.startsWith("invalid input:")) return INVALID_ERROR_MESSAGE;
  return message;
}
