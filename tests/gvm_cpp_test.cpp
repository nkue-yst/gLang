#include <fstream>
#include <gvm/gvm.hpp>
#include <iterator>
#include <limits>
#include <thread>

namespace
{
    void require(bool value)
    {
        if (value == false) {
            throw std::runtime_error("C++ binding test failed");
        }
    }

    template <class F> void rejects(F function, std::string_view code)
    {
        try {
            function();
        } catch (const gvm::Error& error) {
            require(error.what() == code);
            return;
        }
        throw std::runtime_error("expected gVM failure");
    }

    std::vector<std::uint8_t> load(const char* path)
    {
        auto input = std::ifstream(path, std::ios::binary);
        require(input.is_open());
        return {std::istreambuf_iterator<char>(input), std::istreambuf_iterator<char>()};
    }

    bool boolean(bool value) noexcept
    {
        return value == false;
    }
    struct Host
    {
        std::int32_t integer(std::int32_t value) const noexcept
        {
            return value;
        }
        std::uint32_t unsigned_integer(std::uint32_t value)
        {
            return value;
        }
    };

    gvm::Imports bindings(Host& host, std::int32_t& last, float multiplier = 1)
    {
        auto imports = gvm::Imports{};
        imports.bind_static("boolean", boolean);
        imports.bind_lambda("vector2", [](gvm::Vec2 value) {
            return value;
        });
        imports.bind_lambda("vector3", [](gvm::Vec3 value) {
            return value;
        });
        imports.bind_raw("integer", host, &Host::integer);
        imports.bind_raw("unsigned_integer", host, &Host::unsigned_integer);
        // move専用のキャプチャも登録でき、登録表の移動・拡張で参照先が変わらない。
        imports.bind_lambda("floating", [factor = std::make_unique<float>(multiplier)](float value) mutable {
            return value * *factor;
        });
        imports.bind_lambda("notify", [&last](std::int32_t value) {
            last = value;
        });
        return imports;
    }

    void scalar_calls(const std::vector<std::uint8_t>& bytes)
    {
        auto host = Host{};
        std::int32_t last = 0;
        auto vm = gvm::Vm(bytes, bindings(host, last));
        const auto boolean_fn = vm.function<bool(bool)>("bool_value");
        const auto integer_fn = vm.function<std::int32_t(std::int32_t)>("i32_value");
        const auto unsigned_fn = vm.function<std::uint32_t(std::uint32_t)>("u32_value");
        const auto float_fn = vm.function<float(float)>("f32_value");
        const auto send = vm.function<void(std::int32_t)>("send");
        const auto vec2_fn = vm.function<gvm::Vec2(gvm::Vec2)>("vec2_value");
        const auto vec3_fn = vm.function<gvm::Vec3(gvm::Vec3)>("vec3_value");
        const auto v2 = vm.call(vec2_fn, gvm::Vec2{2.0f, 3.0f});
        const auto v3 = vm.call(vec3_fn, gvm::Vec3{4.0f, 5.0f, 6.0f});
        require(v2.x == 4.0f && v2.y == 6.0f);
        require(v3.x == 5.0f && v3.y == 7.0f && v3.z == 9.0f);
        rejects(
            [&] {
                vm.call(vec3_fn, gvm::Vec3{1.0f, 2.0f, std::numeric_limits<float>::infinity()});
            },
            "InvalidArgument");
        require(vm.call(boolean_fn, true) == false);
        require(vm.call(boolean_fn, false));
        require(vm.call(integer_fn, INT32_MIN) == INT32_MIN);
        require(vm.call(unsigned_fn, UINT32_MAX) == UINT32_MAX);
        require(vm.call(float_fn, -1.25f) == -1.25f);
        vm.call(send, 17);
        require(last == 17);

        // 名前・署名・別VMの識別子・予算・スレッド検査を簡易層も維持する。
        rejects(
            [&] {
                vm.function<void()>("missing");
            },
            "ExportNotFound");
        rejects(
            [&] {
                vm.function<float(float)>("i32_value");
            },
            "SignatureMismatch");
        auto other = gvm::Vm(bytes, bindings(host, last));
        rejects(
            [&] {
                other.call(integer_fn, 1);
            },
            "InvalidExport");
        rejects(
            [&] {
                vm.call_with_fuel(0, integer_fn, 1);
            },
            "InvalidFuel");
        auto thread = std::thread([&] {
            try {
                vm.call(integer_fn, 1);
                require(false);
            } catch (const gvm::Error& error) {
                require(error.status() == GVM_WRONG_THREAD);
            }
        });
        thread.join();
        rejects(
            [&] {
                vm.call_with_fuel(1, integer_fn, 1);
            },
            "FuelExhausted");
        vm.reset();
        require(vm.call(integer_fn, -9) == -9);
        require(last == 17);

        rejects(
            [&] {
                auto absent = gvm::Vm(bytes);
            },
            "ImportNotFound");
        auto duplicate = bindings(host, last);
        duplicate.bind_static("boolean", boolean);
        rejects(
            [&] {
                auto invalid = gvm::Vm(bytes, std::move(duplicate));
            },
            "DuplicateImport");
        auto wrong = gvm::Imports{};
        wrong.bind_lambda("boolean", [](float value) {
            return value;
        });
        rejects(
            [&] {
                auto invalid = gvm::Vm(bytes, std::move(wrong));
            },
            "ImportSignatureMismatch");

        auto invalid_float = gvm::Vm(bytes, bindings(host, last, std::numeric_limits<float>::infinity()));
        const auto invalid_fn = invalid_float.function<float(float)>("f32_value");
        rejects(
            [&] {
                invalid_float.call(invalid_fn, 1.0f);
            },
            "InvalidHostResult");
    }

