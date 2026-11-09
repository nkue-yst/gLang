#include <algorithm>
#include <array>
#include <chrono>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <gvm/gvm.hpp>
#include <iostream>
#include <iterator>
#include <stdexcept>

namespace
{
    using Clock = std::chrono::steady_clock;

    // 短い呼出しはまとめて測り、Rust側と同じく1呼出し当たりの時間を出す。
    template <class F> void Measure(std::string_view name, F operation)
    {
        auto samples = std::array<std::int64_t, 100>{};
        for (int sample = -30; sample < 100; ++sample) {
            const auto start = Clock::now();
            for (int i = 0; i < 256; ++i) {
                operation();
            }
            const auto ns = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start).count();
            if (sample >= 0) {
                samples[sample] = ns / 256;
            }
        }
        std::sort(samples.begin(), samples.end());
        std::cout << "{\"case\":\"C4-" << name << "\",\"path\":\"cpp\",\"median_ns\":" << samples[49]
                  << ",\"p95_ns\":" << samples[94] << ",\"warm\":30,\"samples\":100,\"calls_per_sample\":256}\n";
    }
} // namespace

int main(int argc, char** argv)
{
    if (argc != 2) {
        return 1;
    }
    auto input = std::ifstream(std::filesystem::path(argv[1]), std::ios::binary);
    const auto bytes = std::vector<std::uint8_t>{std::istreambuf_iterator<char>(input), {}};
    std::size_t calls = 0;
    auto imports = gvm::Imports{};
    imports.BindLambda("echo", [&calls](std::int32_t value) {
        ++calls;
        return value;
    });
    auto vm = gvm::Vm(bytes, std::move(imports));
    for (const auto* name : {"local", "once", "eight"}) {
        const auto function = vm.ResolveFunction<std::int32_t()>(name);
        Measure(name, [&] {
            if (vm.CallWithFuel(100000000, function) != 7) {
                throw std::runtime_error("unexpected result");
            }
        });
    }
    Measure("view", [&] {
        const auto view = vm.InspectPool("items");
        if (view.Column<std::uint32_t>("id").empty() == false) {
            throw std::runtime_error("unexpected live count");
        }
    });
    return calls == 130 * 256 * 9 ? 0 : 1;
}
