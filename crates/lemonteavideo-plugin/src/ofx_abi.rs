//! OpenFX の C ABI の型と文字列（OpenFX のヘッダー（BSD-3、AcademySoftwareFoundation/openfx）の定義に従って書いた）。
//! std だけに依存する（試験用のプラグイン `lemonteavideo-plugin-testkit` も `#[path]` で使う）
#![allow(non_camel_case_types, non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_void};

pub type OfxStatus = c_int;
pub type OfxPropertySetHandle = *mut c_void;
pub type OfxImageEffectHandle = *mut c_void;
pub type OfxImageClipHandle = *mut c_void;
pub type OfxParamSetHandle = *mut c_void;
pub type OfxParamHandle = *mut c_void;
pub type OfxImageMemoryHandle = *mut c_void;
pub type OfxMutexHandle = *mut c_void;
pub type OfxTime = f64;

pub const kOfxStatOK: OfxStatus = 0;
pub const kOfxStatFailed: OfxStatus = 1;
pub const kOfxStatErrFatal: OfxStatus = 2;
pub const kOfxStatErrUnknown: OfxStatus = 3;
pub const kOfxStatErrMissingHostFeature: OfxStatus = 4;
pub const kOfxStatErrUnsupported: OfxStatus = 5;
pub const kOfxStatErrExists: OfxStatus = 6;
pub const kOfxStatErrFormat: OfxStatus = 7;
pub const kOfxStatErrMemory: OfxStatus = 8;
pub const kOfxStatErrBadHandle: OfxStatus = 9;
pub const kOfxStatErrBadIndex: OfxStatus = 10;
pub const kOfxStatErrValue: OfxStatus = 11;
pub const kOfxStatReplyYes: OfxStatus = 12;
pub const kOfxStatReplyNo: OfxStatus = 13;
pub const kOfxStatReplyDefault: OfxStatus = 14;

#[repr(C)]
pub struct OfxHost {
    pub host: OfxPropertySetHandle,
    pub fetchSuite: Option<unsafe extern "C" fn(host: OfxPropertySetHandle, name: *const c_char, version: c_int) -> *const c_void>,
}

pub type OfxPluginEntryPoint = unsafe extern "C" fn(action: *const c_char, handle: *const c_void, in_args: OfxPropertySetHandle, out_args: OfxPropertySetHandle) -> OfxStatus;

#[repr(C)]
pub struct OfxPlugin {
    pub pluginApi: *const c_char,
    pub apiVersion: c_int,
    pub pluginIdentifier: *const c_char,
    pub pluginVersionMajor: c_uint,
    pub pluginVersionMinor: c_uint,
    pub setHost: Option<unsafe extern "C" fn(host: *mut OfxHost)>,
    pub mainEntry: Option<OfxPluginEntryPoint>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OfxRectD {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OfxRectI {
    pub x1: c_int,
    pub y1: c_int,
    pub x2: c_int,
    pub y2: c_int,
}

#[repr(C)]
pub struct OfxPropertySuiteV1 {
    pub propSetPointer: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut c_void) -> OfxStatus,
    pub propSetString: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *const c_char) -> OfxStatus,
    pub propSetDouble: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, f64) -> OfxStatus,
    pub propSetInt: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, c_int) -> OfxStatus,
    pub propSetPointerN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *const *mut c_void) -> OfxStatus,
    pub propSetStringN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *const *const c_char) -> OfxStatus,
    pub propSetDoubleN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *const f64) -> OfxStatus,
    pub propSetIntN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *const c_int) -> OfxStatus,
    pub propGetPointer: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut *mut c_void) -> OfxStatus,
    pub propGetString: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut *mut c_char) -> OfxStatus,
    pub propGetDouble: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut f64) -> OfxStatus,
    pub propGetInt: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut c_int) -> OfxStatus,
    pub propGetPointerN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut *mut c_void) -> OfxStatus,
    pub propGetStringN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut *mut c_char) -> OfxStatus,
    pub propGetDoubleN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut f64) -> OfxStatus,
    pub propGetIntN: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, c_int, *mut c_int) -> OfxStatus,
    pub propReset: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char) -> OfxStatus,
    pub propGetDimension: unsafe extern "C" fn(OfxPropertySetHandle, *const c_char, *mut c_int) -> OfxStatus,
}