    void exceptions_and_lifetime(const std::vector<std::uint8_t>& bytes)
    {
        auto alive = std::make_shared<int>(3);
        const auto weak = std::weak_ptr<int>(alive);
        Gvm* current = nullptr;
        bool fail = false;
        auto imports = gvm::Imports{};
        imports.bind_lambda("host_add", [keep = alive, &current, &fail](std::int32_t left, std::int32_t right) {
            require(gvm_reset(current, nullptr) == GVM_BUSY);
            if (fail) {
                throw std::runtime_error("unexpected host exception");
            }
            return left + right + *keep - 3;
        });
        imports.bind_lambda("host_fail", [](std::uint32_t code) {
            throw gvm::HostFailure{code};
        });
        alive.reset();
        {
            auto vm = gvm::Vm(bytes, std::move(imports));
            current = vm.native_handle();
            require(weak.expired() == false);
            const auto step = vm.function<std::int32_t(std::int32_t)>("step");
            const auto count = vm.function<std::int32_t()>("count");
            const auto host_fail = vm.function<void()>("fail");
            require(vm.call(step, 5) == 15);
            require(vm.call(step, 2) == 17);
            try {
                vm.call(host_fail);
                require(false);
            } catch (const gvm::Error& error) {
                require(error.what() == std::string_view("HostFailure"));
                require(error.diagnostic().detail == 42);
                require(error.diagnostic().line == 17);
            }
            vm.reset();
            require(vm.call(count) == 10);
            fail = true;
            try {
                vm.call(step, 1);
                require(false);
            } catch (const gvm::Error& error) {
                require(error.diagnostic().detail == UINT32_MAX);
            }
        }
        require(weak.expired());

        // 作成途中でimport不足になっても、移譲したキャプチャを残さない。
        auto retained = std::make_shared<int>(7);
        const auto failed_weak = std::weak_ptr<int>(retained);
        auto incomplete = gvm::Imports{};
        incomplete.bind_lambda("host_add", [keep = retained](std::int32_t, std::int32_t) {
            return *keep;
        });
        retained.reset();
        rejects(
            [&] {
                auto invalid = gvm::Vm(bytes, std::move(incomplete));
            },
            "ImportNotFound");
        require(failed_weak.expired());
    }

    void column_views(const std::vector<std::uint8_t>& bytes)
    {
        auto vm = gvm::Vm(bytes);
        const auto seed = vm.function<void()>("seed_view");
        vm.call(seed);
        {
            const auto view = vm.inspect_pool("particles");
            require(view.size() == 1 && view.capacity() == 2);
            const auto x = view.column<float>("position", 0);
            const auto y = view.column<float>("position", 1);
            const auto z = view.column<float>("position", 2);
            require(x[0] == 1.0f && y[0] == 2.0f && z[0] == 3.0f);
            require(view.column<std::uint8_t>("active")[0] == 1);
            require(view.column<std::int32_t>("life")[0] == 10);
            rejects(
                [&] {
                    view.column<float>("life");
                },
                "ColumnTypeMismatch");
            rejects(
                [&] {
                    vm.call(seed);
                },
                "Busy");
            rejects(
                [&] {
                    vm.reset();
                },
                "Busy");
            require(gvm_destroy(vm.native_handle()) == GVM_BUSY);
        }
        vm.reset();
        const auto empty = vm.inspect_pool("particles");
        require(empty.size() == 0 && empty.column<float>("position").empty());
    }
} // namespace

int main(int argc, char** argv)
{
    if (argc != 4) {
        return 2;
    }
    scalar_calls(load(argv[1]));
    exceptions_and_lifetime(load(argv[2]));
    column_views(load(argv[3]));
}
