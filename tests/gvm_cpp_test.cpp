#include <fstream>
#include <gvm/gvm.hpp>
#include <iterator>
#include <limits>
#include <thread>

namespace
{
    void Require(bool value)
    {
        if (value == false) {
            throw std::runtime_error("C++ binding test failed");
        }
    }

    template <class F> void Rejects(F function, std::string_view code)
    {
        try {
            function();
        } catch (const gvm::Error& error) {
            Require(error.what() == code);
            return;
        }
        throw std::runtime_error("expected gVM failure");
    }

    std::vector<std::uint8_t> Load(const char* path)
    {
        auto input = std::ifstream(path, std::ios::binary);
        Require(input.is_open());
        return {std::istreambuf_iterator<char>(input), std::istreambuf_iterator<char>()};
    }

    bool Boolean(bool value) noexcept
    {
        return value == false;
    }
    struct Host
    {
        std::int32_t Integer(std::int32_t value) const noexcept
        {
            return value;
        }
        std::uint32_t UnsignedInteger(std::uint32_t value)
        {
            return value;
        }
    };

    gvm::Imports Bindings(Host& host, std::int32_t& last, float multiplier = 1)
    {
        auto imports = gvm::Imports{};
        imports.BindStatic("boolean", Boolean);
        imports.BindLambda("vector2", [](gvm::Vec2 value) {
            return value;
        });
        imports.BindLambda("vector3", [](gvm::Vec3 value) {
            return value;
        });
        imports.BindRaw("integer", host, &Host::Integer);
        imports.BindRaw("unsigned_integer", host, &Host::UnsignedInteger);
        // move専用のキャプチャも登録でき、登録表の移動・拡張で参照先が変わらない。
        imports.BindLambda("floating", [factor = std::make_unique<float>(multiplier)](float value) mutable {
            return value * *factor;
        });
        imports.BindLambda("notify", [&last](std::int32_t value) {
            last = value;
        });
        return imports;
    }

    void ScalarCalls(const std::vector<std::uint8_t>& bytes)
    {
        auto host = Host{};
        std::int32_t last = 0;
        auto vm = gvm::Vm(bytes, Bindings(host, last));
        const auto boolean_fn = vm.ResolveFunction<bool(bool)>("bool_value");
        const auto integer_fn = vm.ResolveFunction<std::int32_t(std::int32_t)>("i32_value");
        const auto unsigned_fn = vm.ResolveFunction<std::uint32_t(std::uint32_t)>("u32_value");
        const auto float_fn = vm.ResolveFunction<float(float)>("f32_value");
        const auto send = vm.ResolveFunction<void(std::int32_t)>("send");
        const auto vec2_fn = vm.ResolveFunction<gvm::Vec2(gvm::Vec2)>("vec2_value");
        const auto vec3_fn = vm.ResolveFunction<gvm::Vec3(gvm::Vec3)>("vec3_value");
        const auto v2 = vm.Call(vec2_fn, gvm::Vec2{2.0f, 3.0f});
        const auto v3 = vm.Call(vec3_fn, gvm::Vec3{4.0f, 5.0f, 6.0f});
        Require(v2.x == 4.0f && v2.y == 6.0f);
        Require(v3.x == 5.0f && v3.y == 7.0f && v3.z == 9.0f);
        Rejects(
            [&] {
                vm.Call(vec3_fn, gvm::Vec3{1.0f, 2.0f, std::numeric_limits<float>::infinity()});
            },
            "InvalidArgument");
        Require(vm.Call(boolean_fn, true) == false);
        Require(vm.Call(boolean_fn, false));
        Require(vm.Call(integer_fn, INT32_MIN) == INT32_MIN);
        Require(vm.Call(unsigned_fn, UINT32_MAX) == UINT32_MAX);
        Require(vm.Call(float_fn, -1.25f) == -1.25f);
        vm.Call(send, 17);
        Require(last == 17);

        // 名前・署名・別VMの識別子・予算・スレッド検査を簡易層も維持する。
        Rejects(
            [&] {
                vm.ResolveFunction<void()>("missing");
            },
            "ExportNotFound");
        Rejects(
            [&] {
                vm.ResolveFunction<float(float)>("i32_value");
            },
            "SignatureMismatch");
        auto other = gvm::Vm(bytes, Bindings(host, last));
        Rejects(
            [&] {
                other.Call(integer_fn, 1);
            },
            "InvalidExport");
        Rejects(
            [&] {
                vm.CallWithFuel(0, integer_fn, 1);
            },
            "InvalidFuel");
        auto thread = std::thread([&] {
            try {
                vm.Call(integer_fn, 1);
                Require(false);
            } catch (const gvm::Error& error) {
                Require(error.status() == GVM_WRONG_THREAD);
            }
        });
        thread.join();
        Rejects(
            [&] {
                vm.CallWithFuel(1, integer_fn, 1);
            },
            "FuelExhausted");
        vm.Reset();
        Require(vm.Call(integer_fn, -9) == -9);
        Require(last == 17);

        Rejects(
            [&] {
                auto absent = gvm::Vm(bytes);
            },
            "ImportNotFound");
        auto duplicate = Bindings(host, last);
        duplicate.BindStatic("boolean", Boolean);
        Rejects(
            [&] {
                auto invalid = gvm::Vm(bytes, std::move(duplicate));
            },
            "DuplicateImport");
        auto wrong = gvm::Imports{};
        wrong.BindLambda("boolean", [](float value) {
            return value;
        });
        Rejects(
            [&] {
                auto invalid = gvm::Vm(bytes, std::move(wrong));
            },
            "ImportSignatureMismatch");

        auto invalid_float = gvm::Vm(bytes, Bindings(host, last, std::numeric_limits<float>::infinity()));
        const auto invalid_fn = invalid_float.ResolveFunction<float(float)>("f32_value");
        Rejects(
            [&] {
                invalid_float.Call(invalid_fn, 1.0f);
            },
            "InvalidHostResult");
    }

