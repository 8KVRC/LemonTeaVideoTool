//! ARA 2（Audio Random Access）の構造体と関数の表。公開されているヘッダー（ARAInterface.h・ARAVST3.h・ARACLAP.h。Apache License 2.0、
//! Copyright Celemony Software GmbH）の決まりを、Rust で書いたもの。使い方は `crate::live::ara`
//!
//! - x86 では、詰め物のない並び（`#pragma pack(1)`）。ARM では、ふつうの並び
//! - 構造体の頭の `structSize` は「中身のある最後の項目の終わりまで」の大きさ。あとから足された項目は、大きさを見てから使う

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use std::ffi::{c_char, c_void};

pub type ARABool = i32;
pub type ARASize = usize;
/// 相手の持ちもの（中身は見ない）
pub type Ref = *mut c_void;
pub type Str = *const c_char;

pub const kARATrue: ARABool = 1;
pub const kARAFalse: ARABool = 0;

pub const kARAAPIGeneration_2_0_Final: i32 = 4;
pub const kARAAPIGeneration_2_3_Final: i32 = 6;

pub const kARAChannelArrangementUndefined: i32 = 0;

pub const kARAPlaybackTransformationNoChanges: i32 = 0;
pub const kARAPlaybackTransformationTimestretch: i32 = 1;
pub const kARAPlaybackTransformationTimestretchReflectingTempo: i32 = 2;

pub const kARAPlaybackRendererRole: i32 = 1;
pub const kARAEditorRendererRole: i32 = 2;
pub const kARAEditorViewRole: i32 = 4;

pub const kARAContentTypeNotes: i32 = 10;
pub const kARAContentTypeTempoEntries: i32 = 20;
pub const kARAContentTypeBarSignatures: i32 = 21;
pub const kARAContentTypeStaticTuning: i32 = 31;
pub const kARAContentTypeKeySignatures: i32 = 42;
pub const kARAContentTypeSheetChords: i32 = 45;

pub const kARAContentGradeInitial: i32 = 0;
pub const kARAContentGradeAdjusted: i32 = 2;

pub const kARAContentUpdateEverythingChanged: i32 = 0;

pub const kARAAnalysisProgressStarted: i32 = 0;
pub const kARAAnalysisProgressUpdated: i32 = 1;
pub const kARAAnalysisProgressCompleted: i32 = 2;

pub const kARAInvalidPitchNumber: i32 = i32::MIN;
pub const kARAIntervalUsed: u8 = 0xFF;

/// 項目 `$f` まで中身のある、構造体の大きさ
#[macro_export]
macro_rules! ara_size {
    ($t:ty, $f:ident) => {
        std::mem::offset_of!($t, $f)
            + $crate::ara_abi::size_of_field(|p: *const $t| {
                #[allow(unused_unsafe)]
                let f = unsafe { std::ptr::addr_of!((*p).$f) };
                f
            })
    };
}

/// 項目の大きさ（`ara_size` の中で使う）
pub const fn size_of_field<T, F>(_: fn(*const T) -> *const F) -> usize {
    size_of::<F>()
}

