# Разработка Window Island

## Сборка

Нужны Windows 11 x64, Rust MSVC и Visual Studio Build Tools с рабочей нагрузкой C++. Для установщика также нужен Inno Setup 6.

```powershell
.\build.ps1
cargo test --release --locked --bin window-island
.\packaging\build-installer.ps1
```

`build.ps1` закрывает текущую установленную копию, обновляет `%LOCALAPPDATA%\WindowIsland\window-island.exe` и создаёт ярлык `Window Island.lnk`. Установщик и контрольная сумма создаются в `packaging\artifacts`. Для публичной сборки применяется отдельный каталог Cargo.

Публичный установщик поставляется без разработческого пакета идентификации. Локальная сборка сохраняет идентификатор, если пакет уже зарегистрирован. Тестовый сертификат предназначен только для разработки.

[Правила дизайна и анимаций](../DESIGN.md)

## Диагностика

| Журнал | Где искать |
| --- | --- |
| Выход приложения и сбои | `%LOCALAPPDATA%\WindowIsland\logs\island-exit.log` |
| Подключение Spotify | `%LOCALAPPDATA%\WindowIsland\logs\spotify.log` |

Для отчёта об ошибке укажи версию Windows и Window Island, режим рендера и шаги воспроизведения. [Открыть GitHub Issues](https://github.com/Mintflavored/window-island/issues)

## Замеры

- `.\benchmark.ps1` проверяет свёрнутый островок, раскрытие и настройки на отдельной копии и записывает JSON в `benchmark-results`. Длительность этапа задаёт `-PhaseSeconds`. Замер не включает снимки экрана.
- Для замера кэшей и памяти задай `WINDOW_ISLAND_MEMORY_PROBE` как `control`, `gpu`, `all`, `limit` или `raster` и запусти `cargo test --release --bin window-island measure_memory_and_reopen -- --ignored --nocapture`. Измеряется время рисования и передачи кадра Windows.
