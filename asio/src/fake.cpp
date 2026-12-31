// SPDX-License-Identifier: GPL-3.0-only
// 試験用の、偽のドライバー (デバッグのビルドだけに入る)。音の機器の代わりに、鳴らすはずのものを、そのままファイルに書く。
//
// 「fake:項目=値;項目=値...」という名前で開く (driver.rs)。項目:
//   file      鳴らしたものを書くファイル (使う出力の分を、ドライバーの形式のまま、1 サンプルずつ交互に。続きに足す)
//   times     はじめの音が鳴った時刻を書くファイル (100 ナノ秒。QueryPerformanceCounter から)
//   log       呼ばれたことを書くファイル (init・start・stop・dispose・release を 1 行ずつ)
//   rate      はじめのサンプリングレート (48000)。rates は受け付けるもの (44100,48000,96000)
//   type      サンプルの形式 (ASIOSampleType。18)
//   outs      出力の数 (2)
//   min・max・pref・step   バッファの大きさ (64・2048・256・-1)
//   delay     出力の遅れとして言う値 (はじめはバッファの大きさ = このドライバーの本当の遅れ)
//   speed     進む速さ (1)
//   init・start・buffers=0   それぞれ失敗する
//   crash・stall・reset・change・overload=N   N 回目の切り替えで、落ちる・止まる・作り直しを頼む・レートを変える・遅れを知らせる
//   again=1   作り直すたびに、また頼む
//   pref2     作り直しを頼むとき・設定画面で変える、勧めるバッファの大きさ。rate2 は、変えるレート
//   twice=1   始めに、2 つのバッファを続けて満たす
//   hang=1    止めようとすると返ってこない。hold=1 は、離そうとすると返ってこない
//   load・late=N   読み込むのに (機器をつかんでから)・動かしてから最初の切り替えまでに、N ミリ秒かかる
//   modal=1   設定画面は、閉じるまで返ってこない (画面の外に、小さな窓を出す)。戻り値は、いつも「できない」
//   spawn=N   設定画面の代わりに、N 秒動く別のプログラムを、ハンドルを引き継いで起動する
//   single=名前   ほかのプロセスが同じ名前で開いていると、開けない

#include <windows.h>
#include <objbase.h>
#include <mmsystem.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <atomic>
#include <map>
#include <string>
#include <thread>
#include <vector>

#include "iasiodrv.h"

namespace {

// 作り直しても残るもの (本物では、機器の側にある)
double kept_rate = 0;
long kept_preferred = 0;
bool changed = false;

class Fake final : public IASIO {
    std::map<std::string, std::string> options;
    ULONG count = 1;
    long frames = 0;
    ASIOCallbacks *host = nullptr;
    std::vector<std::vector<unsigned char>> halves[2];
    std::thread thread;
    std::atomic<bool> on{false};
    HANDLE only = nullptr;

    long number(const char *key, long usual) const {
        auto i = options.find(key);
        return i == options.end() ? usual : atol(i->second.c_str());
    }
    std::string text(const char *key, const char *usual) const {
        auto i = options.find(key);
        return i == options.end() ? usual : i->second;
    }
    size_t width() const {
        switch (number("type", ASIOSTInt32LSB)) {
        case ASIOSTInt16LSB: case ASIOSTInt16MSB: return 2;
        case ASIOSTInt24LSB: case ASIOSTInt24MSB: return 3;
        case ASIOSTFloat64LSB: case ASIOSTFloat64MSB: return 8;
        }
        return 4;
    }

    // もう一方の側が、今から鳴る
    void sound(int half, FILE *f) const {
        if (!f) return;
        for (long i = 0; i < frames; i++)
            for (const auto &c : halves[half]) fwrite(&c[i * width()], width(), 1, f);
        fflush(f);
    }

    void tell(double now) const {
        std::string path = text("times", "");
        FILE *f = path.empty() ? nullptr : fopen(path.c_str(), "a");
        if (!f) return;
        fprintf(f, "%lld\n", (long long)(now * 1e7));
        fclose(f);
    }

