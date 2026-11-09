#include <fstream>
#include <gvm/gvm.hpp>
#include <iostream>
#include <iterator>
#include <limits>

struct GameHost
{
    std::uint32_t calls = 0;

    std::int32_t Add(std::int32_t left, std::int32_t right)
    {
        const std::int64_t sum = static_cast<std::int64_t>(left) + right;
        if (sum < std::numeric_limits<std::int32_t>::min() || sum > std::numeric_limits<std::int32_t>::max()) {
            throw gvm::HostFailure{1};
        }
        ++calls;
        return static_cast<std::int32_t>(sum);
    }
};

int main(int argc, char** argv)
{
    try {
        if (argc != 2) {
            throw std::runtime_error("usage: glang_vm_cpp_example MODULE.glbc");
        }
        auto input = std::ifstream(argv[1], std::ios::binary);
        if (input.is_open() == false) {
            throw std::runtime_error("cannot open module");
        }
        const auto bytes =
            std::vector<std::uint8_t>{std::istreambuf_iterator<char>(input), std::istreambuf_iterator<char>()};

        // ホストを先に作り、VMの破棄まで生存させる。型情報と値変換は自動生成する。
        auto host = GameHost{};
        auto imports = gvm::Imports{};
        imports.BindRaw("host_add", host, &GameHost::Add);
        imports.BindLambda("host_fail", [](std::uint32_t code) {
            throw gvm::HostFailure{code};
        });
        auto vm = gvm::Vm(bytes, std::move(imports));

        const auto step = vm.ResolveFunction<std::int32_t(std::int32_t)>("step");
        const auto count = vm.ResolveFunction<std::int32_t()>("count");
        std::cout << "step=" << vm.Call(step, 5) << '\n';
        std::cout << "step=" << vm.Call(step, 2) << '\n';
        vm.Reset();
        std::cout << "reset=" << vm.Call(count) << '\n';
        std::cout << "host_calls=" << host.calls << '\n';
        return 0;
    } catch (const gvm::Error& error) {
        std::cerr << error.what() << ", detail=" << error.diagnostic().detail << '\n';
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
    }
    return 1;
}