/// 構造体の定義。x86 では詰めた並び
macro_rules! packed {
    ($($(#[$m:meta])* pub struct $n:ident { $($(#[$fm:meta])* pub $f:ident: $t:ty,)* })*) => {
        $(
            $(#[$m])*
            #[cfg_attr(any(target_arch = "x86_64", target_arch = "x86"), repr(C, packed))]
            #[cfg_attr(not(any(target_arch = "x86_64", target_arch = "x86")), repr(C))]
            #[derive(Clone, Copy)]
            pub struct $n { $($(#[$fm])* pub $f: $t,)* }
        )*
    };
}

pub type AssertFn = unsafe extern "C" fn(category: i32, problem: *const c_void, diagnosis: Str);

packed! {
    pub struct ARAColor { pub r: f32, pub g: f32, pub b: f32, }

    pub struct ARADocumentProperties { pub structSize: ARASize, pub name: Str, }

    pub struct ARAMusicalContextProperties { pub structSize: ARASize, pub name: Str, pub orderIndex: i32, pub color: *const ARAColor, }

    pub struct ARARegionSequenceProperties { pub structSize: ARASize, pub name: Str, pub orderIndex: i32, pub musicalContextRef: Ref, pub color: *const ARAColor, }

    pub struct ARAAudioSourceProperties {
        pub structSize: ARASize,
        pub name: Str,
        pub persistentID: Str,
        pub sampleCount: i64,
        pub sampleRate: f64,
        pub channelCount: i32,
        pub merits64BitSamples: ARABool,
        pub channelArrangementDataType: i32,
        pub channelArrangement: *const c_void,
    }

    pub struct ARAAudioModificationProperties { pub structSize: ARASize, pub name: Str, pub persistentID: Str, }

    pub struct ARAPlaybackRegionProperties {
        pub structSize: ARASize,
        pub transformationFlags: i32,
        pub startInModificationTime: f64,
        pub durationInModificationTime: f64,
        pub startInPlaybackTime: f64,
        pub durationInPlaybackTime: f64,
        pub musicalContextRef: Ref,
        pub regionSequenceRef: Ref,
        pub name: Str,
        pub color: *const ARAColor,
    }

    pub struct ARAContentTimeRange { pub start: f64, pub duration: f64, }
    pub struct ARAContentTempoEntry { pub timePosition: f64, pub quarterPosition: f64, }
    pub struct ARAContentBarSignature { pub numerator: i32, pub denominator: i32, pub position: f64, }
    pub struct ARAContentNote {
        pub frequency: f32,
        pub pitchNumber: i32,
        pub volume: f32,
        pub startPosition: f64,
        pub attackDuration: f64,
        pub noteDuration: f64,
        pub signalDuration: f64,
    }
    pub struct ARAContentTuning { pub concertPitchFrequency: f32, pub root: i32, pub tunings: [f32; 12], pub name: Str, }
    pub struct ARAContentKeySignature { pub root: i32, pub intervals: [u8; 12], pub name: Str, pub position: f64, }
    pub struct ARAContentChord { pub root: i32, pub bass: i32, pub intervals: [u8; 12], pub name: Str, pub position: f64, }

    pub struct ARARestoreObjectsFilter {
        pub structSize: ARASize,
        pub documentData: ARABool,
        pub audioSourceIDsCount: ARASize,
        pub audioSourceArchiveIDs: *const Str,
        pub audioSourceCurrentIDs: *const Str,
        pub audioModificationIDsCount: ARASize,
        pub audioModificationArchiveIDs: *const Str,
        pub audioModificationCurrentIDs: *const Str,
    }

    pub struct ARAStoreObjectsFilter {
        pub structSize: ARASize,
        pub documentData: ARABool,
        pub audioSourceRefsCount: ARASize,
        pub audioSourceRefs: *const Ref,
        pub audioModificationRefsCount: ARASize,
        pub audioModificationRefs: *const Ref,
    }

    pub struct ARAProcessingAlgorithmProperties { pub structSize: ARASize, pub persistentID: Str, pub name: Str, }

    pub struct ARAViewSelection {
        pub structSize: ARASize,
        pub playbackRegionRefsCount: ARASize,
        pub playbackRegionRefs: *const Ref,
        pub regionSequenceRefsCount: ARASize,
        pub regionSequenceRefs: *const Ref,
        pub timeRange: *const ARAContentTimeRange,
    }

    pub struct ARADocumentControllerHostInstance {
        pub structSize: ARASize,
        pub audioAccessControllerHostRef: Ref,
        pub audioAccessControllerInterface: *const ARAAudioAccessControllerInterface,
        pub archivingControllerHostRef: Ref,
        pub archivingControllerInterface: *const ARAArchivingControllerInterface,
        pub contentAccessControllerHostRef: Ref,
        pub contentAccessControllerInterface: *const ARAContentAccessControllerInterface,
        pub modelUpdateControllerHostRef: Ref,
        pub modelUpdateControllerInterface: *const ARAModelUpdateControllerInterface,
        pub playbackControllerHostRef: Ref,
        pub playbackControllerInterface: *const ARAPlaybackControllerInterface,
    }

    pub struct ARADocumentControllerInstance { pub structSize: ARASize, pub documentControllerRef: Ref, pub documentControllerInterface: *const ARADocumentControllerInterface, }

    pub struct ARAInterfaceConfiguration { pub structSize: ARASize, pub desiredApiGeneration: i32, pub assertFunctionAddress: *mut Option<AssertFn>, }

    pub struct ARAFactory {
        pub structSize: ARASize,
        pub lowestSupportedApiGeneration: i32,
        pub highestSupportedApiGeneration: i32,
        pub factoryID: Str,
        pub initializeARAWithConfiguration: Option<unsafe extern "C" fn(*const ARAInterfaceConfiguration)>,
        pub uninitializeARA: Option<unsafe extern "C" fn()>,
        pub plugInName: Str,
        pub manufacturerName: Str,
        pub informationURL: Str,
        pub version: Str,
        pub createDocumentControllerWithDocument: Option<unsafe extern "C" fn(*const ARADocumentControllerHostInstance, *const ARADocumentProperties) -> *const ARADocumentControllerInstance>,
        pub documentArchiveID: Str,
        pub compatibleDocumentArchiveIDsCount: ARASize,
        pub compatibleDocumentArchiveIDs: *const Str,
        pub analyzeableContentTypesCount: ARASize,
        pub analyzeableContentTypes: *const i32,
        pub supportedPlaybackTransformationFlags: i32,
        pub supportsStoringAudioFileChunks: ARABool,
    }

    pub struct ARAPlugInExtensionInstance {
        pub structSize: ARASize,
        pub plugInExtensionRef: Ref,
        pub plugInExtensionInterface: *const c_void,
        pub playbackRendererRef: Ref,
        pub playbackRendererInterface: *const ARAPlaybackRendererInterface,
        pub editorRendererRef: Ref,
        pub editorRendererInterface: *const ARAEditorRendererInterface,
        pub editorViewRef: Ref,
        pub editorViewInterface: *const ARAEditorViewInterface,
    }
}

/// 関数の表。どの関数も、はじめの引数は持ち主
macro_rules! interface {
    ($($(#[$m:meta])* pub struct $n:ident { $($f:ident($($a:ty),*) $(-> $r:ty)?;)* })*) => {
        packed! {
            $($(#[$m])* pub struct $n { pub structSize: ARASize, $(pub $f: Option<unsafe extern "C" fn(Ref $(, $a)*) $(-> $r)?>,)* })*
        }
    };
}

type Range = *const ARAContentTimeRange;

interface! {
    // --- ホストの側（プラグインが呼ぶ）---
    pub struct ARAAudioAccessControllerInterface {
        createAudioReaderForSource(Ref, ARABool) -> Ref;
        readAudioSamples(Ref, i64, i64, *const *mut c_void) -> ARABool;
        destroyAudioReader(Ref);
    }

    pub struct ARAArchivingControllerInterface {
        getArchiveSize(Ref) -> ARASize;
        readBytesFromArchive(Ref, ARASize, ARASize, *mut u8) -> ARABool;
        writeBytesToArchive(Ref, ARASize, ARASize, *const u8) -> ARABool;
        notifyDocumentArchivingProgress(f32);
        notifyDocumentUnarchivingProgress(f32);
        getDocumentArchiveID(Ref) -> Str;
    }

    pub struct ARAContentAccessControllerInterface {
        isMusicalContextContentAvailable(Ref, i32) -> ARABool;
        getMusicalContextContentGrade(Ref, i32) -> i32;
        createMusicalContextContentReader(Ref, i32, Range) -> Ref;
        isAudioSourceContentAvailable(Ref, i32) -> ARABool;
        getAudioSourceContentGrade(Ref, i32) -> i32;
        createAudioSourceContentReader(Ref, i32, Range) -> Ref;
        getContentReaderEventCount(Ref) -> i32;
        getContentReaderDataForEvent(Ref, i32) -> *const c_void;
        destroyContentReader(Ref);
    }

    pub struct ARAModelUpdateControllerInterface {
        notifyAudioSourceAnalysisProgress(Ref, i32, f32);
        notifyAudioSourceContentChanged(Ref, Range, i32);
        notifyAudioModificationContentChanged(Ref, Range, i32);
        notifyPlaybackRegionContentChanged(Ref, Range, i32);
        notifyDocumentDataChanged();
    }

    pub struct ARAPlaybackControllerInterface {
        requestStartPlayback();
        requestStopPlayback();
        requestSetPlaybackPosition(f64);
        requestSetCycleRange(f64, f64);
        requestEnableCycle(ARABool);
    }

    // --- プラグインの側（ホストが呼ぶ）---
    pub struct ARADocumentControllerInterface {
        destroyDocumentController();
        getFactory() -> *const ARAFactory;
        beginEditing();
        endEditing();
        notifyModelUpdates();
        beginRestoringDocumentFromArchive(Ref) -> ARABool;
        endRestoringDocumentFromArchive(Ref) -> ARABool;
        storeDocumentToArchive(Ref) -> ARABool;
        updateDocumentProperties(*const ARADocumentProperties);
        createMusicalContext(Ref, *const ARAMusicalContextProperties) -> Ref;
        updateMusicalContextProperties(Ref, *const ARAMusicalContextProperties);
        updateMusicalContextContent(Ref, Range, i32);
        destroyMusicalContext(Ref);
        createAudioSource(Ref, *const ARAAudioSourceProperties) -> Ref;
        updateAudioSourceProperties(Ref, *const ARAAudioSourceProperties);
        updateAudioSourceContent(Ref, Range, i32);
        enableAudioSourceSamplesAccess(Ref, ARABool);
        deactivateAudioSourceForUndoHistory(Ref, ARABool);
        destroyAudioSource(Ref);
        createAudioModification(Ref, Ref, *const ARAAudioModificationProperties) -> Ref;
        cloneAudioModification(Ref, Ref, *const ARAAudioModificationProperties) -> Ref;
        updateAudioModificationProperties(Ref, *const ARAAudioModificationProperties);
        deactivateAudioModificationForUndoHistory(Ref, ARABool);
        destroyAudioModification(Ref);
        createPlaybackRegion(Ref, Ref, *const ARAPlaybackRegionProperties) -> Ref;
        updatePlaybackRegionProperties(Ref, *const ARAPlaybackRegionProperties);
        destroyPlaybackRegion(Ref);
        isAudioSourceContentAvailable(Ref, i32) -> ARABool;
        isAudioSourceContentAnalysisIncomplete(Ref, i32) -> ARABool;
        requestAudioSourceContentAnalysis(Ref, ARASize, *const i32);
        getAudioSourceContentGrade(Ref, i32) -> i32;
        createAudioSourceContentReader(Ref, i32, Range) -> Ref;
        isAudioModificationContentAvailable(Ref, i32) -> ARABool;
        getAudioModificationContentGrade(Ref, i32) -> i32;
        createAudioModificationContentReader(Ref, i32, Range) -> Ref;
        isPlaybackRegionContentAvailable(Ref, i32) -> ARABool;
        getPlaybackRegionContentGrade(Ref, i32) -> i32;
        createPlaybackRegionContentReader(Ref, i32, Range) -> Ref;
        getContentReaderEventCount(Ref) -> i32;
        getContentReaderDataForEvent(Ref, i32) -> *const c_void;
        destroyContentReader(Ref);
        createRegionSequence(Ref, *const ARARegionSequenceProperties) -> Ref;
        updateRegionSequenceProperties(Ref, *const ARARegionSequenceProperties);
        destroyRegionSequence(Ref);
        getPlaybackRegionHeadAndTailTime(Ref, *mut f64, *mut f64);
        restoreObjectsFromArchive(Ref, *const ARARestoreObjectsFilter) -> ARABool;
        storeObjectsToArchive(Ref, *const ARAStoreObjectsFilter) -> ARABool;
        getProcessingAlgorithmsCount() -> i32;
        getProcessingAlgorithmProperties(i32) -> *const ARAProcessingAlgorithmProperties;
        getProcessingAlgorithmForAudioSource(Ref) -> i32;
        requestProcessingAlgorithmForAudioSource(Ref, i32);
        isLicensedForCapabilities(ARABool, ARASize, *const i32, i32) -> ARABool;
        storeAudioSourceToAudioFileChunk(Ref, Ref, *mut Str, *mut ARABool) -> ARABool;
        isAudioModificationPreservingAudioSourceSignal(Ref) -> ARABool;
    }

    pub struct ARAPlaybackRendererInterface {
        addPlaybackRegion(Ref);
        removePlaybackRegion(Ref);
    }

    pub struct ARAEditorRendererInterface {
        addPlaybackRegion(Ref);
        removePlaybackRegion(Ref);
        addRegionSequence(Ref);
        removeRegionSequence(Ref);
    }

    pub struct ARAEditorViewInterface {
        notifySelection(*const ARAViewSelection);
        notifyHideRegionSequences(ARASize, *const Ref);
    }
}

/// VST3 での入り口（クラスの ID は `vst3_abi` の `iid` の並び）
pub mod vst3 {
    use super::*;
    use crate::vst3_abi::{FUnknownVtbl, TUID, iid};

    pub const IID_IPlugInEntryPoint: TUID = iid(0x12814E54, 0xA1CE4076, 0x82B96813, 0x16950BD6);
    pub const IID_IPlugInEntryPoint2: TUID = iid(0xCD9A5913, 0xC9EB46D7, 0x96CA53AD, 0xD1DB89F5);
    pub const IID_IMainFactory: TUID = iid(0xDB2A1669, 0xFAFD42A5, 0xA82F864F, 0x7B6872EA);
    pub const kARAMainFactoryClass: &str = "ARA Main Factory Class";

    #[repr(C)]
    pub struct IMainFactoryVtbl {
        pub base: FUnknownVtbl,
        pub getFactory: unsafe extern "system" fn(*mut c_void) -> *const ARAFactory,
    }

    #[repr(C)]
    pub struct IPlugInEntryPointVtbl {
        pub base: FUnknownVtbl,
        pub getFactory: unsafe extern "system" fn(*mut c_void) -> *const ARAFactory,
        pub bindToDocumentController: unsafe extern "system" fn(*mut c_void, Ref) -> *const ARAPlugInExtensionInstance,
    }

    #[repr(C)]
    pub struct IPlugInEntryPoint2Vtbl {
        pub base: FUnknownVtbl,
        pub bindToDocumentControllerWithRoles: unsafe extern "system" fn(*mut c_void, Ref, i32, i32) -> *const ARAPlugInExtensionInstance,
    }
}

/// CLAP での入り口
pub mod clap {
    use super::*;
    use crate::clap_abi::clap_plugin;

    pub const CLAP_EXT_ARA_PLUGINEXTENSION: &[u8] = b"org.ara-audio.ara.pluginextension/2\0";
    pub const CLAP_EXT_ARA_PLUGINEXTENSION_COMPAT: &[u8] = b"org.ara-audio.ara.pluginextension.draft/2\0";

    #[repr(C)]
    pub struct clap_ara_plugin_extension {
        pub get_factory: Option<unsafe extern "C" fn(*const clap_plugin) -> *const ARAFactory>,
        pub bind_to_document_controller: Option<unsafe extern "C" fn(*const clap_plugin, Ref, i32, i32) -> *const ARAPlugInExtensionInstance>,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn layouts_are_packed() {
        // 詰め物のない並びでの大きさ（ヘッダーの項目を足したもの）
        assert_eq!(size_of::<ARAAudioSourceProperties>(), 8 * 3 + 8 + 8 + 4 + 4 + 4 + 8);
        assert_eq!(size_of::<ARAPlaybackRegionProperties>(), 8 + 4 + 8 * 4 + 8 * 4);
        assert_eq!(size_of::<ARAContentNote>(), 12 + 32);
        assert_eq!(size_of::<ARAFactory>(), 8 + 4 + 4 + 8 * 13 + 4 + 4);
        assert_eq!(size_of::<ARADocumentControllerInterface>(), 8 * 55);
        assert_eq!(size_of::<ARAContentKeySignature>(), 4 + 12 + 8 + 8);
        assert_eq!(ara_size!(ARAAudioSourceProperties, merits64BitSamples), 48);
        assert_eq!(ara_size!(ARAFactory, supportedPlaybackTransformationFlags), size_of::<ARAFactory>() - 4);
        assert_eq!(ara_size!(ARADocumentControllerInterface, destroyContentReader), 8 * 42);
    }
}