    void run() {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        timeBeginPeriod(1);
        std::string path = text("file", "");
        FILE *f = path.empty() ? nullptr : fopen(path.c_str(), "ab");
        LARGE_INTEGER unit, begin, now;
        QueryPerformanceFrequency(&unit);
        QueryPerformanceCounter(&begin);
        double each = frames / kept_rate / atof(text("speed", "1").c_str());
        long early = number("twice", 0);
        for (long left = number("late", 0); on && left > 0; left -= 5) Sleep(5);
        QueryPerformanceCounter(&begin);
        for (long n = 0; on; n++) {
            for (;;) {
                QueryPerformanceCounter(&now);
                double left = (n > early ? n - early : 0) * each - double(now.QuadPart - begin.QuadPart) / unit.QuadPart;
                if (left <= 0) break;
                if (left > 0.002) Sleep(1); else YieldProcessor();
            }
            if (n == 0) tell(double(now.QuadPart) / unit.QuadPart);
            bool stall = n == number("stall", -1);
            if (!stall) host->bufferSwitch(n % 2, ASIOTrue);
            sound(1 - n % 2, f);
            if (stall) break;
            if (n == number("crash", -1)) *(volatile int *)nullptr = 1;
            if (n == number("overload", -1)) host->asioMessage(kAsioOverload, 0, nullptr, nullptr);
            if (n == number("reset", -1) && (!changed || number("again", 0))) again();
            if (n == number("change", -1)) {
                kept_rate = number("rate2", 44100);
                host->sampleRateDidChange(kept_rate);
            }
        }
        if (f) fclose(f);
        timeEndPeriod(1);
    }

    void log(const char *what) const {
        std::string path = text("log", "");
        FILE *f = path.empty() ? nullptr : fopen(path.c_str(), "a");
        if (!f) return;
        fprintf(f, "%s\n", what);
        fclose(f);
    }

    static LRESULT CALLBACK window_proc(HWND w, UINT m, WPARAM a, LPARAM b) {
        if (m == WM_DESTROY) PostQuitMessage(0);
        return DefWindowProcA(w, m, a, b);
    }

    // 閉じるまで返ってこない設定画面 (使っている人の画面には出ない所に)
    static void modal() {
        WNDCLASSA c{};
        c.lpfnWndProc = window_proc;
        c.hInstance = GetModuleHandleA(nullptr);
        c.lpszClassName = "ltv_fake_panel";
        RegisterClassA(&c);
        HWND w = CreateWindowExA(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, c.lpszClassName, "Fake", WS_POPUP, -32000, -32000, 10, 10, nullptr, nullptr, c.hInstance, nullptr);
        ShowWindow(w, SW_SHOWNOACTIVATE);
        MSG m;
        while (GetMessageA(&m, nullptr, 0, 0) > 0) {
            TranslateMessage(&m);
            DispatchMessageA(&m);
        }
    }

    static void spawn(long secs) {
        char line[64];
        sprintf_s(line, "ping.exe -n %ld 127.0.0.1", secs + 1);
        STARTUPINFOA s{};
        s.cb = sizeof s;
        PROCESS_INFORMATION p{};
        if (CreateProcessA(nullptr, line, nullptr, nullptr, TRUE, CREATE_NO_WINDOW, nullptr, nullptr, &s, &p)) {
            CloseHandle(p.hThread);
            CloseHandle(p.hProcess);
        }
    }

    void again() {
        changed = true;
        kept_preferred = number("pref2", 512);
        host->asioMessage(kAsioResetRequest, 0, nullptr, nullptr);
    }

public:
    explicit Fake(const char *s) {
        for (std::string rest = s; !rest.empty();) {
            size_t end = rest.find(';'), eq = rest.find('=');
            if (eq != std::string::npos && eq < end) options[rest.substr(0, eq)] = rest.substr(eq + 1, end == std::string::npos ? end : end - eq - 1);
            rest = end == std::string::npos ? "" : rest.substr(end + 1);
        }
        if (kept_rate == 0) kept_rate = number("rate", 48000);
        if (kept_preferred == 0) kept_preferred = number("pref", 256);
    }
    virtual ~Fake() {
        if (only) CloseHandle(only);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **out) override { *out = nullptr; return E_NOINTERFACE; }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++count; }
    ULONG STDMETHODCALLTYPE Release() override {
        ULONG n = --count;
        if (n == 0) {
            log("release");
            if (number("hold", 0)) Sleep(INFINITE);
            delete this;
        }
        return n;
    }

