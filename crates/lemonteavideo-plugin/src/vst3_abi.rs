//! VST3 の ABI（COM の形の仮想関数表）。VST3 SDK 3.8 の pluginterfaces（MIT、steinbergmedia/vst3_pluginterfaces）の
//! 定義に従って、使う分だけ書いた。PLUGIN_API は Windows で __stdcall（x64 では C と同じ）= "system"
#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

use std::ffi::{c_char, c_void};

pub type tresult = i32;
pub type TUID = [u8; 16];
pub type ParamID = u32;
pub type ParamValue = f64;
pub type TBool = u8;
pub type String128 = [u16; 128];

// 結果の番号と、クラス ID のバイトの並びは、Windows（COM_COMPATIBLE）とほかの OS で違う（SDK の funknown.h）
pub const kResultOk: tresult = 0;
pub const kResultTrue: tresult = 0;
pub const kResultFalse: tresult = 1;
pub const kNoInterface: tresult = if cfg!(windows) { 0x80004002u32 as i32 } else { -1 };
pub const kInvalidArgument: tresult = if cfg!(windows) { 0x80070057u32 as i32 } else { 2 };
pub const kNotImplemented: tresult = if cfg!(windows) { 0x80004001u32 as i32 } else { 3 };

/// DECLARE_CLASS_IID の 4 つの数から、この OS のバイトの並びにする
pub const fn iid(l1: u32, l2: u32, l3: u32, l4: u32) -> TUID {
    let w = windows_iid(l1, l2, l3, l4);
    if cfg!(windows) { w } else { swapped(&w) }
}

/// Windows の並びと、ほかの OS の並び（4 つの数を、上の桁から）を入れ替える（2 回で元に戻る）
const fn swapped(c: &TUID) -> TUID {
    [c[3], c[2], c[1], c[0], c[5], c[4], c[7], c[6], c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]
}

const fn windows_iid(l1: u32, l2: u32, l3: u32, l4: u32) -> TUID {
    [
        l1 as u8,
        (l1 >> 8) as u8,
        (l1 >> 16) as u8,
        (l1 >> 24) as u8,
        (l2 >> 16) as u8,
        (l2 >> 24) as u8,
        l2 as u8,
        (l2 >> 8) as u8,
        (l3 >> 24) as u8,
        (l3 >> 16) as u8,
        (l3 >> 8) as u8,
        l3 as u8,
        (l4 >> 24) as u8,
        (l4 >> 16) as u8,
        (l4 >> 8) as u8,
        l4 as u8,
    ]
}

pub const IID_FUnknown: TUID = iid(0x00000000, 0x00000000, 0xC0000000, 0x00000046);
pub const IID_IPluginBase: TUID = iid(0x22888DDB, 0x156E45AE, 0x8358B348, 0x08190625);
pub const IID_IPluginFactory: TUID = iid(0x7A4D811C, 0x52114A1F, 0xAED9D2EE, 0x0B43BF9F);
pub const IID_IPluginFactory2: TUID = iid(0x0007B650, 0xF24B4C0B, 0xA464EDB9, 0xF00B2ABB);
pub const IID_IPluginFactory3: TUID = iid(0x4555A2AB, 0xC1234E57, 0x9B122910, 0x36878931);
pub const IID_IBStream: TUID = iid(0xC3BF6EA2, 0x30994752, 0x9B6BF990, 0x1EE33E9B);
pub const IID_IComponent: TUID = iid(0xE831FF31, 0xF2D54301, 0x928EBBEE, 0x25697802);
pub const IID_IAudioProcessor: TUID = iid(0x42043F99, 0xB7DA453C, 0xA569E79D, 0x9AAEC33D);
pub const IID_IEditController: TUID = iid(0xDCD7BBE3, 0x7742448D, 0xA874AACC, 0x979C759E);
pub const IID_IComponentHandler: TUID = iid(0x93A0BEA3, 0x0BD045DB, 0x8E890B0C, 0xC1E46AC6);
pub const IID_IConnectionPoint: TUID = iid(0x70A4156F, 0x6E6E4026, 0x989148BF, 0xAA60D8D1);
pub const IID_IMessage: TUID = iid(0x936F033B, 0xC6C047DB, 0xBB0882F8, 0x13C1E613);
pub const IID_IAttributeList: TUID = iid(0x1E5F0AEB, 0xCC7F4533, 0xA2544011, 0x38AD5EE4);
pub const IID_IHostApplication: TUID = iid(0x58E595CC, 0xDB2D4969, 0x8B6AAF8C, 0x36A664E5);
pub const IID_IParameterChanges: TUID = iid(0xA4779663, 0x0BB64A56, 0xB44384A8, 0x466FEB9D);
pub const IID_IParamValueQueue: TUID = iid(0x01263A18, 0xED074F6F, 0x98C9D356, 0x4686F9BA);
pub const IID_IPlugView: TUID = iid(0x5BC32507, 0xD06049EA, 0xA6151B52, 0x2B755B29);
pub const IID_IPlugFrame: TUID = iid(0x367FAF01, 0xAFA94693, 0x8D4DA2A0, 0xED0882A3);
pub const IID_IPlugViewContentScaleSupport: TUID = iid(0x65ED9690, 0x8AC44525, 0x8AADEF7A, 0x72EA703F);
pub const IID_IEventList: TUID = iid(0x3A2C4214, 0x346349FE, 0xB2C4F397, 0xB9695A44);
pub const IID_IMidiMapping: TUID = iid(0xDF0FF9F7, 0x49B74669, 0xB63AB732, 0x7ADBF5E5);
pub const IID_IComponentHandler2: TUID = iid(0xF040B4B3, 0xA36045EC, 0xABCDC045, 0xB4D5A2CC);