#[repr(C)]
pub struct OfxImageEffectSuiteV1 {
    pub getPropertySet: unsafe extern "C" fn(OfxImageEffectHandle, *mut OfxPropertySetHandle) -> OfxStatus,
    pub getParamSet: unsafe extern "C" fn(OfxImageEffectHandle, *mut OfxParamSetHandle) -> OfxStatus,
    pub clipDefine: unsafe extern "C" fn(OfxImageEffectHandle, *const c_char, *mut OfxPropertySetHandle) -> OfxStatus,
    pub clipGetHandle: unsafe extern "C" fn(OfxImageEffectHandle, *const c_char, *mut OfxImageClipHandle, *mut OfxPropertySetHandle) -> OfxStatus,
    pub clipGetPropertySet: unsafe extern "C" fn(OfxImageClipHandle, *mut OfxPropertySetHandle) -> OfxStatus,
    pub clipGetImage: unsafe extern "C" fn(OfxImageClipHandle, OfxTime, *const OfxRectD, *mut OfxPropertySetHandle) -> OfxStatus,
    pub clipReleaseImage: unsafe extern "C" fn(OfxPropertySetHandle) -> OfxStatus,
    pub clipGetRegionOfDefinition: unsafe extern "C" fn(OfxImageClipHandle, OfxTime, *mut OfxRectD) -> OfxStatus,
    pub abort: unsafe extern "C" fn(OfxImageEffectHandle) -> c_int,
    pub imageMemoryAlloc: unsafe extern "C" fn(OfxImageEffectHandle, usize, *mut OfxImageMemoryHandle) -> OfxStatus,
    pub imageMemoryFree: unsafe extern "C" fn(OfxImageMemoryHandle) -> OfxStatus,
    pub imageMemoryLock: unsafe extern "C" fn(OfxImageMemoryHandle, *mut *mut c_void) -> OfxStatus,
    pub imageMemoryUnlock: unsafe extern "C" fn(OfxImageMemoryHandle) -> OfxStatus,
}

/// 値のスイート。値を読む・書く関数は C の可変長引数（読むのはポインター、書くのは値。色・2D は成分の数だけ）
#[repr(C)]
pub struct OfxParameterSuiteV1 {
    pub paramDefine: unsafe extern "C" fn(OfxParamSetHandle, *const c_char, *const c_char, *mut OfxPropertySetHandle) -> OfxStatus,
    pub paramGetHandle: unsafe extern "C" fn(OfxParamSetHandle, *const c_char, *mut OfxParamHandle, *mut OfxPropertySetHandle) -> OfxStatus,
    pub paramSetGetPropertySet: unsafe extern "C" fn(OfxParamSetHandle, *mut OfxPropertySetHandle) -> OfxStatus,
    pub paramGetPropertySet: unsafe extern "C" fn(OfxParamHandle, *mut OfxPropertySetHandle) -> OfxStatus,
    pub paramGetValue: unsafe extern "C" fn(OfxParamHandle, ...) -> OfxStatus,
    pub paramGetValueAtTime: unsafe extern "C" fn(OfxParamHandle, OfxTime, ...) -> OfxStatus,
    pub paramGetDerivative: unsafe extern "C" fn(OfxParamHandle, OfxTime, ...) -> OfxStatus,
    pub paramGetIntegral: unsafe extern "C" fn(OfxParamHandle, OfxTime, OfxTime, ...) -> OfxStatus,
    pub paramSetValue: unsafe extern "C" fn(OfxParamHandle, ...) -> OfxStatus,
    pub paramSetValueAtTime: unsafe extern "C" fn(OfxParamHandle, OfxTime, ...) -> OfxStatus,
    pub paramGetNumKeys: unsafe extern "C" fn(OfxParamHandle, *mut c_uint) -> OfxStatus,
    pub paramGetKeyTime: unsafe extern "C" fn(OfxParamHandle, c_uint, *mut OfxTime) -> OfxStatus,
    pub paramGetKeyIndex: unsafe extern "C" fn(OfxParamHandle, OfxTime, c_int, *mut c_int) -> OfxStatus,
    pub paramDeleteKey: unsafe extern "C" fn(OfxParamHandle, OfxTime) -> OfxStatus,
    pub paramDeleteAllKeys: unsafe extern "C" fn(OfxParamHandle) -> OfxStatus,
    pub paramCopy: unsafe extern "C" fn(OfxParamHandle, OfxParamHandle, OfxTime, *const c_void) -> OfxStatus,
    pub paramEditBegin: unsafe extern "C" fn(OfxParamSetHandle, *const c_char) -> OfxStatus,
    pub paramEditEnd: unsafe extern "C" fn(OfxParamSetHandle) -> OfxStatus,
}