    ASIOBool init(void *) override {
        std::string name = text("single", "");
        if (!name.empty()) {
            only = CreateMutexA(nullptr, FALSE, ("Local\\ltv_fake_" + name).c_str());
            if (GetLastError() == ERROR_ALREADY_EXISTS) return ASIOFalse;
        }
        log("init");
        Sleep(number("load", 0));
        return number("init", 1) ? ASIOTrue : ASIOFalse;
    }
    void getDriverName(char *name) override { strcpy_s(name, 32, "Fake Driver"); }
    long getDriverVersion() override { return 1; }
    // (改行の入った文。CP932 なら「出力」)
    void getErrorMessage(char *s) override { strcpy_s(s, 124, "the fake\r\nrefuses"); }
    ASIOError start() override {
        if (!number("start", 1) || !host) return ASE_HWMalfunction;
        log("start");
        on = true;
        thread = std::thread([this] { run(); });
        return ASE_OK;
    }
    ASIOError stop() override {
        log("stop");
        if (number("hang", 0)) Sleep(INFINITE);
        on = false;
        if (thread.joinable()) thread.join();
        return ASE_OK;
    }
    ASIOError getChannels(long *in, long *out) override { *in = 2; *out = number("outs", 2); return ASE_OK; }
    ASIOError getLatencies(long *in, long *out) override { *in = frames; *out = number("delay", frames); return ASE_OK; }
    ASIOError getBufferSize(long *min, long *max, long *preferred, long *step) override {
        *min = number("min", 64); *max = number("max", 2048); *preferred = kept_preferred; *step = number("step", -1);
        return ASE_OK;
    }
    ASIOError canSampleRate(ASIOSampleRate rate) override {
        std::string all = "," + text("rates", "44100,48000,96000") + ",";
        return all.find("," + std::to_string(long(rate)) + ",") == std::string::npos ? ASE_NoClock : ASE_OK;
    }
    ASIOError getSampleRate(ASIOSampleRate *rate) override { *rate = kept_rate; return ASE_OK; }
    ASIOError setSampleRate(ASIOSampleRate rate) override {
        ASIOError e = canSampleRate(rate);
        if (e == ASE_OK) kept_rate = rate;
        return e;
    }
    ASIOError getClockSources(ASIOClockSource *, long *n) override { *n = 0; return ASE_OK; }
    ASIOError setClockSource(long) override { return ASE_OK; }
    ASIOError getSamplePosition(ASIOSamples *, ASIOTimeStamp *) override { return ASE_SPNotAdvancing; }
    ASIOError getChannelInfo(ASIOChannelInfo *c) override {
        if (c->channel < 0 || c->channel >= number("outs", 2)) return ASE_InvalidParameter;
        c->isActive = ASIOFalse;
        c->channelGroup = 0;
        c->type = number(changed && options.count("type2") ? "type2" : "type", ASIOSTInt32LSB);
        sprintf_s(c->name, "Out %ld", c->channel + 1);
        return ASE_OK;
    }
    ASIOError createBuffers(ASIOBufferInfo *infos, long n, long size, ASIOCallbacks *callbacks) override {
        long min = number("min", 64), max = number("max", 2048);
        if (!number("buffers", 1) || size < min || size > max) return ASE_InvalidMode;
        frames = size;
        host = callbacks;
        for (auto &h : halves) h.assign(n, std::vector<unsigned char>(size * width(), 0xAA));
        for (long i = 0; i < n; i++)
            for (int h = 0; h < 2; h++) infos[i].buffers[h] = halves[h][i].data();
        return ASE_OK;
    }
    ASIOError disposeBuffers() override { log("dispose"); host = nullptr; return ASE_OK; }
    ASIOError controlPanel() override {
        if (number("modal", 0)) {
            modal();
            return ASE_NotPresent;
        }
        if (long secs = number("spawn", 0)) {
            spawn(secs);
            return ASE_OK;
        }
        if (!options.count("pref2") || !host) return ASE_NotPresent;
        again();
        return ASE_OK;
    }
    ASIOError future(long, void *) override { return ASE_InvalidParameter; }
    ASIOError outputReady() override { return ASE_NotPresent; }
};

} // namespace

IASIO *fake_new(const char *options) { return new Fake(options); }
