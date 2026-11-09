#include <array>
#include <bit>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <gvm/gvm.h>
#include <gvm/gvm.hpp>
#include <iostream>
#include <limits>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

static_assert(sizeof(GvmValue) == 16 && sizeof(GvmExport) == 16);
static_assert(sizeof(GvmDiagnostic) == 72 && sizeof(GvmStats) == 40);
static_assert(offsetof(GvmImport, callback) == 48 && sizeof(GvmImport) == 64);

namespace
{
    void Require(bool condition, const char* message)
    {
        if (condition == false) {
            throw std::runtime_error(message);
        }
    }

    std::vector<std::uint8_t> ReadModule(const std::filesystem::path& path)
    {
        auto input = std::ifstream(path, std::ios::binary);
        Require(input.is_open(), "cannot open module");
        return {std::istreambuf_iterator<char>(input), std::istreambuf_iterator<char>()};
    }

    struct Instance
    {
        Gvm* pointer = nullptr;
        ~Instance()
        {
            if (pointer != nullptr && gvm_destroy(pointer) != GVM_OK) {
                std::terminate();
            }
        }
        Instance() = default;
        Instance(const Instance&) = delete;
        Instance& operator=(const Instance&) = delete;
    };

    struct Host
    {
        Gvm* vm = nullptr;
        std::uint32_t calls = 0;
        bool throw_exception = false;
    };

    // C++の例外はこの境界で止め、Rustへ渡す前に通常のホスト失敗へ変換する。
    std::uint32_t HostAdd(void* data, const GvmValue* arguments, std::size_t count, GvmValue* output) noexcept
    {
        try {
            auto& host = *static_cast<Host*>(data);
            ++host.calls;
            Require(count == 2, "host arity");
            Require(gvm_reset(host.vm, nullptr) == GVM_BUSY, "callback reentry");
            if (host.throw_exception) {
                throw std::runtime_error("host exception");
            }
            const std::int64_t result = static_cast<std::int64_t>(std::bit_cast<std::int32_t>(arguments[0].words[0])) +
                                        std::bit_cast<std::int32_t>(arguments[1].words[0]);
            if (result < std::numeric_limits<std::int32_t>::min() ||
                result > std::numeric_limits<std::int32_t>::max()) {
                return 1;
            }
            *output = {GVM_I32, {static_cast<std::uint32_t>(result), 0, 0}};
            return 0;
        } catch (...) {
            return 77;
        }
    }

    std::uint32_t HostFail(void* data, const GvmValue* arguments, std::size_t count, GvmValue*) noexcept
    {
        auto& host = *static_cast<Host*>(data);
        ++host.calls;
        return count == 1 ? arguments[0].words[0] : 1;
    }

    GvmExport Resolve(Gvm* vm, const char* name, const std::vector<std::uint32_t>& parameters, std::uint32_t result)
    {
        auto output = GvmExport{};
        Require(gvm_resolve_export(vm, name, std::strlen(name), parameters.data(), parameters.size(), result, &output,
                                   nullptr) == GVM_OK,
                "resolve export");
        return output;
    }

    GvmValue Call(Gvm* vm, GvmExport function, const std::vector<GvmValue>& arguments = {}, std::uint64_t fuel = 10000)
    {
        auto output = GvmValue{};
        Require(gvm_call(vm, function, arguments.data(), arguments.size(), fuel, &output, nullptr) == GVM_OK,
                "call export");
        return output;
    }

    void Exercise(const std::filesystem::path& path, bool trace)
    {
        const auto bytes = ReadModule(path);
        auto host = Host{};
        auto vm = Instance{};
        const auto integer_types = std::array<std::uint32_t, 2>{GVM_I32, GVM_I32};
        const std::uint32_t unsigned_type = GVM_U32;
        const auto imports = std::array{
            GvmImport{"host_add", 8, 1, integer_types.data(), 2, GVM_I32, HostAdd, &host},
            GvmImport{"host_fail", 9, 1, &unsigned_type, 1, GVM_VOID, HostFail, &host},
        };
        Require(gvm_create(1, bytes.data(), bytes.size(), gvm_default_limits(), imports.data(), imports.size(),
                           &vm.pointer, nullptr) == GVM_OK,
                "create VM");
        host.vm = vm.pointer;
        const auto step = Resolve(vm.pointer, "step", {GVM_I32}, GVM_I32);
        const auto count = Resolve(vm.pointer, "count", {}, GVM_I32);
        const auto fail = Resolve(vm.pointer, "fail", {}, GVM_VOID);
        for (const std::uint32_t amount : {5u, 2u}) {
            const auto result = Call(vm.pointer, step, {{GVM_I32, {amount, 0, 0}}});
            Require(result.words[0] == (amount == 5 ? 15u : 17u), "state persistence");
            if (trace) {
                std::cout << "step=" << result.words[0] << '\n';
            }
        }
        const auto total = Call(vm.pointer, count);
        Require(total.words[0] == 17, "count result");
        if (trace) {
            std::cout << "count=" << total.words[0] << '\n';
        }
        auto output = GvmValue{};
        auto error = GvmDiagnostic{};
        Require(gvm_call(vm.pointer, fail, nullptr, 0, 100, &output, &error) == GVM_ERROR, "host failure");
        Require(std::strcmp(error.code, "HostFailure") == 0 && error.detail == 42, "host diagnostic");
        if (trace) {
            std::cout << "fault=" << error.code << ',' << error.detail << ',' << error.line << ',' << error.column
                      << '\n';
        }
        Require(gvm_reset(vm.pointer, nullptr) == GVM_OK, "reset");
        const auto initial = Call(vm.pointer, count);
        Require(initial.words[0] == 10, "reset initial state");
        if (trace) {
            std::cout << "reset=" << initial.words[0] << "\nhost_calls=" << host.calls << '\n';
        }
        if (trace) {
            return;
        }

        // 例外、別スレッド、作成予算の失敗でも境界の規則を維持する。
        host.throw_exception = true;
        const auto argument = GvmValue{GVM_I32, {1, 0, 0}};
        Require(gvm_call(vm.pointer, step, &argument, 1, 100, &output, &error) == GVM_ERROR && error.detail == 77,
                "C++ exception containment");
        auto result = GVM_OK;
        auto worker = std::thread([&] {
            std::uint32_t state = 0;
            result = gvm_get_state(vm.pointer, &state);
        });
        worker.join();
        Require(result == GVM_WRONG_THREAD, "owner thread");
        auto stats = GvmStats{};
        Require(gvm_get_stats(vm.pointer, &stats) == GVM_OK && stats.peak_owned_bytes >= stats.owned_bytes,
                "memory accounting");
        auto limits = gvm_default_limits();
        limits.max_owned_bytes = 1;
        Gvm* rejected = nullptr;
        Require(gvm_create(1, bytes.data(), bytes.size(), limits, imports.data(), imports.size(), &rejected, &error) ==
                        GVM_ERROR &&
                    rejected == nullptr,
                "memory rejection");
    }

