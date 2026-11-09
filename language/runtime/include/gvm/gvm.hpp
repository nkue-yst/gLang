#pragma once
#include "gvm.h"
#include <array>
#include <bit>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <exception>
#include <functional>
#include <memory>
#include <span>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>

namespace gvm
{
    struct Vec2
    {
        float x;
        float y;
    };

    struct Vec3
    {
        float x;
        float y;
        float z;
    };

    // ホストから意図した失敗を返す。0は成功用なので指定しない。
    struct HostFailure
    {
        std::uint32_t code;
    };

    class Error : public std::exception
    {
      public:
        Error(GvmStatus status, GvmDiagnostic diagnostic) noexcept : status_(status), diagnostic_(diagnostic)
        {
        }
        const char* what() const noexcept override
        {
            return diagnostic_.present ? diagnostic_.code : "gVM API failed";
        }
        GvmStatus status() const noexcept
        {
            return status_;
        }
        const GvmDiagnostic& diagnostic() const noexcept
        {
            return diagnostic_;
        }

      private:
        GvmStatus status_;
        GvmDiagnostic diagnostic_;
    };

    namespace detail
    {
        template <class T>
        concept VmValue = std::same_as<T, bool> || std::same_as<T, std::int32_t> || std::same_as<T, std::uint32_t> ||
                          std::same_as<T, float> || std::same_as<T, Vec2> || std::same_as<T, Vec3>;

        template <class T> constexpr std::uint32_t TypeTag()
        {
            static_assert(VmValue<T> || std::same_as<T, void>,
                          "gVM supports bool, int32_t, uint32_t, float, Vec2, Vec3 and "
                          "void results");
            if constexpr (std::same_as<T, bool>) {
                return GVM_BOOL;
            }
            else if constexpr (std::same_as<T, std::int32_t>) {
                return GVM_I32;
            }
            else if constexpr (std::same_as<T, std::uint32_t>) {
                return GVM_U32;
            }
            else if constexpr (std::same_as<T, float>) {
                return GVM_F32;
            }
            else if constexpr (std::same_as<T, Vec2>) {
                return GVM_VEC2;
            }
            else if constexpr (std::same_as<T, Vec3>) {
                return GVM_VEC3;
            }
            else {
                return GVM_VOID;
            }
        }

        template <VmValue T> GvmValue Encode(T value) noexcept
        {
            if constexpr (std::same_as<T, bool>) {
                return {GVM_BOOL, {value ? 1u : 0u, 0, 0}};
            }
            else if constexpr (std::same_as<T, Vec2>) {
                return {GVM_VEC2, {std::bit_cast<std::uint32_t>(value.x), std::bit_cast<std::uint32_t>(value.y), 0}};
            }
            else if constexpr (std::same_as<T, Vec3>) {
                return {GVM_VEC3,
                        {std::bit_cast<std::uint32_t>(value.x), std::bit_cast<std::uint32_t>(value.y),
                         std::bit_cast<std::uint32_t>(value.z)}};
            }
            else {
                return {TypeTag<T>(), {std::bit_cast<std::uint32_t>(value), 0, 0}};
            }
        }

        template <VmValue T> T Decode(const GvmValue& value) noexcept
        {
            if constexpr (std::same_as<T, bool>) {
                return value.words[0] != 0;
            }
            else if constexpr (std::same_as<T, Vec2>) {
                return {std::bit_cast<float>(value.words[0]), std::bit_cast<float>(value.words[1])};
            }
            else if constexpr (std::same_as<T, Vec3>) {
                return {std::bit_cast<float>(value.words[0]), std::bit_cast<float>(value.words[1]),
                        std::bit_cast<float>(value.words[2])};
            }
            else {
                return std::bit_cast<T>(value.words[0]);
            }
        }

        inline void Check(GvmStatus status, const GvmDiagnostic& diagnostic)
        {
            if (status != GVM_OK) {
                throw Error(status, diagnostic);
            }
        }

