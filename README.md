# Duplicate Finder

Приложение для Windows на Rust. Рекурсивно ищет копии и похожие изображения в папке. Поддерживает JPG, PNG, BMP, GIF, TIFF и WebP.

- **Точные копии** — сравнение содержимого файлов байт в байт.
- **Похожие фото** — поиск по dHash с настраиваемым порогом.
- В группах можно посмотреть превью и свойства, открыть оригинал в системном просмотрщике и отправить выбранные файлы в корзину Windows. Есть поддержка существующих папок `duplicates_group_*`.

## Сборка

Установите Rust stable для Windows (MSVC) и Visual Studio Build Tools с компонентами C++. Из корня репозитория выполните:

```powershell
cargo build --locked --release
.\target\release\duplicate-finder.exe
```

Готовый EXE запускается самостоятельно. Для запуска Rust и Python не нужны.

## Проверки

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

GitHub Actions запускает эти проверки и собирает EXE на Windows. Тесты включают сравнение с эталонными хешами и группами. Подробнее о совместимости см. [документ о хешировании](docs/image-compatibility.md).
