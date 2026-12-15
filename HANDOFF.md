# HANDOFF — 15.12.2026

## Сделано
- Исправлены критические ошибки из аудита mess.md.
- Исправлены сетка, отмена результатов, призовые и джекпот.
- Добавлена миграция БД v11 и сохранение истории карт.
- Реализован параллельный опрос нескольких лобби.
- Исправлены переподключение, дублирование событий и очередь эфира.
- Исправлена ошибка HTTP 502 страницы зрителя в релизе.
- Исправлена упаковка WebView2Loader.dll в NSIS.

## Основные изменённые файлы
- src-tauri/src/db/, air/, commands/, osu/, prize/
- src-tauri/src/db/tests/regression.rs
- src-tauri/src/db/migrations/011_history_and_settlements.sql
- src-tauri/Cargo.toml, tauri.conf.json, windows/
- src/lib/air/, ipc.ts, types.ts, matchKeys.ts
- src/screens/tournaments/, src/screens/air/, src/App.tsx
- .github/workflows/build.yml

## Проверено
- Rust до последних изменений — 259/259.
- Регрессионные тесты — 51/51.
- Тесты интерфейса эфира — 47/47.
- TypeScript и сборка фронтенда прошли.
- Установщик, параллельные лобби, пауза, переподключение,
  тайбрейк и фонд 10 001 ₽ проверены на тестовом стенде.

## Что делать дальше
1. Исправить WebSocket 1006 при закрытии соединения зрителя
   в src-tauri/src/air/server.rs.
2. Проверить закрытие приложения во время эфира.
3. Повторить pnpm lint, pnpm test, pnpm build.
4. Запустить cargo test --locked --manifest-path
   src-tauri/Cargo.toml -- --include-ignored.
5. Повторить Rust-тесты с --features tauri/custom-protocol.
6. Собрать production NSIS и portable с DLL.
7. Проверить реальные лобби osu! и OBS.

ВАЖНО: текущий target/release содержит тестовую сборку
Labs 1215 с имитацией API. Не распространять!