    void ExceptionsAndLifetime(const std::vector<std::uint8_t>& bytes)
    {
        auto alive = std::make_shared<int>(3);
        const auto weak = std::weak_ptr<int>(alive);
        Gvm* current = nullptr;
        bool fail = false;
        auto imports = gvm::Imports{};
        imports.BindLambda("host_add", [keep = alive, &current, &fail](std::int32_t left, std::int32_t right) {
            Require(gvm_reset(current, nullptr) == GVM_BUSY);
            if (fail) {
                throw std::runtime_error("unexpected host exception");
            }
            return left + right + *keep - 3;
        });
        imports.BindLambda("host_fail", [](std::uint32_t code) {
            throw gvm::HostFailure{code};
        });
        alive.reset();
        {
            auto vm = gvm::Vm(bytes, std::move(imports));
            current = vm.native_handle();
            Require(weak.expired() == false);
            const auto step = vm.ResolveFunction<std::int32_t(std::int32_t)>("step");
            const auto count = vm.ResolveFunction<std::int32_t()>("count");
            const auto host_fail = vm.ResolveFunction<void()>("fail");
            Require(vm.Call(step, 5) == 15);
            Require(vm.Call(step, 2) == 17);
            try {
                vm.Call(host_fail);
                Require(false);
            } catch (const gvm::Error& error) {
                Require(error.what() == std::string_view("HostFailure"));
                Require(error.diagnostic().detail == 42);
                Require(error.diagnostic().line == 17);
            }
            vm.Reset();
            Require(vm.Call(count) == 10);
            fail = true;
            try {
                vm.Call(step, 1);
                Require(false);
            } catch (const gvm::Error& error) {
                Require(error.diagnostic().detail == UINT32_MAX);
            }
        }
        Require(weak.expired());

        // 作成途中でimport不足になっても、移譲したキャプチャを残さない。
        auto retained = std::make_shared<int>(7);
        const auto failed_weak = std::weak_ptr<int>(retained);
        auto incomplete = gvm::Imports{};
        incomplete.BindLambda("host_add", [keep = retained](std::int32_t, std::int32_t) {
            return *keep;
        });
        retained.reset();
        Rejects(
            [&] {
                auto invalid = gvm::Vm(bytes, std::move(incomplete));
            },
            "ImportNotFound");
        Require(failed_weak.expired());
    }

    void ColumnViews(const std::vector<std::uint8_t>& bytes)
    {
        auto vm = gvm::Vm(bytes);
        const auto seed = vm.ResolveFunction<void()>("seed_view");
        vm.Call(seed);
        {
            const auto view = vm.InspectPool("particles");
            Require(view.size() == 1 && view.capacity() == 2);
            const auto x = view.Column<float>("position", 0);
            const auto y = view.Column<float>("position", 1);
            const auto z = view.Column<float>("position", 2);
            Require(x[0] == 1.0f && y[0] == 2.0f && z[0] == 3.0f);
            Require(view.Column<std::uint8_t>("active")[0] == 1);
            Require(view.Column<std::int32_t>("life")[0] == 10);
            Rejects(
                [&] {
                    view.Column<float>("life");
                },
                "ColumnTypeMismatch");
            Rejects(
                [&] {
                    vm.Call(seed);
                },
                "Busy");
            Rejects(
                [&] {
                    vm.Reset();
                },
                "Busy");
            Require(gvm_destroy(vm.native_handle()) == GVM_BUSY);
        }
        vm.Reset();
        const auto empty = vm.InspectPool("particles");
        Require(empty.size() == 0 && empty.Column<float>("position").empty());
    }
} // namespace

int main(int argc, char** argv)
{
    if (argc != 4) {
        return 2;
    }
    ScalarCalls(Load(argv[1]));
    ExceptionsAndLifetime(Load(argv[2]));
    ColumnViews(Load(argv[3]));
}