pub const kVstAudioEffectClass: &str = "Audio Module Class";
pub const kPlatformTypeHWND: &[u8] = b"HWND\0";

pub const kAudio: i32 = 0;
pub const kEvent: i32 = 1;
pub const kInput: i32 = 0;
pub const kOutput: i32 = 1;
pub const kMain: i32 = 0;
pub const kDefaultActive: u32 = 1 << 0;
pub const kSample32: i32 = 0;
pub const kSample64: i32 = 1;
pub const kRealtime: i32 = 0;
pub const kOffline: i32 = 2;
pub const kSpeakerStereo: u64 = 0x3;
pub const kSpeakerMono: u64 = 1 << 19;

pub const kCanAutomate: i32 = 1 << 0;
pub const kIsReadOnly: i32 = 1 << 1;
pub const kIsList: i32 = 1 << 3;
pub const kIsHidden: i32 = 1 << 4;
pub const kIsProgramChange: i32 = 1 << 15;
pub const kIsBypass: i32 = 1 << 16;

#[repr(C)]
pub struct FUnknownVtbl {
    pub queryInterface: unsafe extern "system" fn(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult,
    pub addRef: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub release: unsafe extern "system" fn(this: *mut c_void) -> u32,
}

#[repr(C)]
pub struct PFactoryInfo {
    pub vendor: [c_char; 64],
    pub url: [c_char; 256],
    pub email: [c_char; 128],
    pub flags: i32,
}

#[repr(C)]
pub struct PClassInfo {
    pub cid: TUID,
    pub cardinality: i32,
    pub category: [c_char; 32],
    pub name: [c_char; 64],
}

#[repr(C)]
pub struct PClassInfo2 {
    pub cid: TUID,
    pub cardinality: i32,
    pub category: [c_char; 32],
    pub name: [c_char; 64],
    pub classFlags: u32,
    pub subCategories: [c_char; 128],
    pub vendor: [c_char; 64],
    pub version: [c_char; 64],
    pub sdkVersion: [c_char; 64],
}

#[repr(C)]
pub struct IPluginFactoryVtbl {
    pub base: FUnknownVtbl,
    pub getFactoryInfo: unsafe extern "system" fn(this: *mut c_void, info: *mut PFactoryInfo) -> tresult,
    pub countClasses: unsafe extern "system" fn(this: *mut c_void) -> i32,
    pub getClassInfo: unsafe extern "system" fn(this: *mut c_void, index: i32, info: *mut PClassInfo) -> tresult,
    pub createInstance: unsafe extern "system" fn(this: *mut c_void, cid: *const c_char, iid: *const c_char, obj: *mut *mut c_void) -> tresult,
}

#[repr(C)]
pub struct IPluginFactory2Vtbl {
    pub base: IPluginFactoryVtbl,
    pub getClassInfo2: unsafe extern "system" fn(this: *mut c_void, index: i32, info: *mut PClassInfo2) -> tresult,
}

#[repr(C)]
pub struct IPluginFactory3Vtbl {
    pub base: IPluginFactory2Vtbl,
    pub getClassInfoUnicode: unsafe extern "system" fn(this: *mut c_void, index: i32, info: *mut c_void) -> tresult,
    pub setHostContext: unsafe extern "system" fn(this: *mut c_void, context: *mut c_void) -> tresult,
}

#[repr(C)]
pub struct IPluginBaseVtbl {
    pub base: FUnknownVtbl,
    pub initialize: unsafe extern "system" fn(this: *mut c_void, context: *mut c_void) -> tresult,
    pub terminate: unsafe extern "system" fn(this: *mut c_void) -> tresult,
}

#[repr(C)]
pub struct BusInfo {
    pub mediaType: i32,
    pub direction: i32,
    pub channelCount: i32,
    pub name: String128,
    pub busType: i32,
    pub flags: u32,
}

#[repr(C)]
pub struct IComponentVtbl {
    pub base: IPluginBaseVtbl,
    pub getControllerClassId: unsafe extern "system" fn(this: *mut c_void, cid: *mut TUID) -> tresult,
    pub setIoMode: unsafe extern "system" fn(this: *mut c_void, mode: i32) -> tresult,
    pub getBusCount: unsafe extern "system" fn(this: *mut c_void, ty: i32, dir: i32) -> i32,
    pub getBusInfo: unsafe extern "system" fn(this: *mut c_void, ty: i32, dir: i32, index: i32, bus: *mut BusInfo) -> tresult,
    pub getRoutingInfo: unsafe extern "system" fn(this: *mut c_void, a: *mut c_void, b: *mut c_void) -> tresult,
    pub activateBus: unsafe extern "system" fn(this: *mut c_void, ty: i32, dir: i32, index: i32, state: TBool) -> tresult,
    pub setActive: unsafe extern "system" fn(this: *mut c_void, state: TBool) -> tresult,
    pub setState: unsafe extern "system" fn(this: *mut c_void, state: *mut c_void) -> tresult,
    pub getState: unsafe extern "system" fn(this: *mut c_void, state: *mut c_void) -> tresult,
}

#[repr(C)]
pub struct ProcessSetup {
    pub processMode: i32,
    pub symbolicSampleSize: i32,
    pub maxSamplesPerBlock: i32,
    pub sampleRate: f64,
}

#[repr(C)]
pub struct AudioBusBuffers {
    pub numChannels: i32,
    pub silenceFlags: u64,
    pub channelBuffers32: *mut *mut f32,
}

#[repr(C)]
pub struct ProcessData {
    pub processMode: i32,
    pub symbolicSampleSize: i32,
    pub numSamples: i32,
    pub numInputs: i32,
    pub numOutputs: i32,
    pub inputs: *mut AudioBusBuffers,
    pub outputs: *mut AudioBusBuffers,
    pub inputParameterChanges: *mut c_void,
    pub outputParameterChanges: *mut c_void,
    pub inputEvents: *mut c_void,
    pub outputEvents: *mut c_void,
    pub processContext: *mut c_void,
}

#[repr(C)]
pub struct IAudioProcessorVtbl {
    pub base: FUnknownVtbl,
    pub setBusArrangements: unsafe extern "system" fn(this: *mut c_void, inputs: *mut u64, num_ins: i32, outputs: *mut u64, num_outs: i32) -> tresult,
    pub getBusArrangement: unsafe extern "system" fn(this: *mut c_void, dir: i32, index: i32, arr: *mut u64) -> tresult,
    pub canProcessSampleSize: unsafe extern "system" fn(this: *mut c_void, size: i32) -> tresult,
    pub getLatencySamples: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub setupProcessing: unsafe extern "system" fn(this: *mut c_void, setup: *mut ProcessSetup) -> tresult,
    pub setProcessing: unsafe extern "system" fn(this: *mut c_void, state: TBool) -> tresult,
    pub process: unsafe extern "system" fn(this: *mut c_void, data: *mut ProcessData) -> tresult,
    pub getTailSamples: unsafe extern "system" fn(this: *mut c_void) -> u32,
}

#[repr(C)]
pub struct ParameterInfo {
    pub id: ParamID,
    pub title: String128,
    pub shortTitle: String128,
    pub units: String128,
    pub stepCount: i32,
    pub defaultNormalizedValue: f64,
    pub unitId: i32,
    pub flags: i32,
}

#[repr(C)]
pub struct IEditControllerVtbl {
    pub base: IPluginBaseVtbl,
    pub setComponentState: unsafe extern "system" fn(this: *mut c_void, state: *mut c_void) -> tresult,
    pub setState: unsafe extern "system" fn(this: *mut c_void, state: *mut c_void) -> tresult,
    pub getState: unsafe extern "system" fn(this: *mut c_void, state: *mut c_void) -> tresult,
    pub getParameterCount: unsafe extern "system" fn(this: *mut c_void) -> i32,
    pub getParameterInfo: unsafe extern "system" fn(this: *mut c_void, index: i32, info: *mut ParameterInfo) -> tresult,
    pub getParamStringByValue: unsafe extern "system" fn(this: *mut c_void, id: ParamID, v: f64, s: *mut u16) -> tresult,
    pub getParamValueByString: unsafe extern "system" fn(this: *mut c_void, id: ParamID, s: *const u16, v: *mut f64) -> tresult,
    pub normalizedParamToPlain: unsafe extern "system" fn(this: *mut c_void, id: ParamID, v: f64) -> f64,
    pub plainParamToNormalized: unsafe extern "system" fn(this: *mut c_void, id: ParamID, v: f64) -> f64,
    pub getParamNormalized: unsafe extern "system" fn(this: *mut c_void, id: ParamID) -> f64,
    pub setParamNormalized: unsafe extern "system" fn(this: *mut c_void, id: ParamID, v: f64) -> tresult,
    pub setComponentHandler: unsafe extern "system" fn(this: *mut c_void, handler: *mut c_void) -> tresult,
    pub createView: unsafe extern "system" fn(this: *mut c_void, name: *const c_char) -> *mut c_void,
}

#[repr(C)]
pub struct IConnectionPointVtbl {
    pub base: FUnknownVtbl,
    pub connect: unsafe extern "system" fn(this: *mut c_void, other: *mut c_void) -> tresult,
    pub disconnect: unsafe extern "system" fn(this: *mut c_void, other: *mut c_void) -> tresult,
    pub notify: unsafe extern "system" fn(this: *mut c_void, msg: *mut c_void) -> tresult,
}

#[repr(C)]
pub struct IBStreamVtbl {
    pub base: FUnknownVtbl,
    pub read: unsafe extern "system" fn(this: *mut c_void, buffer: *mut c_void, n: i32, read: *mut i32) -> tresult,
    pub write: unsafe extern "system" fn(this: *mut c_void, buffer: *mut c_void, n: i32, written: *mut i32) -> tresult,
    pub seek: unsafe extern "system" fn(this: *mut c_void, pos: i64, mode: i32, result: *mut i64) -> tresult,
    pub tell: unsafe extern "system" fn(this: *mut c_void, pos: *mut i64) -> tresult,
}

#[repr(C)]
pub struct IHostApplicationVtbl {
    pub base: FUnknownVtbl,
    pub getName: unsafe extern "system" fn(this: *mut c_void, name: *mut u16) -> tresult,
    pub createInstance: unsafe extern "system" fn(this: *mut c_void, cid: *const TUID, iid: *const TUID, obj: *mut *mut c_void) -> tresult,
}

#[repr(C)]
pub struct IComponentHandlerVtbl {
    pub base: FUnknownVtbl,
    pub beginEdit: unsafe extern "system" fn(this: *mut c_void, id: ParamID) -> tresult,
    pub performEdit: unsafe extern "system" fn(this: *mut c_void, id: ParamID, v: f64) -> tresult,
    pub endEdit: unsafe extern "system" fn(this: *mut c_void, id: ParamID) -> tresult,
    pub restartComponent: unsafe extern "system" fn(this: *mut c_void, flags: i32) -> tresult,
}

#[repr(C)]
pub struct IParameterChangesVtbl {
    pub base: FUnknownVtbl,
    pub getParameterCount: unsafe extern "system" fn(this: *mut c_void) -> i32,
    pub getParameterData: unsafe extern "system" fn(this: *mut c_void, index: i32) -> *mut c_void,
    pub addParameterData: unsafe extern "system" fn(this: *mut c_void, id: *const ParamID, index: *mut i32) -> *mut c_void,
}

#[repr(C)]
pub struct IParamValueQueueVtbl {
    pub base: FUnknownVtbl,
    pub getParameterId: unsafe extern "system" fn(this: *mut c_void) -> ParamID,
    pub getPointCount: unsafe extern "system" fn(this: *mut c_void) -> i32,
    pub getPoint: unsafe extern "system" fn(this: *mut c_void, index: i32, offset: *mut i32, v: *mut f64) -> tresult,
    pub addPoint: unsafe extern "system" fn(this: *mut c_void, offset: i32, v: f64, index: *mut i32) -> tresult,
}

#[repr(C)]
pub struct IMessageVtbl {
    pub base: FUnknownVtbl,
    pub getMessageID: unsafe extern "system" fn(this: *mut c_void) -> *const c_char,
    pub setMessageID: unsafe extern "system" fn(this: *mut c_void, id: *const c_char),
    pub getAttributes: unsafe extern "system" fn(this: *mut c_void) -> *mut c_void,
}

#[repr(C)]
pub struct IAttributeListVtbl {
    pub base: FUnknownVtbl,
    pub setInt: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, v: i64) -> tresult,
    pub getInt: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, v: *mut i64) -> tresult,
    pub setFloat: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, v: f64) -> tresult,
    pub getFloat: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, v: *mut f64) -> tresult,
    pub setString: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, s: *const u16) -> tresult,
    pub getString: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, s: *mut u16, size: u32) -> tresult,
    pub setBinary: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, d: *const c_void, size: u32) -> tresult,
    pub getBinary: unsafe extern "system" fn(this: *mut c_void, id: *const c_char, d: *mut *const c_void, size: *mut u32) -> tresult,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ViewRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub struct IPlugViewVtbl {
    pub base: FUnknownVtbl,
    pub isPlatformTypeSupported: unsafe extern "system" fn(this: *mut c_void, ty: *const c_char) -> tresult,
    pub attached: unsafe extern "system" fn(this: *mut c_void, parent: *mut c_void, ty: *const c_char) -> tresult,
    pub removed: unsafe extern "system" fn(this: *mut c_void) -> tresult,
    pub onWheel: unsafe extern "system" fn(this: *mut c_void, d: f32) -> tresult,
    pub onKeyDown: unsafe extern "system" fn(this: *mut c_void, key: u16, code: i16, mods: i16) -> tresult,
    pub onKeyUp: unsafe extern "system" fn(this: *mut c_void, key: u16, code: i16, mods: i16) -> tresult,
    pub getSize: unsafe extern "system" fn(this: *mut c_void, r: *mut ViewRect) -> tresult,
    pub onSize: unsafe extern "system" fn(this: *mut c_void, r: *mut ViewRect) -> tresult,
    pub onFocus: unsafe extern "system" fn(this: *mut c_void, s: TBool) -> tresult,
    pub setFrame: unsafe extern "system" fn(this: *mut c_void, frame: *mut c_void) -> tresult,
    pub canResize: unsafe extern "system" fn(this: *mut c_void) -> tresult,
    pub checkSizeConstraint: unsafe extern "system" fn(this: *mut c_void, r: *mut ViewRect) -> tresult,
}

