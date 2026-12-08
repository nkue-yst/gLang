# gLang と gVM の最小仕様

gLang は静的型付きの言語、gVM はそのバイトコードを実行する VM です。ソースは `.glang`、バイトコードは `.glbc`（gLang Bytecode）を使います。入力は拡張子だけで判断せず、ソースの構文とモジュールの形式を検証します。

仕様版：VM 最小仕様 0.1 Draft。実装版：Ver.0.2.0。**基本 4 型・ベクトル・構造体・制御構文・永続状態、ホスト関数と C++ 組込みに対応します。VM 最小仕様 0.1 Draft に対応する単独の言語・VM 開発版です。** 単独実行とホストアプリケーションへの組込みで、同じ言語規則・バイトコード・VM を使う設計です。

| Ver.0.2.0 の対応 | 内容 |
| --- | --- |
| 実装済み | `bool`、`i32`、`u32`、`f32`、`vec2/vec3` と成分操作・`dot`、平坦な `struct`、固定容量 `pool` の push/get/set/len/capacity/clear、明示的変換、`const`、ローカル変数、関数と `export`、算術・比較・短絡評価、`if/else`、`while`、`break/continue`、`return`、`trap`、scalar 数学関数、基本型・ベクトル型・構造体の `state`、`import`、C ABI、読み取り専用の列ビュー、幅 64 の `foreach` と `parallel_for`、`remove` |
| 対象外 | エディター、ゲーム |

未対応の宣言や組込み型は `UnsupportedFeature` 等の診断で拒否します。foreach は幅 64 で実行します。Ver.0.2.0 では、VM の準備時に各命令が使う列と型を解決して一括更新を高速化しています。Ver.0.1.0 の形式 0.3 のバイトコードをそのまま実行でき、同じ入力と実行予算で数値結果・失敗位置・削除順を保ちます。

## Ver.0.2.0 の使い方