        // 関数の型から、C ABI用の署名と変換を一度だけ定義する。
        template <class T> struct Signature;
        template <class R, class... Args> struct Signature<R(Args...)>
        {
            static_assert((VmValue<Args> && ...), "gVM arguments must be supported values, not references or pointers");
            using Type = R(Args...);
            inline static constexpr auto kParameters = std::array<std::uint32_t, sizeof...(Args)>{TypeTag<Args>()...};
            inline static constexpr std::uint32_t kResult = TypeTag<R>();

            template <class F, std::size_t... i>
            static void Invoke(F& function, const GvmValue* arguments, GvmValue* output, std::index_sequence<i...>)
            {
                if constexpr (std::same_as<R, void>) {
                    // 常に例外を返すvoid関数にも、到達不能な後処理を生成しない。
                    *output = {GVM_VOID, {0, 0, 0}};
                    std::invoke(function, Decode<Args>(arguments[i])...);
                }
                else {
                    *output = Encode<R>(std::invoke(function, Decode<Args>(arguments[i])...));
                }
            }
        };
        template <class R, class... A> struct Signature<R (*)(A...)> : Signature<R(A...)>
        {
        };
        template <class R, class... A> struct Signature<R (*)(A...) noexcept> : Signature<R(A...)>
        {
        };
        template <class C, class R, class... A> struct Signature<R (C::*)(A...)> : Signature<R(A...)>
        {
        };
        template <class C, class R, class... A> struct Signature<R (C::*)(A...) const> : Signature<R(A...)>
        {
        };
        template <class C, class R, class... A> struct Signature<R (C::*)(A...) noexcept> : Signature<R(A...)>
        {
        };
        template <class C, class R, class... A> struct Signature<R (C::*)(A...) const noexcept> : Signature<R(A...)>
        {
        };

        struct BindingBase
        {
            virtual ~BindingBase() = default;
        };
        template <class S, class F> struct Binding final : BindingBase
        {
            explicit Binding(F value) : function(std::move(value))
            {
            }
            F function;

            static std::uint32_t Callback(void* data, const GvmValue* arguments, std::size_t count,
                                          GvmValue* output) noexcept
            {
                using Info = Signature<S>;
                if (count != Info::kParameters.size()) {
                    return UINT32_MAX;
                }
                // 例外はC ABIを越えさせない。予期しない例外もホスト失敗へ変換する。
                try {
                    Info::Invoke(static_cast<Binding*>(data)->function, arguments, output,
                                 std::make_index_sequence<Info::kParameters.size()>{});
                    return 0;
                } catch (const HostFailure& failure) {
                    return failure.code == 0 ? UINT32_MAX : failure.code;
                } catch (...) {
                    return UINT32_MAX;
                }
            }
        };
    } // namespace detail

    class Vm;

    // 登録の実体と名前を所有し、VM作成時にまとめて所有権を渡す。
    class Imports
    {
      public:
        Imports() = default;
        Imports(Imports&&) = default;
        Imports& operator=(Imports&&) = default;
        Imports(const Imports&) = delete;
        Imports& operator=(const Imports&) = delete;

        template <class F>
            requires(std::is_pointer_v<F> && std::is_function_v<std::remove_pointer_t<F>>)
        void BindStatic(std::string name, F function)
        {
            if (function == nullptr) {
                throw std::invalid_argument("null host function");
            }
            Add<typename detail::Signature<F>::Type>(std::move(name), function);
        }

        template <class F> void BindLambda(std::string name, F function)
        {
            using S = typename detail::Signature<decltype(&F::operator())>::Type;
            Add<S>(std::move(name), std::move(function));
        }

        // 対象は借用する。オブジェクトはVMより長く生存させる。
        template <class T, class M>
            requires std::is_member_function_pointer_v<M>
        void BindRaw(std::string name, T& object, M method)
        {
            if (method == nullptr) {
                throw std::invalid_argument("null host method");
            }
            using S = typename detail::Signature<M>::Type;
            Add<S>(std::move(name), [&object, method](auto... arguments) -> decltype(auto) {
                return std::invoke(method, object, arguments...);
            });
        }

      private:
        friend class Vm;
        struct Entry
        {
            std::string name;
            std::unique_ptr<detail::BindingBase> binding;
            GvmImport descriptor;
        };
        std::vector<Entry> entries_;

        template <class S, class F> void Add(std::string name, F function)
        {
            using Info = detail::Signature<S>;
            using B = detail::Binding<S, F>;
            auto binding = std::make_unique<B>(std::move(function));
            const auto descriptor = GvmImport{
                nullptr,      name.size(),  1, Info::kParameters.data(), Info::kParameters.size(), Info::kResult,
                &B::Callback, binding.get()};
            entries_.push_back({std::move(name), std::move(binding), descriptor});
        }
    };

    template <class S> class Function;
    template <class R, class... Args> class Function<R(Args...)>
    {
      private:
        friend class Vm;
        explicit Function(GvmExport value) : value_(value)
        {
        }
        GvmExport value_;
    };

    // spanはこのビューの破棄まで有効。VMを先に破棄してはいけない。
    class PoolView
    {
      public:
        ~PoolView()
        {
            if (gvm_release_view(vm_, view_, nullptr) != GVM_OK) {
                std::terminate();
            }
        }
        PoolView(const PoolView&) = delete;
        PoolView& operator=(const PoolView&) = delete;
        PoolView(PoolView&&) = delete;
        PoolView& operator=(PoolView&&) = delete;

