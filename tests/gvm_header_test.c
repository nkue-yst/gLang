#include <gvm/gvm.h>

/* Cの宣言でも公開構造のサイズと配置が同じことをコンパイル時に確認する。 */
_Static_assert(sizeof(GvmValue) == 16, "GvmValue ABI");
_Static_assert(sizeof(GvmExport) == 16, "GvmExport ABI");
_Static_assert(sizeof(GvmLimits) == 24, "GvmLimits ABI");
_Static_assert(sizeof(GvmDiagnostic) == 72, "GvmDiagnostic ABI");
_Static_assert(sizeof(GvmStats) == 40, "GvmStats ABI");
_Static_assert(sizeof(GvmMemoryStats) == 56, "GvmMemoryStats ABI");
_Static_assert(sizeof(GvmPoolView) == 24, "GvmPoolView ABI");
_Static_assert(sizeof(GvmPoolInfo) == 8, "GvmPoolInfo ABI");
_Static_assert(sizeof(GvmColumn) == 24, "GvmColumn ABI");
_Static_assert(offsetof(GvmImport, callback) == 48, "GvmImport callback ABI");
_Static_assert(sizeof(GvmImport) == 64, "GvmImport ABI");

int main(void)
{
    return gvm_get_abi_version() == GVM_ABI_VERSION ? 0 : 1;
}
