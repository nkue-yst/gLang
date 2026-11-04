#ifndef GVM_GVM_H
#define GVM_GVM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C"
{
#endif

/* ABIの値にC/C++のbool・enum・コンテナーを使わず、幅を固定する。 */
#define GVM_ABI_VERSION 1u
#define GVM_BOOL 0u
#define GVM_I32 1u
#define GVM_U32 2u
#define GVM_F32 3u
#define GVM_VOID 4u
#define GVM_VEC2 5u
#define GVM_VEC3 6u
#define GVM_READY 0u
#define GVM_RUNNING 1u
#define GVM_FAULTED 2u
#define GVM_BORROWED 3u

    typedef uint32_t GvmStatus;
#define GVM_OK 0u
#define GVM_INVALID_ARGUMENT 1u
#define GVM_INVALID_STATE 2u
#define GVM_BUSY 3u
#define GVM_WRONG_THREAD 4u
#define GVM_ERROR 5u
#define GVM_BUFFER_TOO_SMALL 6u

    typedef struct Gvm Gvm;
    typedef struct GvmValue
    {
        uint32_t type;
        uint32_t words[3];
    } GvmValue;

    typedef struct GvmLimits
    {
        uint64_t max_module_bytes;
        uint64_t max_owned_bytes;
        uint64_t max_call_depth;
    } GvmLimits;

    typedef struct GvmExport
    {
        uint64_t instance;
        uint32_t function;
        uint32_t reserved;
    } GvmExport;

    typedef struct GvmPoolView
    {
        uint64_t instance;
        uint64_t generation;
        uint32_t pool;
        uint32_t reserved;
    } GvmPoolView;

    typedef struct GvmPoolInfo
    {
        uint32_t length;
        uint32_t capacity;
    } GvmPoolInfo;

    typedef struct GvmColumn
    {
        uint32_t type;
        uint32_t stride;
        const void* data;
        uint64_t length;
    } GvmColumn;

    /* codeはNUL終端。present=0なら診断なし、位置がない場合は各位置をUINT32_MAXにする。 */
    typedef struct GvmDiagnostic
    {
        char code[48];
        uint32_t present;
        uint32_t function;
        uint32_t instruction;
        uint32_t line;
        uint32_t column;
        uint32_t detail;
    } GvmDiagnostic;

    typedef struct GvmStats
    {
        uint64_t owned_bytes;
        uint64_t peak_owned_bytes;
        uint64_t stack_words;
        uint64_t call_depth;
        uint64_t fuel_remaining;
    } GvmStats;

    /* 重複しない所有領域の内訳。合計はGvmStats.owned_bytesに等しい。 */
    typedef struct GvmMemoryStats
    {
        uint64_t module_bytes;
        uint64_t state_bytes;
        uint64_t pool_data_bytes;
        uint64_t pool_removal_bytes;
        uint64_t stack_bytes;
        uint64_t kernel_bytes;
        uint64_t management_bytes;
    } GvmMemoryStats;

    /* callbackは0で成功、それ以外をホスト失敗のdetailとして返す。
       引数は呼出し中のみ有効。C++例外はcallback内で捕捉し、VMへ再入しない。 */
    typedef uint32_t (*GvmCallback)(void* user_data, const GvmValue* arguments, size_t argument_count,
                                    GvmValue* result);

    typedef struct GvmImport
    {
        const char* name;
        size_t name_length;
        uint32_t version;
        const uint32_t* parameters;
        size_t parameter_count;
        uint32_t result_type;
        GvmCallback callback;
        void* user_data;
    } GvmImport;

    uint32_t gvm_get_abi_version(void);
    GvmLimits gvm_default_limits(void);

    /* 作成・各操作・破棄は同じスレッドで行う。生存中の有効なポインターを渡す。
       入力配列は呼出し中、user_dataはVMの破棄まで有効に保つ。
       errorだけはNULL可。出力先は入力・ハンドル・別の出力先と重ねない。 */
    GvmStatus gvm_create(uint32_t abi_version, const uint8_t* bytes, size_t byte_count, GvmLimits limits,
                         const GvmImport* imports, size_t import_count, Gvm** output, GvmDiagnostic* error);
    GvmStatus gvm_resolve_export(Gvm* vm, const char* name, size_t name_length, const uint32_t* parameters,
                                 size_t parameter_count, uint32_t result_type, GvmExport* output, GvmDiagnostic* error);
    GvmStatus gvm_call(Gvm* vm, GvmExport function, const GvmValue* arguments, size_t argument_count, uint64_t fuel,
                       GvmValue* output, GvmDiagnostic* error);
    GvmStatus gvm_get_state(Gvm* vm, uint32_t* output);
    GvmStatus gvm_get_diagnostic(Gvm* vm, GvmDiagnostic* output);
    GvmStatus gvm_get_stats(Gvm* vm, GvmStats* output);
    GvmStatus gvm_get_memory_stats(Gvm* vm, GvmMemoryStats* output);
    GvmStatus gvm_reset(Gvm* vm, GvmDiagnostic* error);
    GvmStatus gvm_destroy(Gvm* vm);

    /* 一度に一つの集合を読み取り専用で借用する。借用中のcall/reset/destroyはBUSY。
       componentはベクトル成分の0始まり番号、scalarは0。bool列はuint8_tの0/1。
       列はlength個だけ有効。release後にポインターを保持・参照しない。 */
    GvmStatus gvm_inspect_pool(Gvm* vm, const char* name, size_t name_length, GvmPoolView* view, GvmPoolInfo* info,
                               GvmDiagnostic* error);
    GvmStatus gvm_get_pool_column(Gvm* vm, GvmPoolView view, const char* field, size_t field_length, uint32_t component,
                                  GvmColumn* output, GvmDiagnostic* error);
    GvmStatus gvm_release_view(Gvm* vm, GvmPoolView view, GvmDiagnostic* error);

    /* requiredは終端NULを含む必要容量。容量不足時はバッファを書き換えない。
       buffer=NULL, capacity=0で必要容量だけを照会できる。 */
    GvmStatus gvm_copy_source_name(Gvm* vm, char* buffer, size_t capacity, size_t* required);
    GvmStatus gvm_copy_function_name(Gvm* vm, uint32_t function, char* buffer, size_t capacity, size_t* required);

#ifdef __cplusplus
}
#endif
#endif
