// SPDX-License-Identifier: GPL-3.0-only
// ASIO のドライバーの関数 (C++ の仮想関数) を、Rust から呼べる C の関数にする。型と値は、すべて ASIO SDK のヘッダー (sdk/) のもの。
//
// ドライバーからの呼び出し (ASIOCallbacks) には、どの相手のものかを示す引数がないので、1 つのプロセスで鳴らすのは 1 つだけ。

#include <windows.h>
#include <objbase.h>
#include <string.h>

#include "iasiodrv.h"

#ifdef FAKE_DRIVER
IASIO *fake_new(const char *options);
#endif

extern "C" {

// ---------------------------------------------------------------- ドライバー → Rust (play.rs)

void drv_on_buffer(long index);
void drv_on_notice(long kind);

enum { NOTICE_RESET = 1, NOTICE_RATE = 2, NOTICE_LATENCY = 4, NOTICE_OVERLOAD = 8 };

static void buffer_switch(long index, ASIOBool) { drv_on_buffer(index); }

static ASIOTime *buffer_switch_time_info(ASIOTime *time, long index, ASIOBool) {
    drv_on_buffer(index);
    return time;
}

static void sample_rate_did_change(ASIOSampleRate) { drv_on_notice(NOTICE_RATE); }

static long asio_message(long selector, long value, void *, double *) {
    switch (selector) {
    case kAsioSelectorSupported:
        switch (value) {
        case kAsioEngineVersion:
        case kAsioResetRequest:
        case kAsioResyncRequest:
        case kAsioLatenciesChanged:
        case kAsioOverload:
            return 1;
        }
        return 0;
    case kAsioEngineVersion:
        return 2;
    case kAsioResetRequest:
        drv_on_notice(NOTICE_RESET);
        return 1;
    case kAsioResyncRequest:
        // 時刻の情報は使わないので、することはない
        return 1;
    case kAsioLatenciesChanged:
        drv_on_notice(NOTICE_LATENCY);
        return 1;
    case kAsioOverload:
        drv_on_notice(NOTICE_OVERLOAD);
        return 1;
    }
    // 大きさだけの変更 (kAsioBufferSizeChange) は受けない (ドライバーは kAsioResetRequest を送る)。時刻の情報 (kAsioSupportsTimeInfo) は使わない
    return 0;
}

static ASIOCallbacks callbacks = {buffer_switch, sample_rate_did_change, asio_message, buffer_switch_time_info};

// ---------------------------------------------------------------- Rust → ドライバー

// 成功は、どちらの値でも 0 にそろえる
static long result(ASIOError e) { return e == ASE_SUCCESS ? ASE_OK : e; }

// ドライバーを作る。戻りは HRESULT
long drv_create(const GUID *clsid, IASIO **out) {
    *out = nullptr;
    return CoCreateInstance(*clsid, nullptr, CLSCTX_INPROC_SERVER, *clsid, (void **)out);
}

#ifdef FAKE_DRIVER
IASIO *drv_fake(const char *options) { return fake_new(options); }
#endif

void drv_release(IASIO *d) { d->Release(); }
int drv_init(IASIO *d, void *window) { return d->init(window) != ASIOFalse; }
// name・text は 256 バイト (SDK の決まりは 32 と 124。守らないドライバーのために、大きめに)
void drv_name(IASIO *d, char *name) { d->getDriverName(name); }
void drv_error(IASIO *d, char *text) { d->getErrorMessage(text); }
long drv_start(IASIO *d) { return result(d->start()); }
long drv_stop(IASIO *d) { return result(d->stop()); }
long drv_channels(IASIO *d, long *in, long *out) { return result(d->getChannels(in, out)); }
long drv_latencies(IASIO *d, long *in, long *out) { return result(d->getLatencies(in, out)); }
long drv_buffer_size(IASIO *d, long *min, long *max, long *preferred, long *step) { return result(d->getBufferSize(min, max, preferred, step)); }
long drv_can_rate(IASIO *d, double rate) { return result(d->canSampleRate(rate)); }
long drv_get_rate(IASIO *d, double *rate) { return result(d->getSampleRate(rate)); }
long drv_set_rate(IASIO *d, double rate) { return result(d->setSampleRate(rate)); }

// 出力のチャンネルの、サンプルの形式 (ASIOSampleType) と名前 (name は 33 バイト)
long drv_output(IASIO *d, long channel, long *type, char *name) {
    ASIOChannelInfo info;
    memset(&info, 0, sizeof info);
    info.channel = channel;
    info.isInput = ASIOFalse;
    long r = result(d->getChannelInfo(&info));
    *type = info.type;
    memcpy(name, info.name, sizeof info.name);
    name[sizeof info.name] = 0;
    return r;
}

enum { MAX_OUTPUTS = 8 };

// 出力 first から count 個のバッファを作る。halves には、出力ごとに 2 つずつ (A・B) 入れる
long drv_create_buffers(IASIO *d, long first, long count, long size, void **halves) {
    ASIOBufferInfo infos[MAX_OUTPUTS];
    if (count < 1 || count > MAX_OUTPUTS) return ASE_InvalidParameter;
    memset(infos, 0, sizeof infos);
    for (long i = 0; i < count; i++) {
        infos[i].isInput = ASIOFalse;
        infos[i].channelNum = first + i;
    }
    long r = result(d->createBuffers(infos, count, size, &callbacks));
    for (long i = 0; i < count; i++) {
        halves[i * 2] = infos[i].buffers[0];
        halves[i * 2 + 1] = infos[i].buffers[1];
    }
    return r;
}

long drv_dispose_buffers(IASIO *d) { return result(d->disposeBuffers()); }
long drv_control_panel(IASIO *d) { return result(d->controlPanel()); }
long drv_output_ready(IASIO *d) { return result(d->outputReady()); }

// 戻り値の意味 (本体とのやり取りで使う言葉)
const char *drv_error_word(long e) {
    switch (e) {
    case ASE_NotPresent: return "not-present";
    case ASE_HWMalfunction: return "malfunction";
    case ASE_InvalidParameter: return "parameter";
    case ASE_InvalidMode: return "mode";
    case ASE_SPNotAdvancing: return "position";
    case ASE_NoClock: return "clock";
    case ASE_NoMemory: return "memory";
    }
    return "other";
}

// サンプルの形式: バイト数・使うビット数・小数か・ビッグエンディアンか。使えないもの (DSD など) なら 0
int drv_format(long type, int *bytes, int *bits, int *is_float, int *big_endian) {
    static const struct { long type; int bytes, bits, is_float, big; } rows[] = {
        {ASIOSTInt16LSB, 2, 16, 0, 0},   {ASIOSTInt24LSB, 3, 24, 0, 0},   {ASIOSTInt32LSB, 4, 32, 0, 0},
        {ASIOSTFloat32LSB, 4, 32, 1, 0}, {ASIOSTFloat64LSB, 8, 64, 1, 0},
        {ASIOSTInt32LSB16, 4, 16, 0, 0}, {ASIOSTInt32LSB18, 4, 18, 0, 0}, {ASIOSTInt32LSB20, 4, 20, 0, 0}, {ASIOSTInt32LSB24, 4, 24, 0, 0},
        {ASIOSTInt16MSB, 2, 16, 0, 1},   {ASIOSTInt24MSB, 3, 24, 0, 1},   {ASIOSTInt32MSB, 4, 32, 0, 1},
        {ASIOSTFloat32MSB, 4, 32, 1, 1}, {ASIOSTFloat64MSB, 8, 64, 1, 1},
        {ASIOSTInt32MSB16, 4, 16, 0, 1}, {ASIOSTInt32MSB18, 4, 18, 0, 1}, {ASIOSTInt32MSB20, 4, 20, 0, 1}, {ASIOSTInt32MSB24, 4, 24, 0, 1},
    };
    for (const auto &r : rows) {
        if (r.type == type) {
            *bytes = r.bytes, *bits = r.bits, *is_float = r.is_float, *big_endian = r.big;
            return 1;
        }
    }
    return 0;
}

} // extern "C"
