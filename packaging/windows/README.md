# Windows 10 и 11 x64

Откройте `music-rust.exe`. При установленном Microsoft Visual C++ Redistributable x64 достаточно одного EXE. В переносимой сборке нужные библиотеки уже лежат рядом с ним.

Для сборки нужны Rust stable (MSVC, не ниже 1.92), Visual Studio Build Tools с компонентом **Desktop development with C++** и Windows SDK. Запустите в корне проекта:

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
cargo test --release --locked --target x86_64-pc-windows-msvc
```

Готовый файл находится в `target\x86_64-pc-windows-msvc\release\music-rust.exe`. Можно указать путь к компилятору ресурсов в переменной `RC`.

На Windows быстрые действия открываются по **Ctrl+K**. При проблемах с драйвером можно запустить `music-rust.exe --software-rendering`.

Фон «Моей волны» использует DirectX 12 и синхронизацию с частотой дисплея. Если аппаратный DirectX 12 недоступен или выбран `--software-rendering`, используется программная отрисовка со статичным фоном.
