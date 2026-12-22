// Native RD has no window or current OpenGL context. Its SceneTree and Rust
// extension must always run on the same OS thread, from startup to shutdown.
#pragma once
#include <atomic>
#include <condition_variable>
#include <functional>
#include <mutex>
#include <optional>
#include <thread>
#include <type_traits>
#include <vector>

#ifdef MACOS_ENABLED
void polar_autorelease_call(void (*job)(void *), void *data);
#endif

class EngineThread {
    struct Call {
        std::function<void()> run;
        std::vector<std::function<void()>> notifications;
        bool done = false;
    };
    inline static thread_local Call *executing = nullptr;
    std::mutex mutex;
    std::condition_variable changed;
    Call *pending = nullptr;
    bool closing = false;
    std::thread worker;

    void loop() {
        std::unique_lock lock(mutex);
        for (;;) {
            changed.wait(lock, [&] { return pending || closing; });
            if (!pending) return;
            Call *call = pending;
            pending = nullptr;
            changed.notify_all();
            lock.unlock();
            executing = call;
#ifdef MACOS_ENABLED
            polar_autorelease_call([](void *p) { static_cast<Call *>(p)->run(); }, call);
#else
            call->run();
#endif
            executing = nullptr;
            lock.lock();
            call->done = true;
            changed.notify_all();
        }
    }

public:
    EngineThread() : worker([this] { loop(); }) {}
    ~EngineThread() {
        { std::lock_guard lock(mutex); closing = true; }
        changed.notify_all();
        worker.join();
    }
    bool is_owner() const { return executing != nullptr; }
    template<class F> static void notify(F f) {
        if (executing) executing->notifications.emplace_back(std::move(f));
        else f();
    }
    template<class F> auto call(F f) {
        using R = std::invoke_result_t<F>;
        std::conditional_t<std::is_void_v<R>, bool, std::optional<R>> result{};
        Call call{[&] {
            if constexpr (std::is_void_v<R>) f();
            else result.emplace(f());
        }, {}, false};
        {
            std::unique_lock lock(mutex);
            changed.wait(lock, [&] { return pending == nullptr; });
            pending = &call;
            changed.notify_all();
            changed.wait(lock, [&] { return call.done; });
        }
        // Deliver on the original caller, after releasing the engine mailbox.
        for (auto &notify : call.notifications) notify();
        if constexpr (!std::is_void_v<R>) return *result;
    }
};