#[repr(C)]
pub struct IPlugFrameVtbl {
    pub base: FUnknownVtbl,
    pub resizeView: unsafe extern "system" fn(this: *mut c_void, view: *mut c_void, r: *mut ViewRect) -> tresult,
}

// --- 音源（音符のイベント）と、曲の位置。64 ビットの Windows では 16 バイト境界の詰め方なので、C のままの並び ---

pub const kNoteOnEvent: u16 = 0;
pub const kNoteOffEvent: u16 = 1;
pub const kPolyPressureEvent: u16 = 3;
pub const kNoteExpressionValueEvent: u16 = 4;
/// 今弾いた音（録ってあるものではない）
pub const kIsLive: u16 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NoteOnEvent {
    pub channel: i16,
    pub pitch: i16,
    /// セント
    pub tuning: f32,
    pub velocity: f32,
    pub length: i32,
    pub noteId: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NoteOffEvent {
    pub channel: i16,
    pub pitch: i16,
    pub velocity: f32,
    pub noteId: i32,
    pub tuning: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union EventData {
    pub noteOn: NoteOnEvent,
    pub noteOff: NoteOffEvent,
    /// 使わない種類の分の大きさ（NoteExpressionTextEvent: u32 x 3 と、文字の場所）
    pub other: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Event {
    pub busIndex: i32,
    pub sampleOffset: i32,
    pub ppqPosition: f64,
    pub flags: u16,
    pub ty: u16,
    pub data: EventData,
}

#[repr(C)]
pub struct IEventListVtbl {
    pub base: FUnknownVtbl,
    pub getEventCount: unsafe extern "system" fn(this: *mut c_void) -> i32,
    pub getEvent: unsafe extern "system" fn(this: *mut c_void, index: i32, e: *mut Event) -> tresult,
    pub addEvent: unsafe extern "system" fn(this: *mut c_void, e: *mut Event) -> tresult,
}

pub const kPlaying: u32 = 1 << 1;
pub const kCycleActive: u32 = 1 << 2;
pub const kProjectTimeMusicValid: u32 = 1 << 9;
pub const kTempoValid: u32 = 1 << 10;
pub const kBarPositionValid: u32 = 1 << 11;
pub const kCycleValid: u32 = 1 << 12;
pub const kTimeSigValid: u32 = 1 << 13;
pub const kContTimeValid: u32 = 1 << 17;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Chord {
    pub keyNote: u8,
    pub rootNote: u8,
    pub chordMask: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FrameRate {
    pub framesPerSecond: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ProcessContext {
    pub state: u32,
    pub sampleRate: f64,
    pub projectTimeSamples: i64,
    pub systemTime: i64,
    pub continousTimeSamples: i64,
    pub projectTimeMusic: f64,
    pub barPositionMusic: f64,
    pub cycleStartMusic: f64,
    pub cycleEndMusic: f64,
    pub tempo: f64,
    pub timeSigNumerator: i32,
    pub timeSigDenominator: i32,
    pub chord: Chord,
    pub smpteOffsetSubframes: i32,
    pub frameRate: FrameRate,
    pub samplesToNextClock: i32,
}

pub const kAfterTouch: i16 = 128;
pub const kPitchBend: i16 = 129;

#[repr(C)]
pub struct IMidiMappingVtbl {
    pub base: FUnknownVtbl,
    pub getMidiControllerAssignment: unsafe extern "system" fn(this: *mut c_void, bus: i32, channel: i16, controller: i16, id: *mut ParamID) -> tresult,
}

#[repr(C)]
pub struct IComponentHandler2Vtbl {
    pub base: FUnknownVtbl,
    pub setDirty: unsafe extern "system" fn(this: *mut c_void, state: TBool) -> tresult,
    pub requestOpenEditor: unsafe extern "system" fn(this: *mut c_void, name: *const c_char) -> tresult,
    pub startGroupEdit: unsafe extern "system" fn(this: *mut c_void) -> tresult,
    pub finishGroupEdit: unsafe extern "system" fn(this: *mut c_void) -> tresult,
}

#[repr(C)]
pub struct IPlugViewContentScaleSupportVtbl {
    pub base: FUnknownVtbl,
    pub setContentScaleFactor: unsafe extern "system" fn(this: *mut c_void, factor: f32) -> tresult,
}

/// COM の形のオブジェクトの仮想関数表を引く
pub unsafe fn vtbl<'a, T>(obj: *mut c_void) -> &'a T {
    unsafe { &**(obj as *mut *const T) }
}

/// String128 などの UTF-16 の文字列
pub fn utf16(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

/// プロジェクトなどに書くクラス ID。どの OS でも Windows の並びにする（同じプラグインを、別の OS で開いても見つけられるように）
pub fn cid_hex(c: &TUID) -> String {
    let c = if cfg!(windows) { *c } else { swapped(c) };
    c.iter().map(|b| format!("{b:02X}")).collect()
}

pub fn cid_from_hex(s: &str) -> Option<TUID> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(if cfg!(windows) { out } else { swapped(&out) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 書く ID は、どの OS でも同じ（ここに書いた文字は、Windows の版が今までに保存したもの）
    #[test]
    fn a_class_id_is_written_the_same_on_every_os() {
        let c = iid(0x01020304, 0x05060708, 0x090A0B0C, 0x0D0E0F10);
        assert_eq!(cid_hex(&c), "0403020106050807090A0B0C0D0E0F10");
        assert_eq!(cid_from_hex(&cid_hex(&c)), Some(c));
        assert_eq!(windows_iid(0x01020304, 0x05060708, 0x090A0B0C, 0x0D0E0F10), [4, 3, 2, 1, 6, 5, 8, 7, 9, 10, 11, 12, 13, 14, 15, 16]);
        assert_eq!(swapped(&windows_iid(0x01020304, 0x05060708, 0x090A0B0C, 0x0D0E0F10)), std::array::from_fn(|i| i as u8 + 1));
    }
}
