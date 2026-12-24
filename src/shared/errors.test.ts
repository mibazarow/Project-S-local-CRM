import { describe, expect, it } from "vitest";
import { DATABASE_BUSY_MESSAGE, toMessage } from "./errors";

describe("toMessage", () => {
  it("unwraps a non-empty message field, keeps strings, falls back", () => {
    expect(toMessage({ message: "oops" })).toBe("oops");
    expect(toMessage({ message: "" })).toBe("Неизвестная ошибка");
    expect(toMessage("plain")).toBe("plain");
    expect(toMessage(null)).toBe("Неизвестная ошибка");
    expect(toMessage(42)).toBe("Неизвестная ошибка");
  });

  it("explains a busy database instead of exposing SQLite", () => {
    for (const error of [
      "database is locked",
      "database error: database table is locked",
      "SQLITE_BUSY",
      "sqlite_locked",
    ]) {
      expect(toMessage(error)).toBe(DATABASE_BUSY_MESSAGE);
      expect(toMessage(error)).toContain("индексац");
      expect(toMessage(error)).not.toContain("database is locked");
    }
  });

  it("translates common local failures into an actionable message", () => {
    expect(toMessage("permission denied")).toContain("Нет доступа");
    expect(toMessage("no such file or directory")).toContain("не найдены");
    expect(toMessage("path escapes the project root")).toContain("вне разрешённой папки");
    expect(toMessage("io error: disk failure")).toContain("файловую операцию");
    expect(toMessage("invalid input: bad value")).toContain("Проверьте введённые данные");
    expect(toMessage("invalid_config: bad value")).toContain("Настройки приложения");
    expect(toMessage("model not found: gpt-x")).toContain("Модель не найдена");
    expect(toMessage("task not found")).toContain("Запрошенный элемент");
  });
});
