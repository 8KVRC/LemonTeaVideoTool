// DirectX 12 で読んだフレーム (NV12 / P010) の縮小 (d3d12_read.rs)。横 (across) と縦 (down) に分けて、CPU で作った重みの表を掛ける。
// KIND: 縦の出力の形。0 = 8 ビットの明るさ、1 = 8 ビットの色差、2 = 10 ビットの明るさ、3 = 10 ビットの色差

#define RS "RootConstants(num32BitConstants=7, b0), DescriptorTable(SRV(t0)), SRV(t1), DescriptorTable(UAV(u0)), UAV(u1)"

cbuffer Job : register(b0) {
    uint2 size;  // 仕事の幅 (縦では 4 バイトの数) と高さ
    uint table;  // 重みの表の中の位置 (バイト)
    uint taps;   // 1 つの出力に足し合わせる数
    int last;    // 元の最後の番号 (はみ出す所は端の画素で埋める)
    uint at;     // 出力の中の位置と、1 行の長さ (バイト)
    uint pitch;
};

// 表: 出力 1 つにつき、元の最初の番号 (整数) と、`taps` 個の重み (足すと 1)
ByteAddressBuffer weights : register(t1);

Texture2DArray<float2> source : register(t0);
RWTexture2D<float2> half_done : register(u0);

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void across(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= size)) return;
    uint p = table + id.x * (taps + 1) * 4;
    int first = asint(weights.Load(p));
    float2 sum = 0;
    for (uint t = 0; t < taps; t++) {
        p += 4;
        sum += source.Load(int4(clamp(first + (int)t, 0, last), id.y, 0, 0)) * asfloat(weights.Load(p));
    }
    half_done[id.xy] = sum;
}

#ifdef KIND
Texture2D<float2> narrowed : register(t0);
RWByteAddressBuffer result : register(u1);

#if KIND == 0
#define EACH 4
#elif KIND == 3
#define EACH 1
#else
#define EACH 2
#endif

uint2 whole(float2 v) {
#if KIND < 2
    return (uint2)(saturate(v) * 255 + 0.5);
#else
    // P010 は 16 ビットの上の 10 ビット: 1 が 65535 / 64
    return min((uint2)(saturate(v) * 1023.984375 + 0.5), 1023) << 6;
#endif
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void down(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= size)) return;
    uint p = table + id.y * (taps + 1) * 4;
    int first = asint(weights.Load(p));
    float2 sum[EACH];
    uint i;
    [unroll] for (i = 0; i < EACH; i++) sum[i] = 0;
    for (uint t = 0; t < taps; t++) {
        p += 4;
        float w = asfloat(weights.Load(p));
        int y = clamp(first + (int)t, 0, last);
        [unroll] for (i = 0; i < EACH; i++) sum[i] += narrowed.Load(int3(id.x * EACH + i, y, 0)) * w;
    }
    // 4 バイトに詰める
    uint o = 0;
    [unroll] for (i = 0; i < EACH; i++) {
        uint2 v = whole(sum[i]);
#if KIND == 0
        o |= v.x << (8 * i);
#elif KIND == 1
        o |= (v.x | v.y << 8) << (16 * i);
#elif KIND == 2
        o |= v.x << (16 * i);
#else
        o |= v.x | v.y << 16;
#endif
    }
    result.Store(at + id.y * pitch + id.x * 4, o);
}
#endif