        std::size_t size() const noexcept
        {
            return info_.length;
        }
        std::size_t capacity() const noexcept
        {
            return info_.capacity;
        }

        template <class T> std::span<const T> Column(std::string_view field, std::uint32_t component = 0) const
        {
            static_assert(std::same_as<T, std::uint8_t> || std::same_as<T, std::int32_t> ||
                          std::same_as<T, std::uint32_t> || std::same_as<T, float>);
            auto column = GvmColumn{};
            auto error = GvmDiagnostic{};
            detail::Check(gvm_get_pool_column(vm_, view_, field.data(), field.size(), component, &column, &error),
                          error);
            constexpr auto expected = [] {
                if constexpr (std::same_as<T, std::uint8_t>) {
                    return GVM_BOOL;
                }
                else {
                    return detail::TypeTag<T>();
                }
            }();
            if (column.type != expected || column.stride != sizeof(T)) {
                error.present = 1;
                std::memcpy(error.code, "ColumnTypeMismatch", sizeof("ColumnTypeMismatch"));
                throw Error(GVM_INVALID_ARGUMENT, error);
            }
            return {static_cast<const T*>(column.data), static_cast<std::size_t>(column.length)};
        }

      private:
        friend class Vm;
        PoolView(Gvm* vm, std::string_view name) : vm_(vm)
        {
            auto error = GvmDiagnostic{};
            detail::Check(gvm_inspect_pool(vm_, name.data(), name.size(), &view_, &info_, &error), error);
        }
        Gvm* vm_;
        GvmPoolView view_{};
        GvmPoolInfo info_{};
    };

    // 同じスレッドで作成・操作・破棄する。登録はVMより後に解放する。
    class Vm
    {
      public:
        explicit Vm(std::span<const std::uint8_t> bytes, Imports imports = {}, GvmLimits limits = gvm_default_limits())
            : imports_(std::move(imports))
        {
            auto descriptors = std::vector<GvmImport>{};
            descriptors.reserve(imports_.entries_.size());
            for (const auto& entry : imports_.entries_) {
                auto descriptor = entry.descriptor;
                descriptor.name = entry.name.data();
                descriptors.push_back(descriptor);
            }
            auto error = GvmDiagnostic{};
            const auto status = gvm_create(GVM_ABI_VERSION, bytes.data(), bytes.size(), limits, descriptors.data(),
                                           descriptors.size(), &vm_, &error);
            detail::Check(status, error);
        }

        ~Vm()
        {
            if (gvm_destroy(vm_) != GVM_OK) {
                std::terminate();
            }
        }
        Vm(const Vm&) = delete;
        Vm& operator=(const Vm&) = delete;
        Vm(Vm&&) = delete;
        Vm& operator=(Vm&&) = delete;

        template <class S> Function<S> ResolveFunction(std::string_view name) const
        {
            using Info = detail::Signature<S>;
            auto value = GvmExport{};
            auto error = GvmDiagnostic{};
            detail::Check(gvm_resolve_export(vm_, name.data(), name.size(), Info::kParameters.data(),
                                             Info::kParameters.size(), Info::kResult, &value, &error),
                          error);
            return Function<S>(value);
        }

        // 入出力の変換はスタック上。署名・所属VM・状態の検証はC ABIへ共通化する。
        template <class R, class... Args>
        R Call(const Function<R(Args...)>& function, std::type_identity_t<Args>... arguments)
        {
            return CallWithFuel(kFuel, function, arguments...);
        }

        template <class R, class... Args>
        R CallWithFuel(std::uint64_t fuel, const Function<R(Args...)>& function,
                       std::type_identity_t<Args>... arguments)
        {
            const auto values = std::array<GvmValue, sizeof...(Args)>{detail::Encode<Args>(arguments)...};
            auto output = GvmValue{};
            auto error = GvmDiagnostic{};
            detail::Check(gvm_call(vm_, function.value_, values.data(), values.size(), fuel, &output, &error), error);
            if constexpr (std::same_as<R, void> == false) {
                return detail::Decode<R>(output);
            }
        }

        void Reset()
        {
            auto error = GvmDiagnostic{};
            detail::Check(gvm_reset(vm_, &error), error);
        }

        PoolView InspectPool(std::string_view name)
        {
            return PoolView(vm_, name);
        }

        // 借用ハンドル。既存のC APIで診断・統計を照会できる。直接破棄しない。
        Gvm* native_handle() const noexcept
        {
            return vm_;
        }

      private:
        Imports imports_;
        Gvm* vm_ = nullptr;
        static constexpr std::uint64_t kFuel = 1'000'000;
    };
} // namespace gvm