    void Scalar(const std::filesystem::path& path)
    {
        const auto bytes = ReadModule(path);
        auto vm = Instance{};
        Require(gvm_create(1, bytes.data(), bytes.size(), gvm_default_limits(), nullptr, 0, &vm.pointer, nullptr) ==
                    GVM_OK,
                "scalar create");
        Require(Call(vm.pointer, Resolve(vm.pointer, "main", {}, GVM_I32), {}, 1'000'000).words[0] == 0,
                "scalar result");
        std::cout << "main returned 0\n";
    }

    // 同じ列順・ビット表現をRust側と照合し、ホストによる変換の違いも検出する。
    void Collections(const std::filesystem::path& path, std::uint32_t dimensions)
    {
        const auto bytes = ReadModule(path);
        auto vm = gvm::Vm(bytes);
        const auto fill = vm.ResolveFunction<bool(std::uint32_t)>("fill");
        const auto step = vm.ResolveFunction<void(float)>("step");
        const auto fail = vm.ResolveFunction<void(float)>("fail");
        const auto count = vm.ResolveFunction<std::uint32_t()>("count");
        Require(vm.Call(fill, 65), "fill collection");
        for (const float dt : {0.0f, 0.5f, 0.5f}) {
            vm.Call(step, dt);
            const auto view = vm.InspectPool("bullets");
            std::uint64_t checksum = 0xcbf29ce484222325;
            for (const auto field : {std::string_view("position"), std::string_view("velocity"),
                                     std::string_view("radius"), std::string_view("life")}) {
                const std::uint32_t components = field == "position" || field == "velocity" ? dimensions : 1;
                for (std::uint32_t component = 0; component < components; ++component) {
                    for (const float value : view.Column<float>(field, component)) {
                        checksum = (checksum ^ std::bit_cast<std::uint32_t>(value)) * 0x100000001b3;
                    }
                }
            }
            std::cout << "pool=" << view.size() << ',' << checksum << '\n';
        }
        try {
            vm.Call(fail, 0.0f);
            Require(false, "expected kernel fault");
        } catch (const gvm::Error& failure) {
            const auto& error = failure.diagnostic();
            std::cout << "fault=" << error.code << ',' << error.detail << ',' << error.line << ',' << error.column
                      << ',' << error.function << ',' << error.instruction << '\n';
        }
        auto stats = GvmStats{};
        auto memory = GvmMemoryStats{};
        Require(gvm_get_stats(vm.native_handle(), &stats) == GVM_OK &&
                    gvm_get_memory_stats(vm.native_handle(), &memory) == GVM_OK,
                "memory report");
        Require(stats.owned_bytes == memory.module_bytes + memory.state_bytes + memory.pool_data_bytes +
                                         memory.pool_removal_bytes + memory.stack_bytes + memory.kernel_bytes +
                                         memory.management_bytes,
                "memory breakdown sum");
        vm.Reset();
        std::cout << "reset=" << vm.Call(count) << '\n';
    }
} // namespace

int main(int argc, char** argv)
{
    try {
        Require(argc >= 3, "usage: test --trace module | --test embedding control minimal");
        if (std::strcmp(argv[1], "--collections") == 0) {
            Require(argc == 4, "expected dimensions");
            Collections(argv[2], static_cast<std::uint32_t>(std::stoul(argv[3])));
            return 0;
        }
        if (std::strcmp(argv[1], "--main") == 0) {
            Scalar(argv[2]);
            return 0;
        }
        const bool trace = std::strcmp(argv[1], "--trace") == 0;
        Exercise(argv[2], trace);
        if (trace == false) {
            Require(argc == 5, "expected three modules");
            Scalar(argv[3]);
            Scalar(argv[4]);
        }
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