#[repr(C)]
pub struct OfxMemorySuiteV1 {
    pub memoryAlloc: unsafe extern "C" fn(*mut c_void, usize, *mut *mut c_void) -> OfxStatus,
    pub memoryFree: unsafe extern "C" fn(*mut c_void) -> OfxStatus,
}

pub type OfxThreadFunctionV1 = unsafe extern "C" fn(thread_index: c_uint, thread_max: c_uint, arg: *mut c_void);

#[repr(C)]
pub struct OfxMultiThreadSuiteV1 {
    pub multiThread: unsafe extern "C" fn(OfxThreadFunctionV1, c_uint, *mut c_void) -> OfxStatus,
    pub multiThreadNumCPUs: unsafe extern "C" fn(*mut c_uint) -> OfxStatus,
    pub multiThreadIndex: unsafe extern "C" fn(*mut c_uint) -> OfxStatus,
    pub multiThreadIsSpawnedThread: unsafe extern "C" fn() -> c_int,
    pub mutexCreate: unsafe extern "C" fn(*mut OfxMutexHandle, c_int) -> OfxStatus,
    pub mutexDestroy: unsafe extern "C" fn(OfxMutexHandle) -> OfxStatus,
    pub mutexLock: unsafe extern "C" fn(OfxMutexHandle) -> OfxStatus,
    pub mutexUnLock: unsafe extern "C" fn(OfxMutexHandle) -> OfxStatus,
    pub mutexTryLock: unsafe extern "C" fn(OfxMutexHandle) -> OfxStatus,
}

/// メッセージのスイート（V1 と V2 は先頭が同じ。可変長引数の書式は使わずに文字列のまま出す）
#[repr(C)]
pub struct OfxMessageSuiteV2 {
    pub message: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char, ...) -> OfxStatus,
    pub setPersistentMessage: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char, ...) -> OfxStatus,
    pub clearPersistentMessage: unsafe extern "C" fn(*mut c_void) -> OfxStatus,
}

unsafe impl Sync for OfxPropertySuiteV1 {}
unsafe impl Sync for OfxImageEffectSuiteV1 {}
unsafe impl Sync for OfxParameterSuiteV1 {}
unsafe impl Sync for OfxMemorySuiteV1 {}
unsafe impl Sync for OfxMultiThreadSuiteV1 {}
unsafe impl Sync for OfxMessageSuiteV2 {}
unsafe impl Sync for OfxPlugin {}

macro_rules! cstrs {
    ($($name:ident = $val:expr;)*) => { $(pub const $name: &str = concat!($val, "\0");)* };
}