Windows x64、Visual Studio 2022 の C++ ビルドツールと Windows SDK、Rust 1.99.1 の `x86_64-pc-windows-msvc` toolchain を使います。Rust は [公式 rustup](https://rust-lang.org/tools/install/) から導入できます。リポジトリの toolchain 定義が利用する版を固定します。単独実行系は描画・音声の DLL や GPU を必要としません。

リポジトリのルートで PowerShell から実行します。`cargo` が見つからない場合は、そのターミナルで `$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"` を実行してください。

```powershell
cargo build --workspace --release --locked
New-Item -ItemType Directory -Path out -Force | Out-Null
.\target\release\glangc.exe samples/language/minimal.glang -o out/minimal.glbc
if ($LASTEXITCODE -ne 0) { throw "コンパイルに失敗しました" }
.\target\release\gvm.exe out/minimal.glbc
```

成功時は `main returned 0` と表示します。`samples/language/control.glang` は基本 4 型、関数、分岐、ループを含む動作確認済みサンプルです。`samples/language/values.glang` はベクトル・構造体・state と pool の値コピーを確認するサンプルです。単独の `.glbc` はソースやコンパイラーなしでも runner で実行できます。パスは現在の作業ディレクトリから解決し、日本語や空白を含むパスは引用符で囲みます。

| コマンド | 動作 |
| --- | --- |
| `glangc INPUT -o OUTPUT [--report]` | UTF-8 の単一ソースをコンパイル・検証し、成功時だけ出力を置き換える |
| `gvm MODULE` | モジュールを検証し、引数なしで `export fn main() -> i32` を呼ぶ |
| `gvm MODULE --reference` | 幅 1 の参照実行で結果を照合する。通常は指定不要 |
| `gvm MODULE --report` | 所有量・準備時ピーク・内訳と残り fuel を標準エラーへ表示する |
| `--help` / `--version` | 使用方法／実装版を表示する |

コンパイル失敗では既存の出力を保持します。呼出し側は必ず終了コードを確認し、失敗後に以前の出力を新しい成果物として実行しないでください。入力ファイルと同じ出力先は拒否します。一時ファイルの書込みや置換に失敗した場合も、既存出力を先に削除しません。

| OS 終了コード | 意味 |
| --- | --- |
| 0 | コンパイル成功、または main が 0 を返した |
| 1 | main が 0 以外を返した。実際の返り値は標準出力に表示 |
| 2 | コマンド引数・制限値の指定不正 |
| 3 | コンパイル・モジュール検証・公開関数の解決失敗 |
| 4 | VM の実行時失敗 |
| 5 | ファイルの読込み・出力失敗 |

診断は標準エラー出力に表示します。コンパイル診断にはファイル・行・列、VM の実行時診断には元ソース位置・関数・命令位置・補助値を含めます。行・列は 1 始まりで、列は Unicode の文字単位です。タブは 1 文字として数えます。ヘッダー等の不正入力でソース位置を特定できない場合は、モジュールのパスと理由を表示します。

### メモリ報告と数値サンプル

`glangc --report` は集合列・削除ビット・state・値スタック・kernel 作業領域の必要バイト数を出力します。この推定には準備済み命令表や管理情報が含まれません。`gvm --report` で確認できる実確保内訳では、準備済み命令表、列の使用情報、並列更新用の作業領域を `kernel_bytes` に含め、所有量の上限にも計上します。Rust の `stats().memory`、C の `gvm_get_memory_stats` でも同じ内訳を取得できます。C の管理情報には ABI 用の登録表等も含み、内訳の合計は `gvm_get_stats` の owned_bytes と一致します。ピークには読込み元バイトコードとの共存と検証用の一時領域を含みます。アロケーター、OS、ホスト資源の管理量を含むプロセス全体の値ではありません。

`samples/language/bullets2d.glang` と `bullets3d.glang` は 10 万個を予約する描画なしサンプルです。main は 65 個の生成・更新・削除を検査します。2D の列は 2,400,000 B、3D は 3,200,000 B、削除ビットは各 12,504 B（u64 単位へ切上げ）です。メモリ上限は列以外の作業領域も含めて設定します。

`cargo run -p gvm-runner --example measure_collections --release --locked` で 10 万個・30 回更新を幅 1 / 64 で計測し、全列のチェックサムを照合できます。準備時間と更新時間を分け、コンパイル・個体生成・チェックサム計算・出力は更新時間から除きます。実行環境による測定値であり、ゲーム全体の性能保証ではありません。

### 実行制限と互換性

| runner のオプション | 既定値 |
| --- | --- |
| `--max-module-bytes N` | 16 MiB（16,777,216 bytes） |
| `--max-owned-bytes N` | 64 MiB（67,108,864 bytes） |
| `--max-call-depth N` | 64 |
| `--fuel N` | 1,000,000 |

各値は正の整数です。fuel は時間ではなく命令と値コピーの費用を数え、各処理の前に残量を確認します。通常の scalar 命令と scalar の state 読書きは 1、COPY・構造体構築・構造体フィールドの読書き、pool の PUSH/GET/SET と複数成分の state 読書きは 1 と成分数です。満杯時の PUSH と、pool の len/capacity/clear は 1 です。ベクトルの定数読込み・加減乗除・否定は成分数、dot は成分数の 2 倍から 1 を引いた費用を数えます。CALL は 1 と引数の総成分数、RETURN は 1 と返却値の成分数です。import 呼出しは 1 と引数・返り値の総成分数を、ホスト関数を呼ぶ前に消費します。`foreach` と `parallel_for` の開始は 1 と要素数、kernel の各命令は 1 と有効な個体の仕事量、捕捉・マスク初期化と削除後の圧縮も処理前に計上します。無効な個体で演算は行いませんが、命令の基本費用 1 は消費します。実行幅によって基本費用と初期化回数が異なるため、同じ fuel で停止する位置の一致は保証しません。ホスト関数内部の実行時間や確保量は fuel で制限しません。呼出し先も同じ予算を消費します。無限ループは fuel 超過で停止します。

VM の所有領域にはデコードしたモジュール、検証の作業領域、state、レジスター、呼出しフレーム、import の解決表と引数変換領域、診断領域を含めます。ロード・実行準備のピークには入力バイト列の長さも保守的に計上します。アロケーターや OS の管理費、compiler と呼出し側の所有物はプロセス全体の別の費用です。これらの既定値は性能の達成値ではありません。

compiler のソース上限は 1 MiB、解析・式評価の入れ子上限は 128 です。通常関数と import の合計・定数表の値・構造体定義・構造体ごとのフィールド・展開後の state フィールド・pool 宣言・関数内レジスターはそれぞれ最大 65,535 個、関数の命令は最大 1,000,000 個です。compiler の出力検証にも上表のメモリ・モジュール・深さの既定値を適用します。上限に達した入力は診断で拒否します。

数値リテラルは 10 進数と、小数点または指数を含む浮動小数点数です。16 進数、桁区切り、単項の `+` は扱いません。同じスコープでの名前の重複と組込み関数名の再定義を拒否し、内側のブロックでは外側のローカルを隠せます。引数は変更不可です。定数は前方参照できますが、循環参照や利用者定義関数の呼出しは使えません。

整数の最小値を -1 で割ると範囲超過ですが、その組合せの剰余は 0 です。定数として評価できる不正演算はコンパイル時に報告します。短絡評価で確実に実行しない右辺も型検査しますが、その演算は評価しません。実行時の条件に依存する右辺に定数のゼロ除算があれば、コンパイル時のエラーです。

バイトコードは GVM 形式 0.3 です。`parallel_for` を含むバイトコードには対応する gVM が必要です。形式 0.3 でもこの命令を知らない旧 gVM は `InvalidOpcode` で拒否します。以前の形式 0.1 / 0.2 は `UnsupportedVersion` で拒否します。以前の `.glbc` は元の `.glang` から再コンパイルしてください。未対応の形式・節・予約値は拒否し、将来版とのバイナリ互換性は保証しません。未信頼コードを隔離するサンドボックスではありません。

### 別ディレクトリへの配置と再生成

単独実行には同じ版の `gvm.exe` と対象の `.glbc` を配置します。ソースや compiler は実行時に不要です。実行ディレクトリからの相対パス、または呼出し側が解決したパスでモジュールを渡します。組込みでは `<gvm/gvm.h>` / `<gvm/gvm.hpp>` と staticlib を同じ版・構成に揃え、CMake の `gVM::Runtime` をリンクしてください。

版や配置先を変更したら、まず新しい配置先で CMake を構成し直し、利用する全ソースを新しい `glangc` で再コンパイルします。古い CMake キャッシュや `.glbc` の移用だけで更新した扱いにしないでください。単独 CMake の Debug / Release 試験には、ソース・compiler を含めない配置での 2D / 3D 実行、同じバイトコードの Rust / C++ ホスト間の列データ・失敗位置・リセット結果の比較を含みます。

### Rust からの利用

`glang-compiler` の `compile(source, name)` はバイト列または位置付きの `CompileError` を返します。`gvm-runtime` の `Vm` は次の操作を提供します。型と値は `gvm-bytecode` の `Type` / `Value` を使います。ベクトル値は `Value::vec2(x, y)` / `Value::vec3(x, y, z)` で作れます。`Value` の先頭成分は `bits`、残りは `extra` に保持し、未使用成分は 0 にします。旧版の構造体リテラルを使うコードは、新フィールドを補うかコンストラクターへ変更してください。

| 操作 | 条件と結果 |
| --- | --- |
| `Vm::new(bytes, limits)` | デコード・検証・メモリ準備に成功した場合だけ Ready の VM を返す |
| `Vm::new_with_imports(bytes, limits, host)` | `Host` を排他的に借用し、宣言された全 import の名前・署名・接続版を照合してから Ready にする |
| `resolve_export(name, parameters, result)` | 公開名と署名を確認し、その VM 専用の export を返す |
| `call(export, arguments, fuel)` | 正常終了なら `Option<Value>`、失敗なら固定サイズの診断を返す |
| `reset()` | Ready / Faulted で state を宣言時の値へ戻し、実行領域と診断を初期化し、Ready に戻す。export は引き続き使える |
| `inspect_pool(name)` | Ready で一つの集合を借用し、PoolView を返す。ビューの破棄で解放する |
| `new_reference(bytes, limits)` | 比較・検証用に幅 1 の VM を準備する |
| `state()` / `diagnostics()` / `stats()` | 状態、最新の実行時診断、所有量・準備時ピーク・スタック・深さ・残り fuel を取得する |
| `source()` / `function_name(index)` | 診断の表示に使うソース名と関数名を参照する |
| Rust の Drop | VM の所有領域を解放する |

引数不正、署名不一致、別の VM の export、fuel が 0 の呼出しは実行前に拒否し、実行状態を変えません。実行中の失敗は Faulted とし、reset まで再実行できません。メタデータと診断・使用量は Faulted でも取得できます。生成したスレッドで操作するため、VM は Send / Sync を実装しません。準備後の call・診断取得・reset で領域を追加確保しないことを試験しています。ホスト接続を使わない値を型注釈で表す場合は `Vm<'static>` を使えます。ホスト接続を使う `Vm<'host>` は、借用したホストより長く生存できません。

### 永続状態とホスト関数

`state` は VM ごとに保持し、呼出し終了後も残ります。初期値は基本型・ベクトル型・構造体の定数式とし、他の state や利用者定義関数・import を参照できません。const・state・struct・通常関数・import のトップレベル名は重複できません。構造体の定数と初期値は全フィールドを一度ずつ指定します。フィールドの指定順は任意で、構築式の評価順は記述順です。構造体全体と変更可能なフィールドへの代入を扱い、空の構造体も使えます。import / export の署名には構造体を使えません。状態の読取り時点の値を引数に使うため、後続の引数評価で state が変わっても、先に読んだ値は変わりません。

```text
state total: i32 = 10;
import fn host_add(left: i32, right: i32) -> i32;

export fn step(amount: i32) -> i32 {
    total = host_add(total, amount);
    return total;
}
```

ホストは `host_add` の接続版 1、引数 `i32, i32`、返り値 `i32` を登録します。Rust では `Host::imports()` が登録表、`Host::call(index, arguments)` が呼出し先です。登録順ではなく名前で照合し、登録表と接続先は VM の生存中に変更しないでください。成功は `Ok(Option<Value>)`、ホスト失敗は `Err(u32)` で返します。失敗コードは VM 診断の detail へ引き継ぎます。

通常の `gvm` CLI はホスト関数を提供しません。import のあるモジュールは、未使用の宣言も含めて `ImportNotFound` で拒否します。署名・接続版の不一致は `ImportSignatureMismatch`、登録名の重複は `DuplicateImport` です。実行中のホスト失敗は `HostFailure`、返り値の型・bool・有限値の違反は `InvalidHostResult` とし、VM は Faulted になります。

完全な接続例は `samples/language/embedding.glang` と `language/runner/examples/embedding_host.rs` にあります。ホスト所有の状態や資源は VM の reset・破棄では解放しません。callback の引数を呼出し後に保持したり、同じ VM へ再入したりしないでください。

### C / C++ からの利用

公開ヘッダーは `<gvm/gvm.h>`、C ABI 版は 1 です。製品版 Ver.0.2.0、バイトコード形式 0.3、import 接続版 1 と区別してください。ヘッダーと staticlib は同じ版を使います。Windows x64 / MSVC、C++23、CMake 3.22 以上を使い、利用する C++ ターゲットから `gVM::Runtime` をリンクします。CMake ビルドは Debug / Release とも `/MD` とし、Debug のデバッグ情報・assert・最適化無効は維持します。

```powershell
cmake --preset windows
cmake --build --preset debug --parallel
ctest --preset debug -L headless
cmake --build --preset release --parallel
ctest --preset release -L headless
```

| 操作 | 条件と結果 |
| --- | --- |
| `gvm_get_abi_version` / `gvm_default_limits` | ABI 版と既定の容量・深さ制限を取得 |
| `gvm_create` | バイト列・制限・import 登録を検証し、成功時だけハンドルを返す。失敗時は出力ハンドルを null にする |
| `gvm_resolve_export` / `gvm_call` | 名前と期待署名を照合し、VM 専用の export を使って呼び出す |
| `gvm_get_state` / `gvm_get_diagnostic` / `gvm_get_stats` | 状態・最新診断・使用量をコピーする。Faulted でも取得可能 |
| `gvm_copy_source_name` / `gvm_copy_function_name` | 呼出し側バッファへ名前をコピーする。必要容量は終端 NUL を含む |
| `gvm_inspect_pool` / `gvm_get_pool_column` / `gvm_release_view` | 集合の借用、読み取り専用列の取得、借用の解放 |
| `gvm_reset` / `gvm_destroy` | reset で Ready に復帰、destroy で VM 所有領域を解放。reset 後も export は有効 |

`GvmValue` は型タグと 3 個の `uint32_t` ワードです。型タグは BOOL=0、I32=1、U32=2、F32=3、VOID=4、VEC2=5、VEC3=6。基本型は先頭ワード、ベクトルは成分順に 2 / 3 ワードを使い、未使用ワードは 0 にします。全ての浮動小数点成分を有限値にしてください。bool は 0 / 1、i32 と f32 はその 32 bit 表現です。VOID は全ワードを 0 とし、通常の引数には使えません。

名前は UTF-8 のポインターと長さで渡します。配列長が 0 の入力ポインターは null にできます。出力ポインターは必須で、`error` だけは null を許可します。入力、ハンドル、出力領域を重ねないでください。返却値のコピー先は void の関数でも必要で、成功時は VOID を書き込みます。失敗時の返却値出力は変更しません。名前コピーの容量不足ではバッファを変更せず、`GVM_BUFFER_TOO_SMALL` と必要容量を返します。

`GvmDiagnostic` の code は固定長領域内の NUL 終端文字列、present=0 は診断なしです。位置情報がないフィールドは `UINT32_MAX`、行・列は 1 始まりです。呼出し前の拒否はその API の error に返し、VM に残っている直近の実行時診断を変更しません。状態コードは OK=0、INVALID_ARGUMENT=1、INVALID_STATE=2、BUSY=3、WRONG_THREAD=4、ERROR=5、BUFFER_TOO_SMALL=6 です。

`GvmImport` に名前、接続版、署名、callback、user_data を設定します。名前と署名は作成時にコピーします。user_data と callback は VM の破棄まで有効に保ってください。callback は成功時に結果を書いて 0、失敗時に非 0 の利用者コードを返します。返り値なしでも VOID の結果を書きます。C++ の例外は callback 内で捕捉し、非 0 のコードへ変換してください。

ハンドルの操作と破棄は生成したスレッドで行い、同時操作と callback 中の再入を禁止します。検出した別スレッド操作は WRONG_THREAD、再入は BUSY です。渡すポインターの領域・アラインメント・寿命は呼出し側が保証します。破棄後のハンドル、不正アドレス、境界を越える C++ 例外の救済は保証しません。Rust の予期しない panic はプロセスを終了し、reset 可能な通常エラーには変換しません。

C ABI が所有する登録記述・変換領域・ハンドルもメモリ予算へ含めます。準備後の call・診断取得・名前コピー・reset は VM 側の追加確保を行いません。ホスト関数内部の確保や外部作用は別に扱います。

### C++ の簡易 API

C++ の通常関数名は `BindRaw`、`ResolveFunction`、`Call`、`Reset` の形式です。旧名を使うホストは呼出しを更新してください。Rust API、C ABI、gLang に登録する関数名は変更していません。

C++23 では `<gvm/gvm.hpp>` を使うと、通常の C++ 関数を登録し、型付きの値で gLang の公開関数を呼べます。リンク先は同じ `gVM::Runtime` です。C API も引き続き使えます。以下は [実行できる C++ サンプル](../../samples/cpp/embedding.cpp) の主要部分です。`bytes` は [embedding.glang](../../samples/language/embedding.glang) をコンパイルしたバイト列、`GameHost::Add` は二つの `std::int32_t` を加算するメンバー関数です。

```cpp
auto host = GameHost{};
auto imports = gvm::Imports{};
imports.BindRaw("host_add", host, &GameHost::Add);
imports.BindLambda("host_fail", [](std::uint32_t code) {
    throw gvm::HostFailure{code};
});
auto vm = gvm::Vm(bytes, std::move(imports));

const auto step = vm.ResolveFunction<std::int32_t(std::int32_t)>("step");
const auto count = vm.ResolveFunction<std::int32_t()>("count");
const std::int32_t first = vm.Call(step, 5);  // 15
const std::int32_t second = vm.Call(step, 2); // 17
vm.Reset();
const std::int32_t initial = vm.Call(count); // 10
```

登録時に関数の型から引数・返り値・callback と値変換を生成するため、型タグの配列、引数個数、名前の長さ、`user_data`、`GvmValue` を手書きする必要はありません。import 接続版は 1 に固定します。export は `ResolveFunction<返り値の型(引数の型...)>` で取得し、名前と署名の照合後に `Call` で実行します。取得した関数は元の VM でのみ使え、reset 後も有効です。

| 登録方法 | 渡すものと寿命 |
| --- | --- |
| `imports.BindStatic("name", function)` | 通常関数・static メンバー関数のポインター。型は自動判定 |
| `imports.BindRaw("name", object, &Class::Method)` | メンバー関数と対象オブジェクトの参照。const / noexcept に対応。対象は VM より長く生存させる |
| `imports.BindLambda("name", lambda)` | 引数型を明記したラムダ。値キャプチャとラムダ本体を所有し、move 専用のキャプチャも使える。参照キャプチャ先の寿命は呼出し側が管理 |

`Imports` は名前と callback の実体を所有し、VM 作成時に `std::move` で移譲します。生成後は登録を変更できません。VM は先に C ABI のハンドルを破棄し、その後で登録したラムダ等を解放します。`Vm` はコピー・移動不可で、同じスレッドで作成・操作・破棄します。破棄時にスレッド違反・実行中等で C ABI が解放を拒否した場合は `std::terminate` とします。`native_handle()` は既存の診断・統計 API 等へ渡す借用ハンドルです。利用側から直接破棄しないでください。

引数は値渡しの `bool`、`std::int32_t`、`std::uint32_t`、`float`、`gvm::Vec2`、`gvm::Vec3`、返り値は同じ型と `void` です。`Vec2` は float の x / y、`Vec3` は x / y / z を持つ値型です。参照・ポインター・`double` 等の署名はコンパイル時に拒否します。呼出し時の値には通常の C++ の引数変換が適用されるため、意図しない数値変換を避けてください。汎用ラムダの `auto` 引数や、多重定義された呼出し演算子の推論は対象外です。オーバーロードした関数はポインターの型を明示するか、引数型を明記したラムダで包みます。

`Call` は 1,000,000 の fuel を使い、個別に変える場合は `vm.CallWithFuel(fuel, function, arguments...)` を使います。VM 作成時の容量制限は `gvm::Vm(bytes, std::move(imports), limits)` で指定します。準備時には C++ 側も名前・登録実体等を確保します。このホスト側の確保量は VM の `max_owned_bytes` の対象外です。通常の呼出しの引数・結果変換はスタック上で行います。

VM 操作の失敗は `gvm::Error` として通知し、`what()`、`status()`、`diagnostic()` で理由・C ABI 状態コード・位置と detail を確認できます。登録したホスト関数は普通に値を返し、意図した失敗だけ `throw gvm::HostFailure{非0のコード}` とします。簡易層が callback 内で捕捉し、C ABI のホスト失敗へ変換します。その他の C++ 例外と、不正な `HostFailure{0}` は detail=`UINT32_MAX` に変換します。例外を有効にしてビルドしてください。C++ 例外を使わずに状態コードを受け取りたい場合は、前節の C API を使用できます。

既定の CMake 構成でサンプルを実行するには、ルートから次を実行します。

```powershell
cmake --preset windows
cmake --build --preset release --target glang_vm_cpp_example
.\out\build\tests\Release\glang_vm_cpp_example.exe .\out\build\fixtures\Release\embedding.glbc
```

成功時は step=15、step=17、reset=10、host_calls=2 を表示します。素の C API の実例は [既存の接続試験](../../tests/gvm_integration_test.cpp) で確認できます。

### 集合の列ビュー

Ready の VM から一度に一つの pool を読み取り専用で借用できます。借用中は Borrowed となり、call・reset・destroy・次の借用は Busy で拒否します。解放で Ready に戻ります。Faulted での借用はできません。診断・統計の取得は Borrowed / Faulted でも可能です。VM の状態コードは READY=0、RUNNING=1、FAULTED=2、BORROWED=3 です。

C では `gvm_inspect_pool` に集合名を渡し、ビュー識別子と有効個体数・固定容量を受け取ります。`gvm_get_pool_column` にビュー、フィールド名、成分番号を渡すと、基本型タグ、読み取り専用ポインター、有効個体数、byte 単位の stride を返します。ベクトルは x=0、y=1、z=2 の独立した f32 列、scalar は成分番号 0 です。bool は uint8_t の 0/1、i32 / u32 / f32 は各 4 bytes。空の列は length=0 とし、ポインターを参照してはいけません。容量のうち未使用の領域は公開しません。

`gvm_release_view` で解放した後は、列ポインターを保持・参照しないでください。別 VM のビュー、解放済み・旧世代のビューは InvalidView、別スレッドからの操作は WRONG_THREAD で拒否します。失敗した API はビューや列の出力先を変更しません。全てのビュー操作は VM 側の追加確保を行いません。

Rust の `PoolView` は VM を排他的に借用します。`len()`、`capacity()` と `column(field, component)` を使い、列は `Column::Bool / I32 / U32 / F32` の読み取り専用 slice として受け取ります。ビューと列の参照が生存する間の VM 更新は、Rust の借用規則で拒否されます。

C++ の `gvm::PoolView` はスコープ終了で借用を解放し、コピー・移動はできません。次は `samples/language/values.glang` の集合を読む例です。

```cpp
const auto seed = vm.ResolveFunction<void()>("seed_view");
vm.Call(seed);
{
    const auto view = vm.InspectPool("particles");
    const auto x = view.Column<float>("position", 0);
    const auto active = view.Column<std::uint8_t>("active");
    // xとactiveはviewが生存する間だけ読み取る。
}
vm.Reset();
```

`Column<T>` は `std::span<const T>` を返し、型違いは ColumnTypeMismatch とします。T は float、std::int32_t、std::uint32_t、bool 列用の std::uint8_t に限定します。span の寿命は C++ の型では強制できないため、ビューの外へ保持しないでください。VM はビューより長く生存させ、ビューも生成したスレッドで破棄します。解放規則の違反でデストラクターが失敗した場合は std::terminate とします。

## 1. 初期版で扱うもの

静的型付きの値、関数、永続状態、容量を固定した型付き集合を扱います。集合に入る個体ごとのヒープ確保や実行スタックは必要ありません。単独プログラムの入口は `export fn main() -> i32` です。組込み側は公開関数を指定して呼び出し、呼出し間で状態を保持できます。

初期版は一つのソースファイルを一つのモジュールへコンパイルします。ユーザー定義ジェネリクス、継承、クロージャー、再帰、例外処理、コルーチン、動的な文字列・辞書、ポインター、永続的な要素参照は扱いません。`pool<T>` は組込みの型です。

## 2. 型と演算

| 型 | 値と用途 |
| --- | --- |
| `bool` | `true` または `false` |
| `i32` / `u32` | 32 bit の符号付き／符号なし整数 |
| `f32` | 有限の 32 bit 浮動小数点数 |
| `vec2` / `vec3` | `f32` の 2／3 成分。初期版では位置・方向等の単位を区別しません |
| `struct` | 名前付きの値型。フィールドは上記の基本型・ベクトル型だけ。初期版では構造体の入れ子や集合の格納を認めません |
| `pool<T>` | 構造体 T の個体を容量内で保持する集合。トップレベルの state としてだけ宣言します |

数値型の暗黙変換はありません。整数リテラルは期待する整数型に合わせ、型が決まらなければ `i32`、小数リテラルは `f32` とします。`i32(x)`、`u32(x)`、`f32(x)` で数値を変換できます。浮動小数点数から整数へは小数部を 0 に向かって切り捨て、変換先の範囲外なら実行時エラーになります。整数から `f32` への変換には丸めが生じます。

整数の加減乗算の範囲超過、0 による除算・剰余、`i32` の最小値を -1 で割る操作は実行時エラーです。整数除算は 0 に向かって切り捨てます。整数の否定は `i32` だけに使え、最小値の否定はエラーです。定数式で判明する不正な演算はコンパイル時に報告します。

`f32` の演算は各演算で 32 bit へ丸めます。非有限の入力・結果と 0 による除算はエラーです。初期版は演算の再結合や積和への融合を行いません。三角関数等を含む全環境間のビット単位の再現性は保証しません。

- 数値は同じ型同士で `+`、`-`、`*`、`/`、大小比較が使えます。`%` は整数だけです。
- ベクトルは同じ型同士の加減算、否定、右側の `f32` による乗除算を扱います。`vec2(x, y)`、`vec3(x, y, z)` で作り、`.x`、`.y`、`.z` で成分を扱います。
- `==`、`!=` は同じ基本型同士に使います。構造体とベクトル全体の比較は初期版に含めません。
- `!`、`&&`、`||` は `bool` 専用です。`&&`、`||` は短絡評価します。条件に整数を暗黙変換しません。
- 組込み関数は `f32` の `abs`、`min`、`max`、`sqrt`、`sin`、`cos` と、同じ次元のベクトル同士の `dot` を初期範囲にします。角度はラジアン、負数の平方根はエラーです。

引数と演算子のオペランドは左から評価します。優先順位は、フィールド・呼出し、単項、乗除・剰余、加減、大小比較、等値比較、`&&`、`||` の順です。二項演算子は同順位で左結合とし、比較の連結は型が合わなければエラーです。

## 3. 宣言と制御構造

UTF-8 のソース、ASCII の識別子、大文字・小文字の区別、行末までの `//` コメントを扱います。ブロックは `{ }`、文末は `;`、引数の区切りは `,` です。構造体のフィールド宣言には `;`、値の構築には `,` を使います。

- `let x = ...;` は変更不可、`let mut x = ...;` は変更可能なローカル変数です。初期化は必須で、`let x: f32 = ...;` のように型を指定できます。
- 代入は `=` を使い、変更可能なローカル・state・`foreach` や `parallel_for` で処理中の個体のフィールドを対象にします。複合代入演算子は初期版に含めません。
- `const name: 型 = 定数式;` はトップレベルの定数です。`state name: 型 = 定数式;` は VM インスタンスごとの変更可能な状態です。
- `fn name(arg: 型) -> 型 { ... }` で関数を定義します。返り値がなければ `-> 型` を省略します。返り値がある関数は全ての終了経路で `return 値;` を必要とします。
- `export fn` はホストから呼べる関数です。`import fn name(arg: 型) -> 型;` はホストが提供する関数を宣言します。初期のホストとの引数・返り値は基本型・ベクトル型と返り値なしに限定します。
- `if 条件 { ... } else { ... }`、`while 条件 { ... }`、`break;`、`continue;`、`return;` を扱います。`break` と `continue` は `while` にだけ使います。
- 関数・構造体は宣言位置にかかわらず参照できます。直接・間接の再帰は禁止します。関数の引数・返り値に pool を使うことはできません。
- `trap(code)` は `u32` の利用者コードを伴う実行時エラーで、正常には戻りません。

構造体・ベクトルを変数へ代入したり関数へ渡したりすると値をコピーします。暗黙の共有所有や参照の保持はありません。ローカル変数の寿命はブロック内です。

## 4. 容量を持つ集合

```text
struct Bullet2D {
    position: vec2;
    velocity: vec2;
    radius: f32;
    life: f32;
}

state bullets: pool<Bullet2D> = pool(100000);
```

`pool(N)` の N は 1 以上の `u32` 定数です。VM 初期化時に容量 N を準備し、以後は自動拡張しません。必要量がホストの予算を超えるか確保できなければ、初期化に失敗します。宣言だけで N 個体を生成するわけではありません。

| 操作 | 規則 |
| --- | --- |
| `bullets.push(value)` | 末尾へ追加し `bool` を返します。満杯なら false を返し、集合を変更しません。返り値を無視する文はコンパイルエラーです |
| `bullets.len()` | 現在の個体数を `u32` で返します |
| `bullets.capacity()` | 固定容量を `u32` で返します |
| `bullets.clear()` | 全個体を取り除きます。予約した容量は解放しません |
| `bullets.get(index)` | 現在の位置にある個体を値としてコピーします。範囲外は実行時エラーです |
| `bullets.set(index, value)` | 現在の位置にある個体を値で置き換えます。範囲外は実行時エラーです |
| `foreach item in bullets { ... }` | 開始時に存在する個体を対象に、次節の規則で一括更新します |
| `parallel_for item in bullets { ... }` | `foreach` と同じ更新を複数のスレッドに分けて実行できます |

index は現在の並びの位置であり、個体の永続 ID ではありません。削除・clear・リセットをまたいで、同じ index が同じ個体を指す保証はありません。永続ハンドルは初期版にはありません。

## 5. 一括更新と削除

`pool` の個体をそれぞれ独立に更新するには、`foreach` または `parallel_for` を使います。次の例では、全個体の移動と寿命の更新を終えてから、残った個体数を取得します。

```text
parallel_for b in bullets {
    b.position = b.position + b.velocity * dt;
    b.life = b.life - dt;
    if b.life <= 0.0 {
        remove b;
    }
}

let remaining = bullets.len();
```

`foreach` は呼出し元のスレッドで実行します。`parallel_for` は必要に応じて補助スレッドを使い、全ての処理が終わってから次の文に進みます。対象は `state` で宣言した `pool` です。数値範囲の指定には対応していません。

- 通常の gVM では 8,192 個体以上が並列実行の候補です。利用できる CPU、作業用メモリ、実行予算が足りない場合や端数の処理には `foreach` と同じ実行方法を使います。スレッド数や高速化は保証しません。
- 同じ実行幅では、更新結果、生存個体の並び、fuel の消費量、最初に報告するエラーは `foreach` と同じです。並列実行でも実行予算は呼出し全体で共有します。
- `parallel_for` は文頭で要素名が続く場合に限り、ループを表します。既存の同名関数や変数も使えます。

### 両方のループに共通する規則

要素名は、その個体を読み書きする一時的な窓口です。ポインターとして取り出したり、外へ保持したりできません。読み取った構造体の値をローカルへコピーすることはできます。

- 書き換えられるのは、現在の個体とループ本体のローカル変数だけです。外側の変数・state への書込み、他個体へのアクセス、pool の操作、ホスト関数の呼出しは禁止します。
- 外側の値や基本型・構造体の state は、開始時の値を読み取ります。pool 自体は捕捉できません。
- 要素ごとの `if` は使えます。関数を呼ぶ場合、その関数と呼出し先は、引数・ローカル・定数だけを扱い、state・pool・import・while を使わない必要があります。
- `foreach` と `parallel_for` の入れ子（両者の組合せを含む）、内部の `while`、`break`、`continue`、ループ本体からの `return` は初期版に含めません。上記の条件を満たす呼出し先の関数は、自分の返り値を `return` で返せます。
- `remove b;` は現在の個体を削除予定にし、その個体に対する残りの処理を行いません。走査中には配列を詰め直しません。
- 正常終了時に削除を反映し、残った個体の相対順序を保って詰めます。続く処理からは更新後の個体数が見えます。

個体間に副作用がない範囲で、VM は複数個体をまとめて処理できます。実行予算が十分なら、最初に失敗する個体と元ソース位置は幅 1 の参照実行と一致します。単なる構文上の短縮ではなく、大量更新の実行単位として扱います。実行時エラーの際は一部の書込みが済んでいる可能性があり、どの個体まで処理済みかに依存してはいけません。

## 6. 寿命・メモリ・失敗

state と pool は VM インスタンスが所有します。関数を呼び終えても残り、インスタンスのリセットで state は宣言時の値、pool は空へ戻ります。破棄時に予約領域を解放します。利用者の初期化関数を呼ぶことと、インスタンスをリセットすることは別の操作です。

準備が完了した後の VM 内の関数実行では、pool の拡張、実行スタックの拡張、個体ごとのヒープ確保を行いません。ホスト機能の内部で行われる確保や、描画・音声・素材の保持量まで含めた保証ではありません。`foreach` と `parallel_for` からホスト機能を呼ぶことはできません。

ホストはモジュール容量、VM の管理領域、呼出し深さ、関数呼出しごとの実行予算を指定します。設定方法と既定値は冒頭の「実行制限と互換性」を参照してください。ループも実行予算を消費し、超過時はエラーになります。実行予算は時間上限ではなく、長いホスト関数を強制中断する保証ではありません。

| 失敗 | 扱い |
| --- | --- |
| 構文・型・更新規則の違反 | コンパイル時に元ソース位置付きで報告します |
| 不正・未対応のバイトコード、ホスト機能の不足・署名不一致 | モジュールを実行する前に拒否します |
| 満杯の pool への push | false。正常な分岐で処理できます |
| 呼出し前の引数・公開関数の指定不正 | 呼出しを開始せず、状態を変更しません |
| 演算不正、範囲外、実行予算超過、trap、ホスト関数の実行失敗 | 実行を打ち切り、そのインスタンスを Faulted にします。続行・状態参照はできず、診断取得・リセット・破棄だけが可能です |

実行時エラーは状態変更やホストへの出力を巻き戻しません。リセットも既に発生した音声等の外部作用を取り消しません。未信頼コードを安全に隔離するサンドボックスの保証は、初期版の範囲外です。

## 7. 単独実行と組込みで共用する例

以下は集合処理の実行可能な例です。新しいインスタンスで main を実行すると 0 を返すことを確認しています。

```text
struct Bullet2D {
    position: vec2;
    velocity: vec2;
    radius: f32;
    life: f32;
}

state bullets: pool<Bullet2D> = pool(100000);

export fn reset() {
    bullets.clear();
    let added = bullets.push(Bullet2D {
        position: vec2(0.0, 0.0),
        velocity: vec2(2.0, 0.0),
        radius: 0.1,
        life: 1.0
    });
    if added == false {
        trap(1);
    }
}

export fn step(dt: f32) {
    foreach b in bullets {
        b.position = b.position + b.velocity * dt;
        b.life = b.life - dt;
        if b.life <= 0.0 {
            remove b;
        }
    }
}

export fn count() -> u32 {
    return bullets.len();
}

export fn main() -> i32 {
    reset();
    step(0.5);
    if count() != 1 {
        return 1;
    }
    step(0.5);
    if count() != 0 {
        return 2;
    }
    return 0;
}
```

単独実行ホストは main を呼び、返り値と診断を表示します。0 は成功、その他はプログラムが返した失敗として扱います。OS の終了コードへ直接同じ値を渡す仕様ではありません。

組込みホストは reset、step、count を署名確認後に呼べます。main を毎フレーム呼ぶ必要はありません。この関数名は例の公開関数であり、gEngine の最終的なゲーム接続 API を固定するものではありません。3D の同じ処理では、構造体の位置・速度を vec3 にし、初期値も 3 成分で指定します。

[gLang の利用者向け入口](../../README.md)
