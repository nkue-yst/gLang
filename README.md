# gLang

gLang は静的型付きの言語、gVM はそのバイトコードを実行する VM です。Rust 製のコンパイラー `glangc` と単独実行コマンド `gvm`、C / C++ 組込み用ライブラリを提供します。描画・音声ライブラリやゲームエンジンは不要です。

**Ver.0.2.0** 基本 4 型、vec2 / vec3、平坦な構造体、固定容量集合、関数、制御構文、永続状態、ホスト関数、実行予算、C ABI と C++ の簡易 API に対応します。固定容量集合は `foreach` で一括更新できます。複数のスレッドに処理を分けてもよい場合は [`parallel_for`](docs/user/language-and-vm.md#5-一括更新と削除) を使います。どちらも削除後の生存個体の順序を保ちます。ホストからは読み取り専用の列ビューで結果を参照できます。Ver.0.1.0 のバイトコード（形式 0.3）は再コンパイルせずに実行できます。

Windows x64 / MSVC と Rust 1.99.1 で確認しています。リポジトリのルートで実行します。

```powershell
cargo build --workspace --release --locked
New-Item -ItemType Directory -Path out -Force | Out-Null
.\target\release\glangc.exe samples/language/minimal.glang -o out/minimal.glbc
if ($LASTEXITCODE -ne 0) { throw "コンパイルに失敗しました" }
.\target\release\gvm.exe out/minimal.glbc
```

成功時は `main returned 0` を表示します。環境の準備、C++ への組込み、エラーと制約は [利用者向け仕様](docs/user/language-and-vm.md) を参照してください。

C++ では CMake の `add_subdirectory` でこのリポジトリを取り込み、`gVM::Runtime` をリンクできます。単独の CMake 試験は `cmake --preset windows`、`cmake --build --preset debug --parallel`、`ctest --preset debug` で実行します。GPU・音声デバイスは不要です。

## ライセンス

[MIT License](LICENSE)。Copyright (c) 2026 Y.Nakaue。