cstrs! {
    kOfxPropertySuite = "OfxPropertySuite";
    kOfxImageEffectSuite = "OfxImageEffectSuite";
    kOfxParameterSuite = "OfxParameterSuite";
    kOfxMemorySuite = "OfxMemorySuite";
    kOfxMultiThreadSuite = "OfxMultiThreadSuite";
    kOfxMessageSuite = "OfxMessageSuite";
    kOfxImageEffectPluginApi = "OfxImageEffectPluginAPI";

    kOfxActionLoad = "OfxActionLoad";
    kOfxActionDescribe = "OfxActionDescribe";
    kOfxActionUnload = "OfxActionUnload";
    kOfxActionCreateInstance = "OfxActionCreateInstance";
    kOfxActionDestroyInstance = "OfxActionDestroyInstance";
    kOfxActionInstanceChanged = "OfxActionInstanceChanged";
    kOfxActionBeginInstanceChanged = "OfxActionBeginInstanceChanged";
    kOfxActionEndInstanceChanged = "OfxActionEndInstanceChanged";
    kOfxImageEffectActionDescribeInContext = "OfxImageEffectActionDescribeInContext";
    kOfxImageEffectActionGetRegionOfDefinition = "OfxImageEffectActionGetRegionOfDefinition";
    kOfxImageEffectActionGetRegionsOfInterest = "OfxImageEffectActionGetRegionsOfInterest";
    kOfxImageEffectActionGetClipPreferences = "OfxImageEffectActionGetClipPreferences";
    kOfxImageEffectActionIsIdentity = "OfxImageEffectActionIsIdentity";
    kOfxImageEffectActionRender = "OfxImageEffectActionRender";
    kOfxImageEffectActionBeginSequenceRender = "OfxImageEffectActionBeginSequenceRender";
    kOfxImageEffectActionEndSequenceRender = "OfxImageEffectActionEndSequenceRender";

    kOfxPropType = "OfxPropType";
    kOfxPropName = "OfxPropName";
    kOfxPropLabel = "OfxPropLabel";
    kOfxPropShortLabel = "OfxPropShortLabel";
    kOfxPropLongLabel = "OfxPropLongLabel";
    kOfxPropVersion = "OfxPropVersion";
    kOfxPropVersionLabel = "OfxPropVersionLabel";
    kOfxPropPluginDescription = "OfxPropPluginDescription";
    kOfxPropAPIVersion = "OfxPropAPIVersion";
    kOfxPropTime = "OfxPropTime";
    kOfxPropIsInteractive = "OfxPropIsInteractive";
    kOfxPropInstanceData = "OfxPropInstanceData";
    kOfxPropChangeReason = "OfxPropChangeReason";
    kOfxPluginPropFilePath = "OfxPluginPropFilePath";
    kOfxPropHostOSHandle = "OfxPropHostOSHandle";

    kOfxTypeImageEffectHost = "OfxTypeImageEffectHost";
    kOfxTypeImageEffect = "OfxTypeImageEffect";
    kOfxTypeImageEffectInstance = "OfxTypeImageEffectInstance";
    kOfxTypeParameter = "OfxTypeParameter";
    kOfxTypeParameterInstance = "OfxTypeParameterInstance";
    kOfxTypeClip = "OfxTypeClip";
    kOfxTypeImage = "OfxTypeImage";

    kOfxImageEffectPropContext = "OfxImageEffectPropContext";
    kOfxImageEffectPropSupportedContexts = "OfxImageEffectPropSupportedContexts";
    kOfxImageEffectPropSupportedPixelDepths = "OfxImageEffectPropSupportedPixelDepths";
    kOfxImageEffectPropSupportedComponents = "OfxImageEffectPropSupportedComponents";
    kOfxImageEffectPropSupportsTiles = "OfxImageEffectPropSupportsTiles";
    kOfxImageEffectPropSupportsMultipleClipDepths = "OfxImageEffectPropMultipleClipDepths";
    kOfxImageEffectPropSupportsMultipleClipPARs = "OfxImageEffectPropSupportsMultipleClipPARs";
    kOfxImageEffectPropSupportsMultiResolution = "OfxImageEffectPropSupportsMultiResolution";
    kOfxImageEffectPropSupportsOverlays = "OfxImageEffectPropSupportsOverlays";
    kOfxImageEffectPropTemporalClipAccess = "OfxImageEffectPropTemporalClipAccess";
    kOfxImageEffectPropRenderWindow = "OfxImageEffectPropRenderWindow";
    kOfxImageEffectPropRenderScale = "OfxImageEffectPropRenderScale";
    kOfxImageEffectPropFieldToRender = "OfxImageEffectPropFieldToRender";
    kOfxImageEffectPropPixelDepth = "OfxImageEffectPropPixelDepth";
    kOfxImageEffectPropComponents = "OfxImageEffectPropComponents";
    kOfxImageEffectPropPreMultiplication = "OfxImageEffectPropPreMultiplication";
    kOfxImageEffectPropFrameRate = "OfxImageEffectPropFrameRate";
    kOfxImageEffectPropFrameRange = "OfxImageEffectPropFrameRange";
    kOfxImageEffectPropUnmappedFrameRate = "OfxImageEffectPropUnmappedFrameRate";
    kOfxImageEffectPropUnmappedFrameRange = "OfxImageEffectPropUnmappedFrameRange";
    kOfxImageEffectPropFrameStep = "OfxImageEffectPropFrameStep";
    kOfxImageEffectPropProjectSize = "OfxImageEffectPropProjectSize";
    kOfxImageEffectPropProjectOffset = "OfxImageEffectPropProjectOffset";
    kOfxImageEffectPropProjectExtent = "OfxImageEffectPropProjectExtent";
    kOfxImageEffectPropProjectPixelAspectRatio = "OfxImageEffectPropPixelAspectRatio";
    kOfxImageEffectInstancePropEffectDuration = "OfxImageEffectInstancePropEffectDuration";
    kOfxImageEffectInstancePropSequentialRender = "OfxImageEffectInstancePropSequentialRender";
    kOfxImageEffectPropSequentialRenderStatus = "OfxImageEffectPropSequentialRenderStatus";
    kOfxImageEffectPropInteractiveRenderStatus = "OfxImageEffectPropInteractiveRenderStatus";
    kOfxImageEffectPropRenderQualityDraft = "OfxImageEffectPropRenderQualityDraft";
    kOfxImageEffectPluginPropGrouping = "OfxImageEffectPluginPropGrouping";
    kOfxImageEffectPluginRenderThreadSafety = "OfxImageEffectPluginRenderThreadSafety";
    kOfxImageEffectPluginPropSingleInstance = "OfxImageEffectPluginPropSingleInstance";
    kOfxImageEffectPluginPropHostFrameThreading = "OfxImageEffectPluginPropHostFrameThreading";
    kOfxImageEffectPluginPropFieldRenderTwiceAlways = "OfxImageEffectPluginPropFieldRenderTwiceAlways";
    kOfxImageEffectHostPropIsBackground = "OfxImageEffectHostPropIsBackground";
    kOfxImageEffectHostPropNativeOrigin = "OfxImageEffectHostPropNativeOrigin";
    kOfxImageEffectFrameVarying = "OfxImageEffectFrameVarying";
    kOfxImageEffectPropRegionOfDefinition = "OfxImageEffectPropRegionOfDefinition";
    kOfxImageEffectPropRegionOfInterest = "OfxImageEffectPropRegionOfInterest";

    kOfxImageClipPropConnected = "OfxImageClipPropConnected";
    kOfxImageClipPropOptional = "OfxImageClipPropOptional";
    kOfxImageClipPropIsMask = "OfxImageClipPropIsMask";
    kOfxImageClipPropUnmappedPixelDepth = "OfxImageClipPropUnmappedPixelDepth";
    kOfxImageClipPropUnmappedComponents = "OfxImageClipPropUnmappedComponents";
    kOfxImageClipPropFieldOrder = "OfxImageClipPropFieldOrder";
    kOfxImageClipPropFieldExtraction = "OfxImageClipPropFieldExtraction";
    kOfxImageClipPropContinuousSamples = "OfxImageClipPropContinuousSamples";

    kOfxImagePropData = "OfxImagePropData";
    kOfxImagePropBounds = "OfxImagePropBounds";
    kOfxImagePropRegionOfDefinition = "OfxImagePropRegionOfDefinition";
    kOfxImagePropRowBytes = "OfxImagePropRowBytes";
    kOfxImagePropPixelAspectRatio = "OfxImagePropPixelAspectRatio";
    kOfxImagePropField = "OfxImagePropField";
    kOfxImagePropUniqueIdentifier = "OfxImagePropUniqueIdentifier";

    kOfxImageEffectContextFilter = "OfxImageEffectContextFilter";
    kOfxImageEffectContextGeneral = "OfxImageEffectContextGeneral";
    kOfxImageEffectContextGenerator = "OfxImageEffectContextGenerator";
    kOfxImageEffectContextTransition = "OfxImageEffectContextTransition";
    kOfxBitDepthNone = "OfxBitDepthNone";
    kOfxBitDepthByte = "OfxBitDepthByte";
    kOfxBitDepthShort = "OfxBitDepthShort";
    kOfxBitDepthHalf = "OfxBitDepthHalf";
    kOfxBitDepthFloat = "OfxBitDepthFloat";
    kOfxImageComponentRGBA = "OfxImageComponentRGBA";
    kOfxImageComponentRGB = "OfxImageComponentRGB";
    kOfxImageComponentAlpha = "OfxImageComponentAlpha";
    kOfxImageComponentNone = "OfxImageComponentNone";
    kOfxImageOpaque = "OfxImageOpaque";
    kOfxImagePreMultiplied = "OfxImageAlphaPremultiplied";
    kOfxImageUnPreMultiplied = "OfxImageAlphaUnPremultiplied";
    kOfxImageFieldNone = "OfxFieldNone";
    kOfxImageFieldBoth = "OfxFieldBoth";
    kOfxImageEffectOutputClipName = "Output";
    kOfxImageEffectSimpleSourceClipName = "Source";
    kOfxImageEffectRenderUnsafe = "OfxImageEffectRenderUnsafe";
    kOfxImageEffectRenderInstanceSafe = "OfxImageEffectRenderInstanceSafe";
    kOfxImageEffectRenderFullySafe = "OfxImageEffectRenderFullySafe";
    kOfxHostNativeOriginBottomLeft = "kOfxImageEffectHostPropNativeOriginBottomLeft";
    kOfxChangeUserEdited = "OfxChangeUserEdited";

    kOfxParamTypeInteger = "OfxParamTypeInteger";
    kOfxParamTypeDouble = "OfxParamTypeDouble";
    kOfxParamTypeBoolean = "OfxParamTypeBoolean";
    kOfxParamTypeChoice = "OfxParamTypeChoice";
    kOfxParamTypeStrChoice = "OfxParamTypeStrChoice";
    kOfxParamTypeRGBA = "OfxParamTypeRGBA";
    kOfxParamTypeRGB = "OfxParamTypeRGB";
    kOfxParamTypeDouble2D = "OfxParamTypeDouble2D";
    kOfxParamTypeInteger2D = "OfxParamTypeInteger2D";
    kOfxParamTypeDouble3D = "OfxParamTypeDouble3D";
    kOfxParamTypeInteger3D = "OfxParamTypeInteger3D";
    kOfxParamTypeString = "OfxParamTypeString";
    kOfxParamTypeCustom = "OfxParamTypeCustom";
    kOfxParamTypeBytes = "OfxParamTypeBytes";
    kOfxParamTypeGroup = "OfxParamTypeGroup";
    kOfxParamTypePage = "OfxParamTypePage";
    kOfxParamTypePushButton = "OfxParamTypePushButton";

    kOfxParamPropType = "OfxParamPropType";
    kOfxParamPropDefault = "OfxParamPropDefault";
    kOfxParamPropMin = "OfxParamPropMin";
    kOfxParamPropMax = "OfxParamPropMax";
    kOfxParamPropDisplayMin = "OfxParamPropDisplayMin";
    kOfxParamPropDisplayMax = "OfxParamPropDisplayMax";
    kOfxParamPropAnimates = "OfxParamPropAnimates";
    kOfxParamPropSecret = "OfxParamPropSecret";
    kOfxParamPropHint = "OfxParamPropHint";
    kOfxParamPropScriptName = "OfxParamPropScriptName";
    kOfxParamPropParent = "OfxParamPropParent";
    kOfxParamPropEnabled = "OfxParamPropEnabled";
    kOfxParamPropChoiceOption = "OfxParamPropChoiceOption";
    kOfxParamPropChoiceEnum = "OfxParamPropChoiceEnum";
    kOfxParamPropPageChild = "OfxParamPropPageChild";
    kOfxImageEffectPropClipPreferencesSlaveParam = "OfxImageEffectPropClipPreferencesSlaveParam";
    kOfxParamPropDoubleType = "OfxParamPropDoubleType";
    kOfxParamPropIncrement = "OfxParamPropIncrement";
    kOfxParamPropDigits = "OfxParamPropDigits";
    kOfxParamPropStringMode = "OfxParamPropStringMode";
    kOfxParamPropIsAnimating = "OfxParamPropIsAnimating";
    kOfxParamPropDataPtr = "OfxParamPropDataPtr";
    kOfxParamPropDimensionLabel = "OfxParamPropDimensionLabel";
    kOfxParamPropEvaluateOnChange = "OfxParamPropEvaluateOnChange";
    kOfxParamPropPersistant = "OfxParamPropPersistant";
    kOfxParamPropCacheInvalidation = "OfxParamPropCacheInvalidation";
    kOfxParamPropDefaultCoordinateSystem = "OfxParamPropDefaultCoordinateSystem";
    kOfxParamHostPropSupportsCustomAnimation = "OfxParamHostPropSupportsCustomAnimation";
    kOfxParamHostPropSupportsStringAnimation = "OfxParamHostPropSupportsStringAnimation";
    kOfxParamHostPropSupportsBooleanAnimation = "OfxParamHostPropSupportsBooleanAnimation";
    kOfxParamHostPropSupportsChoiceAnimation = "OfxParamHostPropSupportsChoiceAnimation";
    kOfxParamHostPropSupportsCustomInteract = "OfxParamHostPropSupportsCustomInteract";
    kOfxParamHostPropMaxParameters = "OfxParamHostPropMaxParameters";
    kOfxParamHostPropMaxPages = "OfxParamHostPropMaxPages";
    kOfxParamHostPropPageRowColumnCount = "OfxParamHostPropPageRowColumnCount";
    kOfxParamStringIsFilePath = "OfxParamStringIsFilePath";
    kOfxParamStringIsDirectoryPath = "OfxParamStringIsDirectoryPath";
    kOfxParamStringIsLabel = "OfxParamStringIsLabel";
    kOfxParamCoordinatesNormalised = "OfxParamCoordinatesNormalised";

    // 色の管理（OpenFX 1.5。ofxColour.h）
    kOfxImageEffectPropColourManagementStyle = "OfxImageEffectPropColourManagementStyle";
    kOfxImageEffectColourManagementNone = "OfxImageEffectColourManagementNone";
    kOfxImageEffectColourManagementBasic = "OfxImageEffectColourManagementBasic";
    kOfxImageEffectColourManagementCore = "OfxImageEffectColourManagementCore";
    kOfxImageEffectColourManagementFull = "OfxImageEffectColourManagementFull";
    kOfxImageEffectColourManagementOCIO = "OfxImageEffectColourManagementOCIO";
    kOfxImageEffectPropColourManagementAvailableConfigs = "OfxImageEffectPropColourManagementAvailableConfigs";
    kOfxImageEffectPropColourManagementConfig = "OfxImageEffectPropColourManagementConfig";
    kOfxImageClipPropColourspace = "OfxImageClipPropColourspace";
    kOfxImageClipPropPreferredColourspaces = "OfxImageClipPropPreferredColourspaces";
    kOfxImageEffectActionGetOutputColourspace = "OfxImageEffectActionGetOutputColourspace";
    // 色空間の名前の一覧（ofx-native-v1.5_aces-v1.3_ocio-v2.3.h）の識別子
    kOfxConfigIdentifier = "ofx-native-v1.5_aces-v1.3_ocio-v2.3";
}

/// `"...\0"` の定数を C の文字列に
pub fn c(s: &str) -> *const c_char {
    debug_assert!(s.ends_with('\0'));
    s.as_ptr() as *const c_char
}
