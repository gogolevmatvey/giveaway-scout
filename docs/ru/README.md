# Giveaway Scout

[English](../../README.md) · **Русский**

Giveaway Scout отслеживает раздачи игр и розыгрыши. Приложение работает в графическом окне с системными уведомлениями или в консоли. Оба режима используют общее ядро, настройки и историю.

[Скачать для Windows](https://github.com/gogolevmatvey/giveaway-scout/releases/latest)

![Главное окно Giveaway Scout: источники и история уведомлений](../images/giveaway-scout-ru.png)

## Поддерживаемые площадки

- Steam
- Epic Games Store
- GOG

## Источники раздач

- SteamDB
- FreeSteamKeys
- GamerPower
- Givee Club
- Games for Farm
- Zeros
- Fanatical (только в Windows)
- Epic Games Store

## Возможности

- Уведомления о новых раздачах игр и розыгрышах с переходом на страницу раздачи.
- История раздач.
- Выбор источников и настройка их порядка.
- Выбор уведомлений для Steam, Epic Games и GOG.
- Консольные команды для мониторинга, чтения истории, настройки и обновления приложения.
- Русский и английский интерфейс.
- Трей, автозапуск и запуск свёрнутым.

## Установка в Windows

Основная сборка — Windows x64. Скачайте установщик `*-setup.exe` из [последнего релиза](https://github.com/gogolevmatvey/giveaway-scout/releases/latest). Установщик позволяет выбрать графическое приложение, консольную версию или оба компонента.

## Запуск CLI

Если при установке вы выбрали консольный компонент, откройте новое окно PowerShell. Если графическое приложение запущено, завершите его через меню в трее.

```powershell
# Проверить источники один раз
giveaway-scout-cli check

# Запустить постоянный мониторинг. Для остановки нажмите Ctrl+C
giveaway-scout-cli watch
```

Полный список команд доступен через `giveaway-scout-cli --help`.

## Статистика использования

Приложение автоматически отправляет статистику использования, чтобы оценивать количество активных пользователей. Передаются только случайный идентификатор установки и версия приложения.

## Разработка в Windows

Требуются Node.js 26.15.1 LTS, pnpm 12.30.1, Rust 1.100.1, Visual Studio Build Tools с C++ и Windows SDK, а также Microsoft Edge WebView2 Runtime. Версия компилятора закреплена в `rust-toolchain.toml`. Минимальная версия Rust в Cargo-манифестах — 1.99.1.

Из корня проекта:

```powershell
cd src\GiveawayScout.Desktop
pnpm install --frozen-lockfile
pnpm tauri dev
```

Интерфейс обновляется при сохранении файлов; Rust-часть пересобирается автоматически. Dev- и Release-профили данных разделены.

## Проверки и сборка

Из каталога `src/GiveawayScout.Desktop`:

```powershell
pnpm test
pnpm build
pnpm test:ui:browser
pnpm test:ui:native
```

Для стенда нативных UI-тестов и проверки установщика требуется .NET SDK 10.0.405 LTS. Нативные UI-тесты используют отдельный профиль и контролируемые данные. Настоящие системные уведомления, автозапуск и установку обновлений проверяют отдельно.

Проверки Rust-ядра и инструментов выпуска:

```powershell
cd src-tauri
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Внутренняя Windows x64-сборка из корня проекта:

```powershell
.\scripts\build-windows.ps1 -BuildLabel next
```

EXE графического и консольного приложений появятся в `src/GiveawayScout.Desktop/src-tauri/target-windows-x64-next/release/`. Установщик `*-setup.exe` появится в подкаталоге `bundle/nsis/`. Обычная внутренняя сборка не подключает канал обновлений.

CLI также можно собрать отдельно из исходников без frontend и Tauri:

```powershell
cd src\GiveawayScout.Desktop\src-tauri
cargo build -p giveaway-scout-cli --release --locked
```

## Лицензия

[MIT](../../LICENSE).
