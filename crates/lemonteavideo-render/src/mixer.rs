//! タイムラインの音声ミキサー（書き出しと再生で共通）。
//! 指定した位置から n サンプル分の音声を、クリップ・トランジション・音量を反映して作る。
//! チャンネルはタイムラインの設定の並び（`SequenceSettings::audio_layout`。`mix_layout`）。素材はクリップの割り当て
//! （`ChannelMap`: 標準の変換 / 番号どおり）でその並びにして読む。パン（`Clip::pan`）のある音は 1 本にまとめて読み、
//! パンの位置でその並びに振り分ける（`Pan::gains`。クリップのエフェクトはその後に掛ける）。
//! サンプルの型 `S`（f32 / f64）はタイムラインの「音声の内部処理」（`AudioProcessing`）に合わせる:
//! 素材の読み込みでその型に変換し、音量・フェード・重ね合わせ・リミッターもその型で計算する。
//! プレビューは `PreviewMixer`（設定の型で作り、機器に渡すときに f32 にする）。

use crate::timeline::{AudioBus, AudioContributor, AudioFrame, PluginFx, TimelineView};
use anyhow::Result;
use lemonteavideo_core::Project;
use lemonteavideo_core::{AudioLayout, AudioProcessing};
use lemonteavideo_media::audio_reader::AudioReader;
use lemonteavideo_media::audio_speed::SpeedReader;
use lemonteavideo_media::sample::Sample;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// (素材, 音声ストリーム, 番号どおりか, 速度 (f64 のビット。等倍は 1.0), 音程も変えるか, 1 本にまとめて読むか (パン))
type ReaderKey = (String, Option<u32>, bool, u64, bool, bool);

/// 鳴らす音の読み込みの鍵。パンのある音は 1 本にまとめて読む（チャンネルの割り当ては使わない）
fn reader_key(c: &AudioContributor) -> ReaderKey {
    let mono = c.pan.is_some();
    (c.media_id.clone(), c.stream_index, c.direct && !mono, c.speed.to_bits(), c.change_pitch && c.speed != 1.0, mono)
}

/// 素材の読み込み: 等倍はそのまま、速度を変えたクリップはフィルターを通す（`SpeedReader`）
pub(crate) enum Reader<S: Sample> {
    Plain(AudioReader<S>),
    Speed(Box<SpeedReader<S>>),
}

impl<S: Sample> Reader<S> {
    pub(crate) fn position(&self) -> f64 {
        match self {
            Reader::Plain(r) => r.position(),
            Reader::Speed(r) => r.position(),
        }
    }
    pub(crate) fn seek(&mut self, t: f64) -> lemonteavideo_media::Result<()> {
        match self {
            Reader::Plain(r) => r.seek(t),
            Reader::Speed(r) => r.seek(t),
        }
    }
    pub(crate) fn read(&mut self, n: usize, out: &mut Vec<S>) -> lemonteavideo_media::Result<()> {
        match self {
            Reader::Plain(r) => r.read(n, out),
            Reader::Speed(r) => r.read(n, out),
        }
    }
    pub(crate) fn read_error(&self) -> Option<&str> {
        match self {
            Reader::Plain(r) => r.read_error(),
            Reader::Speed(r) => r.read_error(),
        }
    }
}

fn open_reader<S: Sample>(path: &std::path::Path, si: Option<usize>, rate: u32, layout: &str, direct: bool, speed: f64, change_pitch: bool) -> lemonteavideo_media::Result<Reader<S>> {
    if speed == 1.0 {
        AudioReader::<S>::open_layout(path, si, rate, layout, direct).map(Reader::Plain)
    } else {
        SpeedReader::<S>::open_layout(path, si, rate, layout, direct, speed, change_pitch).map(|r| Reader::Speed(Box::new(r)))
    }
}

/// ミックスのチャンネルの並び: タイムラインの設定（ビットパーフェクトのプレビューはステレオ）
pub fn mix_layout(project: &Project, seq_id: &str) -> AudioLayout {
    match project.sequence(seq_id) {
        Some(s) if s.settings.audio_processing != AudioProcessing::BitPerfect => s.settings.audio_layout,
        _ => AudioLayout::Stereo,
    }
}

pub struct Mixer<S: Sample = f32> {
    project: Arc<Project>,
    seq_id: String,
    pub rate: u32,
    use_proxy: bool,
    /// 素材ごとの読み込み。同じ素材の別の位置を同時に鳴らす（同じ素材のクリップどうしのクロスフェードなど）ときは、
    /// 位置ごとに別の読み込みを使う（1 つを行き来させると毎回シークしてデコードし直すので、再生が間に合わない）
    /// 鍵は (素材, 音声ストリーム, 番号どおりか)
    readers: HashMap<ReaderKey, Vec<Reader<S>>>,
    /// 開けなかった素材（警告を繰り返さない）
    failed: HashMap<ReaderKey, String>,
    /// 開けなかった音声のファイルと、そのときの更新日時（なければ None。変わったらまた開いてみる `retry_failed`）
    failed_files: HashMap<ReaderKey, Vec<(std::path::PathBuf, Option<std::time::SystemTime>)>>,
    /// 途中で読めなくなった素材（ドライブが外れたなど。書き出しは失敗にする）
    broken_reads: Vec<String>,
    /// 素材ごとの、読み込みを開いたときの読み先（`crate::media_path`）。差し替えたプロジェクトで変わった素材
    /// （再リンク・Undo で元素材が戻った・見つからなくなったなど）は開き直す
    opened: HashMap<String, Option<PathBuf>>,
    /// 続けて鳴らすときの次のサンプル位置。ここ以外から読む（シーク・再生の始め）ときに読み先を確かめ直す
    /// （元素材のファイルが戻ってきた・なくなったとき、元素材とプロキシを切り替える）
    next_start: i64,
    /// ミックスのチャンネルの並びと数
    layout: AudioLayout,
    pub channels: usize,
    /// クリップ境界（サンプル番号）
    bounds: Vec<i64>,
    tmp: Vec<S>,
    /// ラウドネスを揃えるクリップのゲイン（`crate::loudness::gains`）と、計算したときの測定の番号
    loud: Arc<HashMap<String, f64>>,
    loud_gen: u64,
    /// プレビュー用のリミッター（`with_preview_limiter`。シーケンスの設定のピーク）と、続きのサンプル位置
    preview_limit: bool,
    limiter: Option<(crate::limiter::Limiter<S>, f64)>,
    lim_next: i64,
    /// 壊れやすい素材（.ts）を開き直す合図の回数（`lemonteavideo_media::fragile::generation`）
    fragile_gen: u64,
    /// 外部プラグインの音声のエフェクト（`PluginFx::key` ごと）、続きのサンプル位置（ここ以外から鳴らすときは初期化する）、
    /// プラグインの一覧が変わった回数、出したエラー
    fx: HashMap<String, FxSlot>,
    fx_next: HashMap<String, i64>,
    fx_reg: u64,
    fx_warned: std::collections::BTreeMap<String, String>,
    /// 音声のプラグインを掛けるか（`fx_enabled`。鳴らすたびに確かめる）
    fx_on: bool,
    /// ラウドネスを揃えるクリップのゲインを掛けるか（測るためのミキサーは掛けない。`without_loudness`）
    use_loudness: bool,
    /// 最近の `render` の頭（サンプル）と、そこでのプレビューのリミッターの状態（とピーク）。続きの位置。
    /// 再生中の編集で、音が変わる所の手前から作り直すとき（`resume_point`）に、リミッターをその時の状態に戻す
    history: std::collections::VecDeque<(i64, Option<(crate::limiter::Limiter<S>, f64)>)>,
    render_next: i64,
}

impl<S: Sample> Mixer<S> {
    pub fn new(project: Arc<Project>, seq_id: &str, rate: u32, use_proxy: bool) -> Self {
        let layout = mix_layout(&project, seq_id);
        let mut m = Mixer {
            layout,
            channels: layout.channels(),
            project,
            seq_id: seq_id.to_string(),
            rate,
            use_proxy,
            readers: HashMap::new(),
            failed: HashMap::new(),
            failed_files: HashMap::new(),
            broken_reads: Vec::new(),
            opened: HashMap::new(),
            next_start: i64::MIN,
            bounds: Vec::new(),
            tmp: Vec::new(),
            loud: Default::default(),
            loud_gen: 0,
            preview_limit: false,
            limiter: None,
            lim_next: i64::MIN,
            fragile_gen: lemonteavideo_media::fragile::generation(),
            fx: HashMap::new(),
            fx_next: HashMap::new(),
            fx_reg: lemonteavideo_plugin::registry::generation(),
            fx_warned: Default::default(),
            fx_on: true,
            use_loudness: true,
            history: Default::default(),
            render_next: i64::MIN,
        };
        m.update_bounds();
        m
    }

    /// プレビュー用: 書き出しの設定のピークを超えないよう、先読みなしのリミッターを掛ける
    /// （書き出しは全体を測ってから先読みありのリミッターを掛けるので、ここでは掛けない）
    pub fn with_preview_limiter(mut self) -> Self {
        self.preview_limit = true;
        self
    }

    /// ラウドネスを揃えるクリップのゲインを掛けない（クリップのラウドネスを測るとき。`crate::loudness`）
    pub(crate) fn without_loudness(mut self) -> Self {
        self.use_loudness = false;
        self.loud = Default::default();
        self
    }

    /// 編集後のプロジェクトに差し替える（開いている音声ファイルは使い回す）
    pub fn set_project(&mut self, project: Arc<Project>) {
        let layout = mix_layout(&project, &self.seq_id);
        if layout != self.layout {
            // チャンネルの並びが変わったら読み込みを作り直す
            self.layout = layout;
            self.channels = layout.channels();
            // プラグインの実体はチャンネルの並びに合わせて作り直す（多チャンネルの並び・2ch ずつの組の数）
            self.fx.clear();
            self.readers.clear();
            self.failed.clear();
            self.failed_files.clear();
            self.opened.clear();
            self.limiter = None;
        }
        self.project = project;
        self.refresh_paths();
        self.update_bounds();
    }

    /// 読み先（`crate::media_path`）の変わった素材の読み込みを捨てる（次に鳴らすときに新しい読み先で開く）。
    /// 元素材が見つからずプロキシで鳴らしていた素材は、元素材が戻ってくると元素材に戻る（逆も）
    fn refresh_paths(&mut self) {
        let changed: Vec<String> = self.opened.iter().filter(|(id, path)| crate::media_path(&self.project, id, self.use_proxy) != **path).map(|(id, _)| id.clone()).collect();
        for id in changed {
            self.readers.retain(|k, _| k.0 != id);
            self.failed.retain(|k, _| k.0 != id);
            self.opened.remove(&id);
        }
    }

    /// 開けなかった音声のファイルが、そのあと変わっていれば（外したドライブをつなぎ直した・ファイルを直した）、また開いてみる
    fn retry_failed(&mut self) {
        let back: Vec<ReaderKey> = self.failed_files.iter().filter(|(_, v)| v.iter().any(|(p, t)| modified(p) != *t)).map(|(k, _)| k.clone()).collect();
        for k in back {
            self.failed.remove(&k);
            self.failed_files.remove(&k);
        }
    }

    /// 編集後のプロジェクトに差し替え（`set_project`）、サンプル `from`〜`to` で音が変わり始める所を返す（再生中の編集で、
    /// 溜めた音を捨てて途切れさせないため。`lemonteavideo_playback`）。
    /// - None: 変わらない。もう作った音はそのまま鳴らしてよい（アングルを切り替えても音はミックスのままなど）
    /// - Some(s): `s` までは同じで、その後ろのどこかから変わる（`resume_point` で `s` の手前の区切りから作り直せばよい）。
    ///   チャンネルの並びが変わったときは `from`
    ///
    /// 遅れのあるエフェクトは作った所より遅れの分だけ先の音まで取り込んでいるので、その分 `to` より先まで比べる
    pub fn set_project_from(&mut self, project: Arc<Project>, from: i64, to: i64) -> Option<i64> {
        let old = self.project.clone();
        let old_loud = self.loud.clone();
        let old_bounds = self.bounds.clone();
        let old_layout = self.layout;
        self.set_project(project);
        if self.layout != old_layout {
            return Some(from);
        }
        let lead: i64 = self.fx.values().map(|f| f.lat as i64).sum();
        self.first_change(&old, &old_loud, &old_bounds, from, to + lead)
    }

    /// `old`（ラウドネスのゲイン `old_loud`・切れ目 `old_bounds`）と今のプロジェクトで、`from`〜`to` の音が変わり始める所
    /// （`set_project_from`）。音に関わるタイムラインの設定と、鳴る音と所（`frame_at` と同じ形）を両方の切れ目と `FX_STEP` の格子で比べ、
    /// 鳴る素材の音声の情報・読み先も比べる。映像だけの設定・素材の映像の処理は見ない
    fn first_change(&self, old: &Project, old_loud: &HashMap<String, f64>, old_bounds: &[i64], from: i64, to: i64) -> Option<i64> {
        let seq = self.seq_id.as_str();
        let (Some(so), Some(sn)) = (old.sequence(seq), self.project.sequence(seq)) else { return Some(from) };
        if audio_settings(&so.settings) != audio_settings(&sn.settings) {
            return Some(from);
        }
        if from >= to {
            return None;
        }
        let new_loud = self.loud.clone();
        let (Ok(vo), Ok(vn)) = (TimelineView::new(old, seq), TimelineView::new(&self.project, seq)) else { return Some(from) };
        let (vo, vn) = (vo.with_loudness(old_loud), vn.with_loudness(&new_loud));
        let fx_on = fx_enabled(&self.project, seq);
        let mut pts: Vec<i64> = vec![from];
        let mut g = next_grid(from);
        while g < to {
            pts.push(g);
            g += FX_STEP;
        }
        pts.extend(old_bounds.iter().chain(&self.bounds).copied().filter(|b| (from..to).contains(b)));
        pts.sort_unstable();
        pts.dedup();
        let mut media: Vec<(String, Option<u32>)> = Vec::new();
        let mut same = from;
        for s in pts {
            let (a, b) = (strip_fx(vo.audio_frame_at_sample(s, self.rate), fx_on), strip_fx(vn.audio_frame_at_sample(s, self.rate), fx_on));
            if a != b {
                return Some(same);
            }
            for c in &b.sources {
                let k = (c.media_id.clone(), c.stream_index);
                if media.contains(&k) {
                    continue;
                }
                if media_audio(old.media(&k.0)) != media_audio(self.project.media(&k.0)) || crate::audio_path(old, &k.0, k.1, self.use_proxy) != crate::audio_path(&self.project, &k.0, k.1, self.use_proxy) {
                    return Some(same);
                }
                media.push(k);
            }
            same = s;
        }
        None
    }

    /// 作り直す頭: `s` 以前で `floor` 以後の、いちばん後ろの `render` の頭（そこからは前と同じ区切り・同じリミッターの状態で作れる）。
    /// なければ `floor`
    pub fn resume_point(&self, s: i64, floor: i64) -> i64 {
        self.history.iter().rev().map(|h| h.0).find(|&p| p <= s && p >= floor).unwrap_or(floor)
    }

    /// ミックスのチャンネルの並び
    pub fn layout(&self) -> AudioLayout {
        self.layout
    }

    fn update_bounds(&mut self) {
        self.loud_gen = crate::loudness::generation();
        self.loud = if self.use_loudness { Arc::new(crate::loudness::gains(&self.project)) } else { Default::default() };
        self.bounds = TimelineView::new(&self.project, &self.seq_id)
            .map(|v| v.boundaries().into_iter().map(|b| bound_sample(b, self.rate)).collect())
            .unwrap_or_default();
    }

    /// 開けなかった素材とその理由
    /// 使えずに素通しにしたエフェクト
    pub fn fx_failures(&self) -> impl Iterator<Item = &String> {
        self.fx_warned.values()
    }

    /// 開けない・途中で読めなくなった素材があれば、その理由（測る・調べるときは、無音として扱わないように）
    pub fn problem(&self) -> Option<&String> {
        self.broken_reads.first().or_else(|| self.failed.values().next())
    }

    /// 途中で読めなくなった素材
    pub fn read_errors(&self) -> &[String] {
        &self.broken_reads
    }

    pub fn failures(&self) -> impl Iterator<Item = &String> {
        self.failed.values()
    }

    /// サンプル位置 `start`（タイムライン先頭が 0）から `n` サンプル（× `channels`）の音声を `out` に足す（インターリーブ）。
    /// `out` は呼び出し側で 0 にしておく。
    pub fn render(&mut self, start: i64, n: usize, out: &mut [S]) -> Result<()> {
        // 続きでない所から作るとき: 前にそこから作ったことがあれば（再生中の編集で作り直す `resume_point`）その時のリミッターの状態に戻す。
        // そこより後ろの記録は作り直すので捨てる
        let mut restored = None;
        if start != self.render_next {
            match self.history.iter().position(|h| h.0 == start) {
                Some(i) => {
                    restored = self.history[i].1.clone();
                    self.history.truncate(i);
                }
                None => self.history.clear(),
            }
        }
        self.mix(start, n, out)?;
        let mut snap = None;
        if self.preview_limit {
            let peak = self.project.sequence(&self.seq_id).and_then(|s| s.settings.loudness.peak_db);
            match peak {
                None => self.limiter = None,
                Some(p) => {
                    if self.limiter.as_ref().is_none_or(|l| l.1 != p || l.0.channels() != self.channels) {
                        self.limiter = Some((crate::limiter::Limiter::with_channels(p, self.rate, 0, self.channels), p));
                    }
                    let ch = self.channels;
                    let (l, _) = self.limiter.as_mut().unwrap();
                    if start != self.lim_next {
                        match restored.filter(|(r, rp): &(crate::limiter::Limiter<S>, f64)| *rp == p && r.channels() == ch) {
                            Some((r, _)) => *l = r,
                            None => l.reset(),
                        }
                    }
                    snap = Some((l.clone(), p));
                    l.process_in_place(&mut out[..n * self.channels]);
                }
            }
            self.lim_next = start + n as i64;
        }
        // 1 秒分（とても細かく区切って呼ぶときは 512 回分）まで覚える
        self.history.push_back((start, snap));
        while self.history.len() > 512 || self.history.front().is_some_and(|h| h.0 < start - self.rate as i64) {
            self.history.pop_front();
        }
        self.render_next = start + n as i64;
        Ok(())
    }

    fn mix(&mut self, start: i64, n: usize, out: &mut [S]) -> Result<()> {
        if start != self.next_start {
            self.refresh_paths();
            self.retry_failed();
        }
        // 再生を始めた（`lemonteavideo_media::fragile::reset`）: .ts の読み込みは開き直す（激しいシークで壊れていることがある）
        let fg = lemonteavideo_media::fragile::generation();
        if fg != self.fragile_gen {
            self.fragile_gen = fg;
            let ts: Vec<String> = self.opened.iter().filter(|(_, p)| p.as_deref().is_some_and(lemonteavideo_media::fragile::is_fragile)).map(|(id, _)| id.clone()).collect();
            for id in ts {
                self.readers.retain(|k, _| k.0 != id);
                self.opened.remove(&id);
            }
        }
        self.next_start = start + n as i64;
        if crate::loudness::generation() != self.loud_gen {
            self.update_bounds();
        }
        self.fx_on = fx_enabled(&self.project, &self.seq_id);
        // プラグインの一覧が変わったら、一覧での中身（ファイル・有効か）が変わったエフェクトだけ実体を作り直す
        // （1 回の `render` の途中では捨てない: 足し合わせの途中で実体が消えないように）。
        // 変わっていないものまで作り直すと、値で遅れが変わるプラグインは最初の区切りで遅れを知らず（値は鳴らすときに届く）、
        // ほかのプラグインを登録・調べ直しただけでその区切りがずれる。作り直したものは `ensure_fx` が初期化と遅れの通し直しをする
        let reg = lemonteavideo_plugin::registry::generation();
        if reg != self.fx_reg {
            self.fx_reg = reg;
            self.fx.retain(|_, s| lemonteavideo_plugin::registry::usable(&s.id) == s.info);
        }
        let project = self.project.clone();
        let loud = self.loud.clone();
        let Ok(view) = TimelineView::new(&project, &self.seq_id).map(|v| v.with_loudness(&loud)) else { return Ok(()) };
        let master = if self.fx_on { master_fx(&project, &self.seq_id) } else { Vec::new() };
        if master.is_empty() {
            return self.mix_level(&view, start, n, None, out);
        }
        self.mix_master(&view, &master, start, n, out)
    }

    /// タイムライン全体のエフェクト (`SequenceSettings::audio_plugins`): 全部のトラックを混ぜた音に上から順に掛けて `out` に足す
    /// (プレビューのリミッターはこのあと `render` が掛ける)。遅れがあれば、ミックスを遅れの分だけ先の時刻で作る (`mix_bus` と同じ)
    fn mix_master(&mut self, view: &TimelineView, fx: &[PluginFx], start: i64, n: usize, out: &mut [S]) -> Result<()> {
        let ch = self.channels;
        let (lead, changed) = self.ensure_fx(fx);
        let lead = lead as i64;
        let mut buf: Vec<S> = Vec::new();
        if changed || self.fx_next.get(MASTER_KEY) != Some(&start) {
            self.reset_fx(fx);
            if lead > 0 {
                // 遅れの分の音を先に通して捨てる
                buf.resize(lead as usize * ch, S::ZERO);
                self.mix_level(view, start, lead as usize, None, &mut buf)?;
                self.run_fx(fx, &mut buf, start - lead, 0, 1.0);
            }
        }
        buf.clear();
        buf.resize(n * ch, S::ZERO);
        self.mix_level(view, start + lead, n, None, &mut buf)?;
        self.run_fx(fx, &mut buf, start, 0, 1.0);
        for (o, x) in out[..n * ch].iter_mut().zip(&buf) {
            *o += *x;
        }
        self.fx_next.insert(MASTER_KEY.to_string(), start + n as i64);
        Ok(())
    }

    /// 時刻 `abs` に鳴る音と所。プラグインを掛けないタイムライン（ビットパーフェクト）では、所をなくしてエフェクトとパンを外す
    fn frame_at(&self, view: &TimelineView, abs: i64) -> AudioFrame {
        strip_fx(view.audio_frame_at_sample(abs, self.rate), self.fx_on)
    }

    /// `parent`（None はミックスへ直接）に足し合わせる音を、`start` から `n` サンプル `out` に足す。
    /// 中のバス（エフェクトの付いたグループのクリップ・トラック）は、その中の音を足し合わせてからエフェクトを 1 回掛けて足す
    fn mix_level(&mut self, view: &TimelineView, start: i64, n: usize, parent: Option<&str>, out: &mut [S]) -> Result<()> {
        let buses = self.mix_range(view, start, n, parent, out)?;
        for b in buses {
            self.mix_bus(view, start, n, &b, out)?;
        }
        Ok(())
    }

    /// バス `bus` の中の音を足し合わせ、エフェクトとバスのゲイン（グループのクリップの音量・フェード）を掛けて `out` に足す。
    /// エフェクトに遅れがあれば、中の音を遅れの分だけ先の時刻で足し合わせる（中のバスの遅れはその先に足される）
    fn mix_bus(&mut self, view: &TimelineView, start: i64, n: usize, bus: &AudioBus, out: &mut [S]) -> Result<()> {
        let ch = self.channels;
        let key = format!("bus:{}", bus.key);
        let (lead, changed) = self.ensure_fx(&bus.fx);
        let lead = lead as i64;
        let mut buf: Vec<S> = Vec::new();
        if changed || self.fx_next.get(&key) != Some(&start) {
            self.reset_fx(&bus.fx);
            if lead > 0 {
                // 遅れの分の音を先に通して捨てる（このあとは遅れの分だけ先の音を入れ続ける）
                buf.resize(lead as usize * ch, S::ZERO);
                self.mix_level(view, start, lead as usize, Some(&bus.key), &mut buf)?;
                self.bus_out(view, start - lead, bus, &mut buf, false);
            }
        }
        buf.clear();
        buf.resize(n * ch, S::ZERO);
        self.mix_level(view, start + lead, n, Some(&bus.key), &mut buf)?;
        self.bus_out(view, start, bus, &mut buf, true);
        for (o, x) in out[..n * ch].iter_mut().zip(&buf) {
            *o += *x;
        }
        self.fx_next.insert(key, start + n as i64);
        Ok(())
    }

    /// バスの出力（`buf`。タイムラインのサンプル `head` から）にエフェクトを掛け、`gain` ならバスのゲインも掛ける。
    /// 値とゲインは、切れ目と（変わり続けるときは）`FX_STEP` の格子で区切った区間ごとに、`eval_point` の値（区切り方によらない）
    fn bus_out(&mut self, view: &TimelineView, head: i64, bus: &AudioBus, buf: &mut [S], gain: bool) {
        let ch = self.channels;
        let frames = buf.len() / ch;
        let keyed = bus.fx.iter().any(|f| !f.effect.keyframes.is_empty());
        let end_all = head + frames as i64;
        let mut a = 0usize;
        while a < frames {
            let s = head + a as i64;
            let e = self.eval_point(s);
            let frame = view.audio_frame_at_sample(e, self.rate);
            let cur = frame.bus(&bus.key);
            let ramping = cur.is_some_and(|b| b.ramping);
            let seg_end = if keyed || ramping { self.next_bound(s).min(next_grid(s)) } else { self.next_bound(s) };
            let end = seg_end.min(end_all);
            // 変わり続けるゲインは、区間の頭と終わりの値を直線でつなぐ（`mix_range` と同じ）
            let line = cur.filter(|b| b.ramping && gain).and_then(|b| {
                let g1 = view.audio_frame_at_sample(seg_end - 1, self.rate).bus(&bus.key)?.gain;
                Some((e, (seg_end - 1 - e).max(1) as f64, b.gain, g1))
            });
            let k = ((end - s).max(1) as usize).min(frames - a);
            let part = &mut buf[a * ch..(a + k) * ch];
            match cur {
                Some(b) => {
                    self.run_fx(&b.fx, part, s, e, b.speed);
                    if let Some(l) = line {
                        for (i, f) in part.chunks_exact_mut(ch).enumerate() {
                            let g = S::from_f64(line_gain(l, s + i as i64));
                            f.iter_mut().for_each(|x| *x = *x * g);
                        }
                    } else if gain {
                        let g = S::from_f64(b.gain);
                        part.iter_mut().for_each(|x| *x = *x * g);
                    }
                }
                None => {
                    // このバスが鳴っていない（グループのクリップの外）: エフェクトの状態は続け、音は出さない
                    self.run_fx(&bus.fx, part, s, s, bus.speed);
                    if gain {
                        part.iter_mut().for_each(|x| *x = S::ZERO);
                    }
                }
            }
            a += k;
        }
    }

    /// エフェクトの値・ゲインを読むサンプル: `s` を含む格子（`FX_STEP`）の頭。ただし `s` より前の最後の切れ目より前には戻らない。
    /// 呼ぶ側の区切り方（プレビューの 1024 サンプル・書き出しの 1 秒）によらず、同じサンプルには同じ値になる
    fn eval_point(&self, s: i64) -> i64 {
        let i = self.bounds.partition_point(|&b| b <= s);
        let lb = if i > 0 { self.bounds[i - 1] } else { i64::MIN };
        floor_grid(s).max(lb)
    }

    /// `s` より後の最初の切れ目
    fn next_bound(&self, s: i64) -> i64 {
        let i = self.bounds.partition_point(|&b| b <= s);
        self.bounds.get(i).copied().unwrap_or(i64::MAX)
    }

    /// エフェクトの実体を用意し（なければ作る。プラグインがない・作れないものは素通し）、(遅れの合計, 実体を作り直したか遅れが変わったか)。
    /// 変わったときは呼ぶ側が初期化して遅れの分を通し直す（状態や値で遅れが変わるプラグイン）
    fn ensure_fx(&mut self, fx: &[PluginFx]) -> (u32, bool) {
        let mut lat = 0;
        let mut changed = false;
        for f in fx {
            let slot = self.fx.entry(f.key.clone()).or_insert_with(FxSlot::default);
            if slot.id != f.effect.id || slot.state != f.effect.state || slot.mode != f.effect.channel_mode {
                slot.id = f.effect.id.clone();
                slot.state = f.effect.state.clone();
                slot.mode = f.effect.channel_mode;
                slot.info = lemonteavideo_plugin::registry::usable(&f.effect.id);
                slot.inst = match lemonteavideo_plugin::registry::create_audio(&f.effect, self.rate, 4096, !self.preview_limit, self.layout) {
                    Ok(i) => Some(i),
                    Err(e) => {
                        if !self.fx_warned.contains_key(&f.key) {
                            let m = tf!("音声のエフェクトを素通しにします ({}): {e}", lemonteavideo_plugin::registry::name_of(&f.effect));
                            eprintln!("{m}");
                            self.fx_warned.insert(f.key.clone(), m);
                        }
                        None
                    }
                };
                changed = true;
            }
            let l = slot.inst.as_ref().map(|i| i.latency()).unwrap_or(0);
            if l != slot.lat {
                slot.lat = l;
                slot.lines.clear();
                changed = true;
            }
            lat += l;
        }
        (lat, changed)
    }

    fn reset_fx(&mut self, fx: &[PluginFx]) {
        for f in fx {
            if let Some(s) = self.fx.get_mut(&f.key) {
                if let Some(i) = s.inst.as_mut() {
                    i.reset();
                }
                s.lines.clear();
            }
        }
    }

    /// エフェクトを順に掛ける（インターリーブ。プラグインには f32 で渡す）。`buf` はタイムラインのサンプル `head` から、
    /// `fx` の値の時刻（`local`）はサンプル `at` のもの（タイムラインの 1 秒で `speed` 秒進む）。
    /// キーフレームのある値は `FX_STEP` の格子ごとに読み直す（`eval_point`。区切り方によらず同じ値）
    fn run_fx(&mut self, fx: &[PluginFx], buf: &mut [S], head: i64, at: i64, speed: f64) {
        if fx.iter().all(|f| self.fx.get(&f.key).is_none_or(|s| s.inst.is_none())) {
            return;
        }
        let ch = self.channels;
        let rate = self.rate as f64;
        let keyed = fx.iter().any(|f| !f.effect.keyframes.is_empty());
        let mut f32buf: Vec<f32> = buf.iter().map(|x| x.to_f32()).collect();
        let frames = f32buf.len() / ch;
        let end_all = head + frames as i64;
        let mut a = 0usize;
        while a < frames {
            let s = head + a as i64;
            let (end, e) = if keyed { (next_grid(s).min(end_all), self.eval_point(s)) } else { (end_all, at) };
            let b = (end - head) as usize;
            let part = &mut f32buf[a * ch..b * ch];
            for f in fx {
                let Some(slot) = self.fx.get_mut(&f.key) else { continue };
                let Some(i) = slot.inst.as_mut() else { continue };
                let values = f.effect.values_at(f.local + (e - at) as f64 / rate * speed);
                lemonteavideo_plugin::registry::process_audio(i.as_mut(), part, ch, &values);
                let done = i.channels();
                slot.delay_rest(part, ch, done);
            }
            a = b;
        }
        for (d, s) in buf.iter_mut().zip(&f32buf) {
            // プラグインの異常値（NaN・無限大）は、ほかの音や音声の機器に広げず無音にする
            *d = if s.is_finite() { S::from_f32(*s) } else { S::ZERO };
        }
    }

    /// 1 本にまとめて読んだ音 `mono`（`frames` サンプル。足りない分は無音）を、パン `pan` でミックスのチャンネルの並びに振り分ける。
    /// 先頭はタイムラインのサンプル `s0`・素材の中の時刻 `t0`（タイムラインの 1 秒で `speed` 秒進む）。
    /// 動くパンは `FX_STEP` の格子の位置でゲインを出し、その間をサンプルごとに直線でつなぐ（区切り方によらず同じ音。段差の音が出ない）
    fn spread(&self, mono: &[S], pan: &crate::timeline::PanAt, frames: usize, s0: i64, t0: f64, speed: f64) -> Vec<S> {
        let ch = self.channels;
        let mut out = vec![S::ZERO; frames * ch];
        if !pan.moves() {
            let g: Vec<S> = pan.pan.gains(self.layout).into_iter().map(S::from_f64).collect();
            for (i, x) in mono.iter().take(frames).enumerate() {
                for (c, gc) in g.iter().enumerate() {
                    out[i * ch + c] = *x * *gc;
                }
            }
            return out;
        }
        let rate = self.rate as f64;
        let gains_at = |s: i64| pan.at(t0 + (s - s0) as f64 / rate * speed).gains(self.layout);
        let mut grid = i64::MIN;
        let (mut ga, mut gb) = (Vec::new(), Vec::new());
        for (i, x) in mono.iter().take(frames).enumerate() {
            let s = s0 + i as i64;
            let g0 = floor_grid(s);
            if g0 != grid {
                grid = g0;
                ga = gains_at(g0);
                gb = gains_at(g0 + FX_STEP);
            }
            let f = (s - g0) as f64 / FX_STEP as f64;
            for c in 0..ch {
                out[i * ch + c] = *x * S::from_f64(ga[c] + (gb[c] - ga[c]) * f);
            }
        }
        out
    }

    /// `start` から `n` サンプルの、`parent` に足し合わせる音（素材のクリップ）を `out` に足し、
    /// その間に `parent` の中にあったバスを返す（`mix_level` が足し合わせる）
    fn mix_range(&mut self, view: &TimelineView, start: i64, n: usize, parent: Option<&str>, out: &mut [S]) -> Result<Vec<AudioBus>> {
        let project = self.project.clone();
        let rate = self.rate as f64;
        let mut found: Vec<AudioBus> = Vec::new();
        let mut done = 0usize;
        while done < n {
            let abs = start + done as i64;
            let frame = self.frame_at(view, abs);
            for b in frame.buses.iter().filter(|b| b.parent.as_deref() == parent) {
                if !found.iter().any(|x| x.key == b.key) {
                    found.push(b.clone());
                }
            }
            let contributors: Vec<AudioContributor> = frame.sources.into_iter().filter(|c| c.bus.as_deref() == parent).collect();
            // フェード・トランジション中はゲインが変わり続けるので、`FX_STEP` の格子（と切れ目）で区切り、区間の頭と終わりのゲインを
            // 直線でつなぐ（段にすると短いフェードがプチッと鳴る。区切り方によらず同じ音）
            let next_b = self.next_bound(abs);
            let ramping = contributors.iter().any(|c| c.ramping);
            let seg_end = if ramping { next_b.min(next_grid(abs)) } else { next_b };
            let k = ((seg_end - abs).max(1) as usize).min(4096).min(n - done);
            let ramp = ramping.then(|| {
                let gains = |s: i64| -> Vec<(String, f64)> { self.frame_at(view, s).sources.into_iter().filter(|c| c.bus.as_deref() == parent).map(|c| (c.media_id, c.gain)).collect() };
                let s0 = self.eval_point(abs);
                (s0, seg_end - 1, gains(s0), gains(seg_end - 1))
            });
            let count = contributors.len();
            // 同じ素材を同じブロックで 2 回以上使うときに、同じ読み込みを取り合わないよう使ったものを覚える
            let mut used: Vec<(ReaderKey, usize)> = Vec::new();
            // 壊れた音を出した読み込み（このブロックのあとで捨て、次に鳴らすときに開き直す）
            let mut broken: Vec<ReaderKey> = Vec::new();
            let tol = 0.5 / rate;
            // 位置がそのまま続く読み込みを先に割り当て、残りをシーク（または新しく開く）にする。
            // 速度を変えたクリップの位置は素材の中の時刻（ブロックの頭の値。続きの判定もそれで）
            // エフェクトの遅れの分だけ先から読む（遅れのあるクリップは、読み込みの位置もその分だけ先にある）
            let mut order: Vec<(AudioContributor, Option<usize>)> = Vec::with_capacity(contributors.len());
            let mut leads: Vec<u32> = Vec::with_capacity(contributors.len());
            for c in contributors {
                let (lead, changed) = if c.fx.is_empty() { (0, false) } else { self.ensure_fx(&c.fx) };
                let fresh = !c.fx.is_empty() && (changed || self.fx_next.get(&c.fx[0].key) != Some(&abs));
                leads.push(if fresh { u32::MAX } else { lead });
                let want = c.media_time + lead as f64 / rate * c.speed;
                let key = reader_key(&c);
                let hit = if fresh { None } else { self.readers.get(&key).and_then(|v| v.iter().enumerate().find(|(i, r)| !used.contains(&(key.clone(), *i)) && (r.position() - want).abs() <= tol).map(|(i, _)| i)) };
                if let Some(i) = hit {
                    used.push((key, i));
                }
                order.push((c, hit));
            }
            for (ci, ((c, hit), lead_mark)) in order.into_iter().zip(leads).enumerate() {
                // 区間の頭のサンプル・長さ・両端のゲイン（区間の中では鳴る音の並びは変わらない）
                let line = ramp.as_ref().filter(|r| c.ramping && r.2.len() == count && r.3.len() == count && r.2[ci].0 == c.media_id && r.3[ci].0 == c.media_id).map(|(s0, e, a, b)| (*s0, (e - s0).max(1) as f64, a[ci].1, b[ci].1));
                let key = reader_key(&c);
                let AudioContributor { media_id, stream_index, media_time, gain, speed, change_pitch, fx, pan, .. } = c;
                let direct = key.2;
                if self.failed.contains_key(&key) {
                    continue;
                }
                let idx = match hit {
                    Some(i) => i,
                    None => {
                        let free = self.readers.get(&key).and_then(|v| (0..v.len()).find(|i| !used.contains(&(key.clone(), *i))));
                        match free {
                            Some(i) => i,
                            None => {
                                let resolved = crate::media_path(&project, &media_id, self.use_proxy);
                                self.opened.insert(media_id.clone(), resolved.clone());
                                // プロキシは音声のストリームの番号が元素材と違う（映像 1 本 + 音声に詰め直してある）ので、同じ何番目の音声に直す
                                let Some((path, si)) = crate::audio_path(&project, &media_id, stream_index, self.use_proxy) else { continue };
                                let si = si.map(|i| i as usize);
                                // プロキシに目的の音声トラックがない場合（音声が複数ある素材など）は元素材から読む
                                let lname = if pan.is_some() { AudioLayout::Mono.ffmpeg_name() } else { self.layout.ffmpeg_name() };
                                let opened = open_reader::<S>(&path, si, self.rate, lname, direct, speed, change_pitch).or_else(|e| match crate::media_path(&project, &media_id, false) {
                                    Some(orig) if orig != path => open_reader::<S>(&orig, stream_index.map(|i| i as usize), self.rate, lname, direct, speed, change_pitch),
                                    _ => Err(e),
                                });
                                match opened {
                                    Ok(r) => {
                                        let v = self.readers.entry(key.clone()).or_default();
                                        v.push(r);
                                        v.len() - 1
                                    }
                                    Err(e) => {
                                        let files = std::iter::once(path.clone()).chain(crate::media_path(&project, &media_id, false).filter(|o| *o != path));
                                        self.failed_files.insert(key.clone(), files.map(|p| (modified(&p), p)).map(|(t, p)| (p, t)).collect());
                                        self.failed.insert(key, tf!("音声を開けません {}: {e}", path.display()));
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                };
                used.push((key.clone(), idx));
                // エフェクトの付いた音: 初めて・飛んだあとは、実体を初期化して遅れの分を先に通して捨てる
                let mut lead_secs = 0.0;
                if !fx.is_empty() {
                    let (lead, _) = self.ensure_fx(&fx);
                    if lead_mark == u32::MAX {
                        self.reset_fx(&fx);
                        if lead > 0 {
                            let r = &mut self.readers.get_mut(&key).unwrap()[idx];
                            if (r.position() - media_time).abs() > tol {
                                r.seek(media_time)?;
                            }
                            let mut pre: Vec<S> = Vec::new();
                            r.read(lead as usize, &mut pre)?;
                            if let Some(pan) = &pan {
                                pre = self.spread(&pre, pan, lead as usize, abs, media_time, speed);
                            }
                            pre.resize(lead as usize * self.channels, S::ZERO);
                            self.run_fx(&fx, &mut pre, abs - lead as i64, abs, speed);
                        }
                    }
                    lead_secs = lead as f64 / rate * speed;
                }
                let r = &mut self.readers.get_mut(&key).unwrap()[idx];
                if (r.position() - (media_time + lead_secs)).abs() > tol {
                    r.seek(media_time + lead_secs)?;
                }
                self.tmp.clear();
                r.read(k, &mut self.tmp)?;
                if let Some(e) = r.read_error() {
                    if !self.broken_reads.iter().any(|b| b == e) {
                        self.broken_reads.push(e.to_string());
                    }
                }
                // デコーダーの状態が崩れた（激しいシークのあとの .ts など）とても大きな値は鳴らさない（爆音を防ぐ）
                if lemonteavideo_media::fragile::broken_audio(&self.tmp) {
                    eprintln!("音声が壊れているので鳴らさずに開き直します: {media_id} {:.2} 秒", media_time);
                    broken.push(key);
                    continue;
                }
                if let Some(pan) = &pan {
                    // 遅れのあるエフェクトの付いた音は、遅れの分だけ先の位置の音を読んでいる
                    self.tmp = self.spread(&self.tmp, pan, k, abs + (lead_secs * rate / speed).round() as i64, media_time + lead_secs, speed);
                }
                if !fx.is_empty() {
                    let mut t = std::mem::take(&mut self.tmp);
                    t.resize(k * self.channels, S::ZERO);
                    self.run_fx(&fx, &mut t, abs, abs, speed);
                    self.tmp = t;
                    self.fx_next.insert(fx[0].key.clone(), abs + k as i64);
                }
                let g = S::from_f64(gain);
                let ch = self.channels;
                let dst = &mut out[done * ch..(done + k) * ch];
                if let Some(l) = line {
                    for (i, (m, x)) in dst.chunks_exact_mut(ch).zip(self.tmp.chunks_exact(ch)).enumerate() {
                        let g = S::from_f64(line_gain(l, abs + i as i64));
                        for (m, x) in m.iter_mut().zip(x) {
                            *m += *x * g;
                        }
                    }
                } else {
                    for (m, x) in dst.iter_mut().zip(&self.tmp) {
                        *m += *x * g;
                    }
                }
            }
            for key in broken {
                self.readers.remove(&key);
            }
            done += k;
        }
        Ok(found)
    }
}

/// 音に関わるタイムラインの設定（`Mixer::first_change`。色・解像度などの映像だけの設定は入れない）。
/// タイムライン全体のエフェクトは、掛からないビットパーフェクトでは比べない
fn audio_settings(s: &lemonteavideo_core::SequenceSettings) -> impl PartialEq + '_ {
    let master = (s.audio_processing != AudioProcessing::BitPerfect).then_some(&s.audio_plugins);
    (s.sample_rate, s.frame_rate, s.edit_extended, &s.loudness, s.audio_processing, s.audio_layout, master)
}

/// タイムライン全体のエフェクトの実体の鍵（の頭）
const MASTER_KEY: &str = "timeline";

/// タイムライン全体の有効なエフェクト (`SequenceSettings::audio_plugins`)。値の時刻はタイムラインの時刻
/// (`local` 0 秒 = サンプル 0 として `run_fx` に渡す)
fn master_fx(project: &Project, seq_id: &str) -> Vec<PluginFx> {
    let Some(s) = project.sequence(seq_id) else { return Vec::new() };
    s.settings.audio_plugins.iter().enumerate().filter(|(_, e)| e.enabled).map(|(i, e)| PluginFx { key: format!("{MASTER_KEY}#{i}"), effect: e.clone(), local: 0.0, fps: 0.0, seq: (0, 0) }).collect()
}

/// 素材の音に関わる所（`Mixer::first_change`。映像の処理・フォルダ・指紋は入れない）
fn media_audio(m: Option<&lemonteavideo_core::Media>) -> Option<impl PartialEq + '_> {
    m.map(|m| (&m.path, &m.relative_path, &m.home_path, m.info.as_ref().map(|i| (&i.audio, i.duration)), &m.proxy))
}

/// プラグインを掛けない（`fx_on` が false。ビットパーフェクト）なら、所をなくしてエフェクトとパンを外す（`Mixer::frame_at`）
fn strip_fx(f: AudioFrame, fx_on: bool) -> AudioFrame {
    if fx_on {
        return f;
    }
    let mut sources = f.flatten();
    for s in &mut sources {
        s.fx.clear();
        s.pan = None;
    }
    AudioFrame { sources, buses: Vec::new() }
}

/// ファイルの更新日時（なければ None）
fn modified(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// キーフレームのある値・変わり続けるゲインを読み直す間隔（サンプル。タイムラインの先頭からの格子）
const FX_STEP: i64 = 256;

/// 直線でつなぐゲイン（頭のサンプル, 長さ, 頭の値, 終わりの値）の、サンプル `s` の値
fn line_gain((s0, len, a, b): (i64, f64, f64, f64), s: i64) -> f64 {
    a + (b - a) * (s - s0) as f64 / len
}

fn floor_grid(s: i64) -> i64 {
    s.div_euclid(FX_STEP) * FX_STEP
}

fn next_grid(s: i64) -> i64 {
    floor_grid(s) + FX_STEP
}

/// 音声のプラグインを掛けるか: ビットパーフェクトのタイムラインでは掛けない（ユーザーの方針。プレビューも書き出しも。
/// 書き出しは素材のサンプルをそのまま並べる `crate::bitperfect`）
pub fn fx_enabled(project: &Project, seq_id: &str) -> bool {
    !project.sequence(seq_id).is_some_and(|s| s.settings.audio_processing == AudioProcessing::BitPerfect)
}

/// エフェクトの実体（`PluginFx::key` ごと）。作ったときのプラグインの ID と状態（変わったら作り直す）、
/// 遅れ（変わったら初期化し直す）、プラグインを通らないチャンネルの遅らせる列
#[derive(Default)]
struct FxSlot {
    id: String,
    state: Option<String>,
    /// ステレオまでのプラグインの掛け方（変わったら実体を作り直す）
    mode: lemonteavideo_core::PluginChannels,
    /// 実体を作ったときの一覧での中身（`registry::usable`。一覧が変わったときに比べる）
    info: Option<lemonteavideo_plugin::PluginInfo>,
    inst: Option<Box<dyn lemonteavideo_plugin::AudioEffect>>,
    lat: u32,
    lines: Vec<std::collections::VecDeque<f32>>,
}

impl FxSlot {
    /// プラグインを通らないチャンネル（頭から `done` 本より後ろ。ステレオまでのプラグインを前の L/R だけに掛けたとき）を、
    /// プラグインの遅れの分だけ遅らせる
    fn delay_rest(&mut self, buf: &mut [f32], ch: usize, done: usize) {
        if ch <= done || self.lat == 0 {
            return;
        }
        let first = done;
        let extra = ch - done;
        if self.lines.len() != extra {
            self.lines = (0..extra).map(|_| std::iter::repeat_n(0.0, self.lat as usize).collect()).collect();
        }
        for frame in buf.chunks_exact_mut(ch) {
            for (j, line) in self.lines.iter_mut().enumerate() {
                let x = &mut frame[first + j];
                line.push_back(*x);
                *x = line.pop_front().unwrap_or(0.0);
            }
        }
    }
}

/// プレビュー用のミキサー: タイムラインの「音声の内部処理」の型（64-bit float なら f64、ほかは f32。
/// ビットパーフェクトのタイムラインも、プレビューは機器に合わせて変換して鳴らすので f32）でミックスし、f32 で返す。
/// 設定が変わったら作り直す（開いている素材は開き直しになる）
pub struct PreviewMixer {
    inner: PreviewInner,
    seq_id: String,
    rate: u32,
    use_proxy: bool,
    preview_limit: bool,
}

enum PreviewInner {
    F32(Mixer<f32>),
    F64(Mixer<f64>, Vec<f64>),
}

/// プレビューのミキサーの形（64-bit float でミックスするか、チャンネルの並び）。変わるとミキサーを作り直す
pub fn preview_format(project: &Project, seq_id: &str) -> (bool, AudioLayout) {
    (wants_f64(project, seq_id), mix_layout(project, seq_id))
}

/// 再生中の編集で、溜めた音がどう変わるか（`PreviewMixer::set_project_from`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditChange {
    /// 変わらない（溜めた音をそのまま鳴らしてよい）
    Same,
    /// このサンプルまでは同じで、その後ろから変わる
    From(i64),
    /// 内部処理の型・チャンネルの並びが変わり、ミキサーを作り直した
    Rebuilt,
}

fn wants_f64(project: &Project, seq_id: &str) -> bool {
    project.sequence(seq_id).is_some_and(|s| s.settings.audio_processing == AudioProcessing::Float64)
}

impl PreviewMixer {
    pub fn new(project: Arc<Project>, seq_id: &str, rate: u32, use_proxy: bool) -> Self {
        let inner = Self::make(project, seq_id, rate, use_proxy, false);
        PreviewMixer { inner, seq_id: seq_id.to_string(), rate, use_proxy, preview_limit: false }
    }

    fn make(project: Arc<Project>, seq_id: &str, rate: u32, use_proxy: bool, limit: bool) -> PreviewInner {
        let f64 = wants_f64(&project, seq_id);
        match (f64, limit) {
            (true, true) => PreviewInner::F64(Mixer::new(project, seq_id, rate, use_proxy).with_preview_limiter(), Vec::new()),
            (true, false) => PreviewInner::F64(Mixer::new(project, seq_id, rate, use_proxy), Vec::new()),
            (false, true) => PreviewInner::F32(Mixer::new(project, seq_id, rate, use_proxy).with_preview_limiter()),
            (false, false) => PreviewInner::F32(Mixer::new(project, seq_id, rate, use_proxy)),
        }
    }

    /// `Mixer::with_preview_limiter` と同じ
    pub fn with_preview_limiter(mut self) -> Self {
        self.preview_limit = true;
        self.inner = match self.inner {
            PreviewInner::F32(m) => PreviewInner::F32(m.with_preview_limiter()),
            PreviewInner::F64(m, b) => PreviewInner::F64(m.with_preview_limiter(), b),
        };
        self
    }

    /// 64-bit float でミックスしているか
    pub fn is_f64(&self) -> bool {
        matches!(self.inner, PreviewInner::F64(..))
    }

    /// ミックスのチャンネルの並び（`render` の出力のチャンネル数はこの数）
    pub fn layout(&self) -> AudioLayout {
        match &self.inner {
            PreviewInner::F32(m) => m.layout(),
            PreviewInner::F64(m, _) => m.layout(),
        }
    }

    pub fn channels(&self) -> usize {
        self.layout().channels()
    }

    pub fn set_project(&mut self, project: Arc<Project>) {
        if preview_format(&project, &self.seq_id) != (self.is_f64(), self.layout()) {
            self.inner = Self::make(project, &self.seq_id, self.rate, self.use_proxy, self.preview_limit);
            return;
        }
        match &mut self.inner {
            PreviewInner::F32(m) => m.set_project(project),
            PreviewInner::F64(m, _) => m.set_project(project),
        }
    }

    /// `Mixer::set_project_from`。内部処理の型・チャンネルの並びが変わってミキサーを作り直したときは `EditChange::Rebuilt`
    /// （溜めた音とは並びが違うことがあるので、呼ぶ側は作り直す）
    pub fn set_project_from(&mut self, project: Arc<Project>, from: i64, to: i64) -> EditChange {
        if preview_format(&project, &self.seq_id) != (self.is_f64(), self.layout()) {
            self.inner = Self::make(project, &self.seq_id, self.rate, self.use_proxy, self.preview_limit);
            return EditChange::Rebuilt;
        }
        let r = match &mut self.inner {
            PreviewInner::F32(m) => m.set_project_from(project, from, to),
            PreviewInner::F64(m, _) => m.set_project_from(project, from, to),
        };
        r.map_or(EditChange::Same, EditChange::From)
    }

    /// `Mixer::resume_point`
    pub fn resume_point(&self, s: i64, floor: i64) -> i64 {
        match &self.inner {
            PreviewInner::F32(m) => m.resume_point(s, floor),
            PreviewInner::F64(m, _) => m.resume_point(s, floor),
        }
    }

    pub fn failures(&self) -> Vec<String> {
        match &self.inner {
            PreviewInner::F32(m) => m.failures().cloned().collect(),
            PreviewInner::F64(m, _) => m.failures().cloned().collect(),
        }
    }

    /// `Mixer::render` と同じ（`out` に足す。`channels()` チャンネル）。64-bit float のときは f64 でミックスしてから f32 にする
    pub fn render(&mut self, start: i64, n: usize, out: &mut [f32]) -> Result<()> {
        match &mut self.inner {
            PreviewInner::F32(m) => m.render(start, n, out),
            PreviewInner::F64(m, buf) => {
                buf.clear();
                buf.extend(out[..n * m.channels].iter().map(|v| *v as f64));
                m.render(start, n, buf)?;
                for (o, v) in out.iter_mut().zip(buf.iter()) {
                    *o = *v as f32;
                }
                Ok(())
            }
        }
    }
}

/// 切れ目の時刻 `b` 秒から鳴り方が変わる最初のサンプル（その頭の時刻が `b` 以上になる最初のサンプル）。
/// 四捨五入だと、サンプルの間にある切れ目 (29.97 のフレームの頭など) の手前のサンプルから区切ってしまい、
/// その区切りの頭ではまだ切れ目の前なので、次の区切りまで (最大 4096 サンプル) 新しいクリップが鳴らなかった
fn bound_sample(b: f64, rate: u32) -> i64 {
    (b * rate as f64 - 1e-6).ceil() as i64
}

#[cfg(test)]
mod tests {
    #[test]
    fn bound_sample_is_first_sample_at_or_after() {
        // サンプルの頭ちょうど (f64 の誤差があっても) はそのサンプル
        assert_eq!(super::bound_sample(5.0 / 48000.0, 48000), 5);
        assert_eq!(super::bound_sample(1.0, 48000), 48000);
        // 29.97 の 2 フレーム目の頭 (3203.2 サンプル) は次のサンプルから
        assert_eq!(super::bound_sample(2.0 * 1001.0 / 30000.0, 48000), 3204);
        assert_eq!(super::bound_sample(0.0, 48000), 0);
    }

    /// サンプル単位で置いた音声クリップは、ミキサー (プレビューと書き出し) でもちょうどそのサンプルから鳴る:
    /// 頭を 5 サンプル後ろにすると、出力も 5 サンプル後ろにずれるだけ
    #[test]
    fn sample_offset_clip_shifts_output_exactly() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::*;
        let wav = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/master.wav");
        if !wav.exists() {
            eprintln!("testmedia がないので飛ばす");
            return;
        }
        const RATE: u32 = 48000;
        let render = |start: Rational| {
            let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(30), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: RATE, title: None }] };
            let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
            let m = ed.apply(Command::AddMedia { path: wav.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
            let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
            let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
            let src = ClipSource::Media { media_id: m, stream_index: None };
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at, source: src, start, source_in: Rational::integer(10), duration: Rational::integer(2), link: None }).unwrap();
            let mut mixer = super::Mixer::new(std::sync::Arc::new(ed.project.clone()), &seq, RATE, false);
            let n = RATE as usize / 2;
            let mut buf = vec![0f32; n * 2];
            mixer.render(RATE as i64, n, &mut buf).unwrap();
            buf
        };
        let base = render(Rational::integer(1));
        let shifted = render(Rational::integer(1) + Rational::new(5, RATE as i64));
        assert!(base.iter().any(|x| x.abs() > 1e-4), "素材の 10 秒からが無音");
        assert!(shifted[..10].iter().all(|x| *x == 0.0));
        let k = base.len() - 10;
        assert_eq!(&shifted[10..], &base[..k]);
    }
}

/// 1〜8ch のミックス（タイムラインの「チャンネル」とクリップの「チャンネルの割り当て」）
#[cfg(test)]
mod channel_tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::*;
    use std::path::{Path, PathBuf};

    const R: u32 = 48000;

    /// 16 ビットの WAV（WAVE_FORMAT_EXTENSIBLE、`mask` は話者の位置のビット）。値は `f(サンプル, チャンネル)`
    fn wav16(path: &Path, ch: u16, mask: u32, frames: usize, f: impl Fn(usize, usize) -> i16) {
        let mut data = Vec::with_capacity(frames * ch as usize * 2);
        for i in 0..frames {
            for c in 0..ch as usize {
                data.extend_from_slice(&f(i, c).to_le_bytes());
            }
        }
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(60 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&0xFFFEu16.to_le_bytes());
        b.extend_from_slice(&ch.to_le_bytes());
        b.extend_from_slice(&R.to_le_bytes());
        b.extend_from_slice(&(R * ch as u32 * 2).to_le_bytes());
        b.extend_from_slice(&(ch * 2).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(&22u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(&mask.to_le_bytes());
        b.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// 位置とチャンネルから決まる疑似乱数（16 ビットの全域）
    fn noise(i: usize, c: usize) -> i16 {
        let mut x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (c as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 31;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        (x >> 48) as i16
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lemonteavideo-mc-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// タイムライン（チャンネルの並び `layout`）の頭に、素材 `path` を 1 秒置いたプロジェクト。(プロジェクト, タイムライン, クリップ)
    fn project(layout: AudioLayout, path: &Path, map: ChannelMap) -> (Project, String, String) {
        let st = SequenceSettings { audio_layout: layout, sample_rate: R, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let track = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(2), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: R, title: None }] };
        let m = ed.apply(Command::AddMedia { path: path.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m, stream_index: None };
        let c = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: track, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap().created[0].clone();
        ed.apply(Command::SetClipChannelMap { timeline_id: seq.clone(), clip_ids: vec![c.clone()], channel_map: map }).unwrap();
        (ed.project, seq, c)
    }

    /// ミキサーの出力（先頭から n サンプル、インターリーブ）
    fn mix(p: Project, seq: &str, n: usize) -> (usize, Vec<f32>) {
        let mut m = Mixer::<f32>::new(Arc::new(p), seq, R, false);
        let ch = m.channels;
        let mut buf = vec![0f32; n * ch];
        m.render(0, n, &mut buf).unwrap();
        assert_eq!(m.failures().count(), 0);
        (ch, buf)
    }

    fn v16(x: i16) -> f32 {
        x as f32 / 32768.0
    }

    /// ステレオのタイムラインの出力は、以前の読み込み（ステレオに変換、`open_as(.., 2)`）と同じ（モノラル・ステレオ・5.1 の素材）
    #[test]
    fn stereo_timeline_matches_previous_reader() {
        let d = dir("st");
        let n = 4800;
        for (ch, mask) in [(1u16, 0x4u32), (2, 0x3), (6, 0x3F)] {
            let w = d.join(format!("s{ch}.wav"));
            wav16(&w, ch, mask, R as usize * 2, noise);
            let (p, seq, _) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
            let (oc, got) = mix(p, &seq, n);
            assert_eq!(oc, 2);
            let mut r = AudioReader::<f32>::open_as(&w, None, R, 2).unwrap();
            let mut want = Vec::new();
            r.read(n, &mut want).unwrap();
            assert!(got == want, "{ch}ch: ステレオのタイムラインの出力が以前と違う");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 自動: 5.1 の素材は 5.1 のタイムラインでそのまま。ステレオの素材は 5.1 の L / R にだけ入る。
    /// 5.1 → ステレオは C とサラウンドを L / R に混ぜ、LFE は捨てる
    #[test]
    fn auto_conversion() {
        let d = dir("auto");
        let n = 2400;
        // 5.1 → 5.1: 値がそのまま
        let w51 = d.join("a51.wav");
        wav16(&w51, 6, 0x3F, R as usize * 2, noise);
        let (p, seq, _) = project(AudioLayout::L5_1, &w51, ChannelMap::Auto);
        let (ch, got) = mix(p, &seq, n);
        assert_eq!(ch, 6);
        for i in 0..n {
            for c in 0..6 {
                assert_eq!(got[i * 6 + c], v16(noise(i, c)), "サンプル {i} の {c}ch");
            }
        }
        // ステレオ → 5.1: L / R だけ
        let w2 = d.join("a2.wav");
        wav16(&w2, 2, 0x3, R as usize * 2, noise);
        let (p, seq, _) = project(AudioLayout::L5_1, &w2, ChannelMap::Auto);
        let (_, got) = mix(p, &seq, n);
        for i in 0..n {
            assert_eq!(got[i * 6], v16(noise(i, 0)));
            assert_eq!(got[i * 6 + 1], v16(noise(i, 1)));
            assert!(got[i * 6 + 2..i * 6 + 6].iter().all(|v| *v == 0.0), "L / R 以外に入った");
        }
        // 5.1 → ステレオ: C だけの音は左右に同じだけ（元より小さく）、LFE だけの音は消える
        for (only, name) in [(2usize, "C"), (3, "LFE"), (4, "Lb")] {
            let w = d.join(format!("only{only}.wav"));
            wav16(&w, 6, 0x3F, R as usize * 2, |i, c| if c == only { noise(i, 0) / 2 } else { 0 });
            let (p, seq, _) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
            let (_, got) = mix(p, &seq, n);
            let peak_l = got.iter().step_by(2).fold(0f32, |a, v| a.max(v.abs()));
            let peak_r = got.iter().skip(1).step_by(2).fold(0f32, |a, v| a.max(v.abs()));
            let src = (0..n).map(|i| v16(noise(i, 0) / 2).abs()).fold(0f32, f32::max);
            match name {
                "C" => assert!((peak_l - peak_r).abs() < 1e-6 && peak_l > 0.1 * src && peak_l < src, "C: {peak_l} {peak_r} / {src}"),
                "LFE" => assert!(peak_l == 0.0 && peak_r == 0.0, "LFE が鳴った: {peak_l} {peak_r}"),
                _ => assert!(peak_l > 0.1 * src && peak_r == 0.0, "Lb: {peak_l} {peak_r}"),
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// そのまま: 素材の c 番目をタイムラインの c 番目に。余りは捨て、足りない分は無音。値は変えない
    /// 左チャンネルの、`a`〜`b` 秒の正弦波の周波数（0 を上へ横切る回数から）
    fn freq(buf: &[f32], ch: usize, a: f64, b: f64) -> f64 {
        let (i0, i1) = ((a * R as f64) as usize, (b * R as f64) as usize);
        let up = (i0..i1 - 1).filter(|&i| buf[i * ch] <= 0.0 && buf[(i + 1) * ch] > 0.0).count();
        up as f64 / (b - a)
    }

    /// 速度を変えたクリップ: 素材を速度に合わせて読む。音程を保つときは同じ高さ、変えるときは速度の倍の高さ。
    /// クリップの長さ (素材 1 秒 ÷ 速度) で鳴り終わり、小さく区切って読んでも続けて読んだのと同じ高さ
    #[test]
    fn speed_changes_audio() {
        let d = dir("speed");
        let w = d.join("sine.wav");
        wav16(&w, 2, 0x3, R as usize * 2, |i, _| ((i as f64 * 440.0 * std::f64::consts::TAU / R as f64).sin() * 12000.0) as i16);
        for (sp, pitch, want, dur) in [(2i64, false, 440.0, 0.5), (2, true, 880.0, 0.5), (-2, true, 220.0, 2.0), (-2, false, 440.0, 2.0)] {
            let (p, seq, c) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
            let speed = if sp > 0 { Rational::integer(sp) } else { Rational::new(1, -sp) };
            let mut ed = Editor::new(p);
            ed.apply(Command::SetClipSpeed { timeline_id: seq.clone(), clip_ids: vec![c.clone()], speed, change_pitch: pitch, ripple: false, keep_duration: false, linked: true }).unwrap();
            let cl = ed.project.sequence(&seq).unwrap().tracks[0].clips[0].clone();
            assert!((cl.duration.as_f64() - dur).abs() < 1e-9);
            let n = (R as f64 * (dur + 0.2)) as usize;
            let (ch, got) = mix(ed.project.clone(), &seq, n);
            let f = freq(&got, ch, 0.1, dur - 0.1);
            assert!((f - want).abs() < want * 0.02, "速度 {speed} 音程を変える {pitch}: {f} Hz (期待 {want})");
            // 終わったあとは無音
            assert!(got[((dur + 0.05) * R as f64) as usize * ch..].iter().all(|v| *v == 0.0), "速度 {speed}: 終わりのあとに音");
            // 小さく区切って読んでも同じ高さ（途中で読み直さない）
            let mut m = Mixer::<f32>::new(Arc::new(ed.project.clone()), &seq, R, false);
            let mut buf = vec![0f32; n * ch];
            let mut at = 0;
            while at < n {
                let k = 700.min(n - at);
                m.render(at as i64, k, &mut buf[at * ch..(at + k) * ch]).unwrap();
                at += k;
            }
            let f2 = freq(&buf, ch, 0.1, dur - 0.1);
            assert!((f2 - want).abs() < want * 0.02, "区切って読んだとき {f2} Hz");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn direct_mapping() {
        let d = dir("direct");
        let n = 2400;
        let w6 = d.join("d6.wav");
        wav16(&w6, 6, 0x3F, R as usize * 2, noise);
        // 6ch → ステレオ: 1・2ch 目だけ（混ぜない）
        let (p, seq, _) = project(AudioLayout::Stereo, &w6, ChannelMap::Direct);
        let (_, got) = mix(p, &seq, n);
        for i in 0..n {
            assert_eq!((got[i * 2], got[i * 2 + 1]), (v16(noise(i, 0)), v16(noise(i, 1))));
        }
        // モノラル → 5.1: 1ch 目 (L) だけ
        let w1 = d.join("d1.wav");
        wav16(&w1, 1, 0x4, R as usize * 2, noise);
        let (p, seq, _) = project(AudioLayout::L5_1, &w1, ChannelMap::Direct);
        let (_, got) = mix(p, &seq, n);
        for i in 0..n {
            assert_eq!(got[i * 6], v16(noise(i, 0)));
            assert!(got[i * 6 + 1..i * 6 + 6].iter().all(|v| *v == 0.0));
        }
        // 6ch → 7.1: 6ch 目までそのまま、7・8ch 目は無音
        let (p, seq, _) = project(AudioLayout::L7_1, &w6, ChannelMap::Direct);
        let (_, got) = mix(p, &seq, n);
        for i in 0..n {
            for c in 0..6 {
                assert_eq!(got[i * 8 + c], v16(noise(i, c)));
            }
            assert_eq!((got[i * 8 + 6], got[i * 8 + 7]), (0.0, 0.0));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// N チャンネルのリミッター: どのチャンネルも超えず、下げ幅は全チャンネルで同じ（比が変わらない）
    #[test]
    fn limiter_links_all_channels() {
        let ch = 6;
        let n = 4800;
        let mut buf: Vec<f32> = (0..n * ch).map(|k| {
            let (i, c) = (k / ch, k % ch);
            let s = (i as f32 * 0.05).sin();
            if c == 4 { 1.8 * s } else { 0.3 * s }
        }).collect();
        let orig = buf.clone();
        let mut l = crate::limiter::Limiter::<f32>::with_channels(-1.0, R, 0, ch);
        l.process_in_place(&mut buf);
        let th = 10f32.powf(-1.0 / 20.0);
        assert!(buf.iter().all(|v| v.abs() <= th + 1e-6));
        // その場で処理すると、トゥルーピークの見積もりの分 (TP_HALF) 遅れて出る
        let d = crate::limiter::TP_HALF;
        for i in 0..n - d {
            let (a, b) = (orig[i * ch + 4], orig[i * ch]);
            if b.abs() > 0.05 {
                let ratio_in = a / b;
                let ratio_out = buf[(i + d) * ch + 4] / buf[(i + d) * ch];
                assert!((ratio_in - ratio_out).abs() < 1e-3, "サンプル {i}: {ratio_in} → {ratio_out}");
            }
        }
    }

    /// ラウドネスの重み（BS.1770）: 同じ音でもサラウンドは +1.5 dB、LFE は数えない
    #[test]
    fn loudness_weights() {
        let tone: Vec<f32> = (0..R as usize * 3).map(|i| 0.2 * (i as f32 * 2.0 * std::f32::consts::PI * 1000.0 / R as f32).sin()).collect();
        let measure = |c: usize| {
            let mut m = crate::loudness::meter(AudioLayout::L5_1, R, ebur128::Mode::I).unwrap();
            let mut buf = vec![0f32; tone.len() * 6];
            for (i, v) in tone.iter().enumerate() {
                buf[i * 6 + c] = *v;
            }
            m.add_frames_f32(&buf).unwrap();
            m.loudness_global().unwrap()
        };
        let (l, c, lfe, lb) = (measure(0), measure(2), measure(3), measure(4));
        assert!((l - c).abs() < 0.05, "L {l} C {c}");
        assert!((lb - l - 1.5).abs() < 0.1, "L {l} Lb {lb}");
        assert!(lfe.is_infinite() || lfe < -70.0, "LFE {lfe}");
    }

    /// 書き出し: 5.1 / 7.1 のタイムラインを PCM・FLAC・AAC・Opus で書き出すと、チャンネル数と並びがそのまま。
    /// Opus の 2.1 は止める
    #[test]
    fn export_multichannel() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let d = dir("exp");
        for (layout, mask) in [(AudioLayout::L5_1, 0x3Fu32), (AudioLayout::L7_1, 0x63F)] {
            let ch = layout.channels();
            let w = d.join(format!("e{ch}.wav"));
            wav16(&w, ch as u16, mask, R as usize * 2, |i, c| noise(i, c) / 4);
            let (mut p, seq, _) = project(layout, &w, ChannelMap::Auto);
            let mut st = p.sequence(&seq).unwrap().settings.clone();
            (st.width, st.height, st.frame_rate) = (64, 36, Rational::integer(30));
            let mut ed = Editor::new(p);
            ed.apply(Command::SetTimelineSettings { timeline_id: seq.clone(), settings: st, adjust: None }).unwrap();
            p = ed.project;
            for (codec, ext) in [("pcm_s24le", "mov"), ("flac", "mkv"), ("aac", "mp4"), ("libopus", "mkv")] {
                let out = d.join(format!("o{ch}_{codec}.{ext}"));
                let spec = crate::ExportSpec {
                    timeline_id: seq.clone(),
                    output: out.clone(),
                    ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
                    encoder_args: ["-c:v", "ffv1", "-c:a", codec, "-b:a", "320k"].map(String::from).to_vec(),
                    range: None,
                    size: None,
                    use_proxy: false,
                    decode: lemonteavideo_media::vram::DecodeMode::Cpu,
                    cancel: None,
                    chroma: None,
                    bit_depth: None,
                    chapters: false,
                    gpu: None,
                    frame_rate: None,
                    sdr: false,
                    alpha: Default::default(),
                };
                if codec == "flac" || codec.starts_with("pcm") {
                    let mut a = spec.encoder_args.clone();
                    a.truncate(4);
                    let spec = crate::ExportSpec { encoder_args: a, ..spec };
                    crate::export(&p, &spec, |_| {}).unwrap();
                } else {
                    crate::export(&p, &spec, |_| {}).unwrap();
                }
                let f = lemonteavideo_media::pcm_reader::pcm_format(&out, None).unwrap();
                assert_eq!((f.channels as usize, f.layout.as_deref()), (ch, Some(layout.ffmpeg_name())), "{codec}");
            }
        }
        // Opus は 2.1 に対応しない（ミックスする前に止める）
        assert!(crate::check_audio_layout(&["-c:a".to_string(), "libopus".to_string()], AudioLayout::L2_1).is_err());
        assert!(crate::check_audio_layout(&["-c:a".to_string(), "aac".to_string()], AudioLayout::L2_1).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 3ch 以上: CoreAudio AAC は FFmpeg の AAC に、ビットレートはチャンネル数に合わせる。ステレオは変えない
    #[test]
    fn adapt_args_for_channels() {
        let mut a: Vec<String> = ["-c:a", "aac_at", "-b:a", "320k"].map(String::from).to_vec();
        assert!(crate::adapt_audio_for_channels(&mut a, 2).is_none());
        assert_eq!(a[1], "aac_at");
        assert!(crate::adapt_audio_for_channels(&mut a, 6).is_some());
        assert_eq!((a[1].as_str(), a[3].as_str()), ("aac", "960k"));
        assert!(a.windows(2).any(|w| w == ["-aac_coder", "twoloop"]), "FFmpeg の AAC に替えたら twoloop: {a:?}");
        // CoreAudio AAC の VBR: CoreAudio だけの指定は外し、ビットレートは 320k × チャンネル数 / 2
        let mut a: Vec<String> = ["-c:a", "aac_at", "-aac_at_mode", "vbr", "-q:a", "2", "-aac_at_quality", "1"].map(String::from).to_vec();
        assert!(crate::adapt_audio_for_channels(&mut a, 6).is_some());
        assert_eq!(a, ["-c:a", "aac", "-b:a", "960k", "-aac_coder", "twoloop"]);
        let mut a: Vec<String> = ["-c:a", "pcm_s16le"].map(String::from).to_vec();
        assert!(crate::adapt_audio_for_channels(&mut a, 8).is_none());
    }

    /// 元素材が見つからない素材は、元素材から読む設定（`use_proxy` = false。プレビューの「常に元素材から」）でもプロキシの音を鳴らし、
    /// 元素材が戻ってくる（同じ場所にファイルが戻る・プロジェクトで場所を直す）と元素材の音に戻る
    #[test]
    fn missing_original_plays_proxy() {
        let d = dir("missing-original");
        let (orig, proxy, moved) = (d.join("cam.wav"), d.join("cam_Proxy.wav"), d.join("moved.wav"));
        let _ = std::fs::remove_file(&orig);
        // 元素材は 8192、プロキシは -16384 の一定の値
        wav16(&proxy, 2, 0x3, R as usize, |_, _| -16384);
        let (mut p, seq, _) = project(AudioLayout::Stereo, &orig, ChannelMap::default());
        p.media[0].proxy = Some(ProxyRef { path: proxy.to_string_lossy().into(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None });
        let mut m = Mixer::<f32>::new(Arc::new(p.clone()), &seq, R, false);
        let at = |m: &mut Mixer<f32>, start: i64| {
            let mut buf = vec![0f32; 4800 * 2];
            m.render(start, 4800, &mut buf).unwrap();
            assert_eq!(m.failures().count(), 0);
            buf[2000]
        };
        assert_eq!(at(&mut m, 0), v16(-16384), "元素材がないのにプロキシの音が鳴らない");
        // 元素材が同じ場所に戻ってくる: 続けて鳴らしている間はそのまま、シーク（再生の始め）で元素材に戻る
        wav16(&orig, 2, 0x3, R as usize, |_, _| 8192);
        assert_eq!(at(&mut m, 4800), v16(-16384));
        assert_eq!(at(&mut m, 0), v16(8192), "元素材が戻ったのにプロキシの音のまま");
        // 見つからない場所を指すプロジェクトに差し替えるとプロキシに
        p.media[0].path = moved.to_string_lossy().into();
        m.set_project(Arc::new(p.clone()));
        assert_eq!(at(&mut m, 4800), v16(-16384));
        // 場所を直す（再リンク）と元素材に
        p.media[0].path = orig.to_string_lossy().into();
        m.set_project(Arc::new(p));
        assert_eq!(at(&mut m, 9600), v16(8192), "場所を直したのにプロキシの音のまま");
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 32 ビット float の WAV（ステレオ）。値はどのサンプルも `v`
    fn wav_f32(path: &Path, frames: usize, v: f32) {
        let data: Vec<u8> = (0..frames * 2).flat_map(|_| v.to_le_bytes()).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&3u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&R.to_le_bytes());
        b.extend_from_slice(&(R * 8).to_le_bytes());
        b.extend_from_slice(&8u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// 素材から読んだ音がとても大きい（デコーダーの状態が崩れた .ts など。+60 dB）ときは鳴らさない（爆音を防ぐ）。
    /// 普通の大きさの音（0 dBFS を少し超える float も）はそのまま
    #[test]
    fn broken_audio_is_not_played() {
        let d = dir("broken");
        let (loud, ok) = (d.join("loud.wav"), d.join("ok.wav"));
        wav_f32(&loud, R as usize, 1000.0);
        wav_f32(&ok, R as usize, 1.5);
        let (p, seq, _) = project(AudioLayout::Stereo, &loud, ChannelMap::default());
        let (_, buf) = mix(p, &seq, 4800);
        assert!(buf.iter().all(|x| *x == 0.0), "壊れた音が鳴る: {}", buf[100]);
        let (p, seq, _) = project(AudioLayout::Stereo, &ok, ChannelMap::default());
        let (_, buf) = mix(p, &seq, 4800);
        assert!((buf[100] - 1.5).abs() < 1e-6, "普通の音が鳴らない: {}", buf[100]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 再生を始めた合図（`lemonteavideo_media::fragile::reset`）で、.ts の音声の読み込みは開き直す（続けて鳴らしている途中でも）
    #[test]
    fn fragile_reset_reopens_ts_readers() {
        let d = dir("fragile");
        // 中身は WAV（FFmpeg は中身で形式を決める）。名前だけ .ts
        let ts = d.join("rec.ts");
        wav16(&ts, 2, 0x3, R as usize * 2, |_, _| 8192);
        let (p, seq, _) = project(AudioLayout::Stereo, &ts, ChannelMap::default());
        let mut m = Mixer::<f32>::new(Arc::new(p), &seq, R, false);
        let at = |m: &mut Mixer<f32>, start: i64| {
            let mut buf = vec![0f32; 4800 * 2];
            m.render(start, 4800, &mut buf).unwrap();
            assert_eq!(m.failures().count(), 0);
            buf[2000]
        };
        assert_eq!(at(&mut m, 0), v16(8192));
        // ファイルを書き換える: 開いたままの読み込みは続きを前の中身のまま読む（バッファの分）か、新しい中身を読む。
        // 合図のあとは必ず開き直して新しい中身になる
        wav16(&ts, 2, 0x3, R as usize * 2, |_, _| -16384);
        lemonteavideo_media::fragile::reset();
        assert_eq!(at(&mut m, 4800), v16(-16384), "合図のあとも .ts の読み込みを開き直さない");
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 外部プラグインの音声のエフェクト（試験用の CLAP）: クリップ・トラックに掛かる・遅れを打ち消す・区切って鳴らしても同じ
    #[test]
    fn plugin_effects_on_clip_and_track() {
        test_plugins();
        let d = dir("plugin_fx");
        let wav = d.join("noise.wav");
        wav16(&wav, 2, 3, R as usize * 2, noise);
        let (p0, seq, clip) = project(AudioLayout::Stereo, &wav, ChannelMap::Auto);
        let n = 20000;
        let (_, base) = mix(p0.clone(), &seq, n);
        let gain = |db: f64| {
            let mut e = PluginEffect::new("clap:jp.lemonkaju.test.gain", "Test Gain");
            e.params.insert("0".into(), db);
            e
        };
        let delay = PluginEffect::new("clap:jp.lemonkaju.test.delay", "Test Delay");
        let with_clip = |fx: Vec<PluginEffect>| {
            let mut ed = Editor::new(p0.clone());
            ed.apply(Command::SetClipPlugins { timeline_id: seq.clone(), clip_id: clip.clone(), audio: true, effects: fx }).unwrap();
            ed.project
        };
        let close = |a: &[f32], b: &[f32], k: f32| a.iter().zip(b).all(|(x, y)| (x - y * k).abs() < 1e-5);
        // クリップのゲイン -6 dB
        let (_, half) = mix(with_clip(vec![gain(-6.0206)]), &seq, n);
        assert!(close(&half, &base, 0.5));
        // 64 サンプル遅らせるプラグインでも、遅れを打ち消して同じ位置に鳴る
        let (_, dl) = mix(with_clip(vec![delay.clone(), gain(-6.0206)]), &seq, n);
        assert!(close(&dl, &base, 0.5), "遅れが打ち消されていない");
        // 区切って鳴らしても同じ（続きの位置では初期化しない）
        let mut m = Mixer::<f32>::new(Arc::new(with_clip(vec![delay.clone()])), &seq, R, false);
        let mut parts = vec![0f32; n * 2];
        for k in 0..4 {
            let a = k * n / 4;
            m.render(a as i64, n / 4, &mut parts[a * 2..(a + n / 4) * 2]).unwrap();
        }
        assert!(close(&parts, &base, 1.0), "区切ると変わる");
        // オフにしたエフェクトは掛けない
        let mut off = gain(-20.0);
        off.enabled = false;
        let (_, same) = mix(with_clip(vec![off]), &seq, n);
        assert!(close(&same, &base, 1.0));
        // トラックのエフェクト（遅れのあるものも）
        let tid = p0.sequence(&seq).unwrap().tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().id.clone();
        let mut ed = Editor::new(p0.clone());
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: tid, effects: vec![delay, gain(-6.0206)] }).unwrap();
        let (_, tr) = mix(ed.project, &seq, n);
        assert!(close(&tr, &base, 0.5), "トラックのエフェクト");
        // この PC にないプラグインは素通し
        let (_, missing) = mix(with_clip(vec![PluginEffect::new("clap:jp.example.none", "ないもの")]), &seq, n);
        assert!(close(&missing, &base, 1.0));
        let _ = std::fs::remove_dir_all(&d);
    }

    // --- 全体のかみ合わせの調査 (docs/INTEGRATION_AUDIT.md) の音声の指摘の試験 ---

    /// 試験用の CLAP（Test Gain・Test Delay）を登録する
    fn test_plugins() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let path = Path::new("C:/virtual/render-mixer-audit.clap");
            let entry = unsafe { &*(&lemonteavideo_plugin_testkit::clap_test::clap_entry as *const _ as *const lemonteavideo_plugin::clap_abi::clap_plugin_entry) };
            lemonteavideo_plugin::clap::register_entry(path, entry).unwrap();
            lemonteavideo_plugin::registry::register(lemonteavideo_plugin::clap::inspect(path).unwrap());
        });
    }

    fn gain_fx(db: f64) -> PluginEffect {
        let mut e = PluginEffect::new("clap:jp.lemonkaju.test.gain", "Test Gain");
        e.params.insert("0".into(), db);
        e
    }

    fn delay_fx() -> PluginEffect {
        PluginEffect::new("clap:jp.lemonkaju.test.delay", "Test Delay")
    }

    /// 音声トラックを足して、素材 `path` を頭から 1 秒置く。(トラック, クリップ)
    fn add_audio(ed: &mut Editor, seq: &str, path: &Path, name: &str) -> (String, String) {
        let track = ed.apply(Command::AddTrack { timeline_id: seq.into(), kind: TrackKind::Audio, name: name.into() }).unwrap().created[0].clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(2), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: R, title: None }] };
        let m = ed.apply(Command::AddMedia { path: path.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m, stream_index: None };
        let c = ed.apply(Command::AddClip { timeline_id: seq.into(), track_id: track.clone(), source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap().created[0].clone();
        (track, c)
    }

    /// 区切って鳴らす（`parts` サンプルずつ。プレビューと同じ）
    fn mix_parts(p: Project, seq: &str, n: usize, parts: usize) -> Vec<f32> {
        let mut m = Mixer::<f32>::new(Arc::new(p), seq, R, false);
        let ch = m.channels;
        let mut buf = vec![0f32; n * ch];
        let mut at = 0;
        while at < n {
            let k = parts.min(n - at);
            m.render(at as i64, k, &mut buf[at * ch..(at + k) * ch]).unwrap();
            at += k;
        }
        buf
    }

    fn close(a: &[f32], b: &[f32], k: f32) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y * k).abs() < 1e-5)
    }

    /// 2 本の音声トラック (a・b) のタイムライン。(エディター, タイムライン, [A1, A2], [a, b])
    fn two_tracks(name: &str) -> (Editor, String, [String; 2], [String; 2], PathBuf) {
        let d = dir(name);
        let (wa, wb) = (d.join("a.wav"), d.join("b.wav"));
        wav16(&wa, 2, 3, R as usize * 2, noise);
        wav16(&wb, 2, 3, R as usize * 2, |i, c| noise(i + 7777, c) / 2);
        let (p, seq, ca) = project(AudioLayout::Stereo, &wa, ChannelMap::Auto);
        let t1 = p.sequence(&seq).unwrap().tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().id.clone();
        let mut ed = Editor::new(p);
        let (t2, cb) = add_audio(&mut ed, &seq, &wb, "A2");
        (ed, seq, [t1, t2], [ca, cb], d)
    }

    /// A1 / A4: グループのクリップのエフェクトは、中の音を足し合わせてから 1 回だけ掛ける（実体を中の音で取り合わない）。
    /// 遅れのあるプラグインでも打ち消され、区切って鳴らしても同じ
    #[test]
    fn group_clip_effects_are_a_bus() {
        test_plugins();
        let (mut ed, seq, _, [ca, cb], d) = two_tracks("group_bus");
        let n = 20000;
        let (_, base) = mix(ed.project.clone(), &seq, n);
        let r = ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: vec![ca, cb], name: "g".into() }).unwrap();
        let group_clip = r.created[1].clone();
        let (_, nested) = mix(ed.project.clone(), &seq, n);
        assert!(close(&nested, &base, 1.0), "グループにしただけで音が変わる");
        ed.apply(Command::SetClipPlugins { timeline_id: seq.clone(), clip_id: group_clip, audio: true, effects: vec![delay_fx(), gain_fx(-6.0206)] }).unwrap();
        let (_, got) = mix(ed.project.clone(), &seq, n);
        assert!(close(&got, &base, 0.5), "グループのクリップのエフェクトが足し合わせた音に 1 回掛かっていない");
        let parts = mix_parts(ed.project.clone(), &seq, n, 1024);
        assert!(close(&parts, &base, 0.5), "区切ると変わる");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A16 / A23: グループの中のトラックのエフェクトは、グループを外のタイムラインに置いても掛かる。
    /// グループにするとき、音声トラックの音量・エフェクトは中のトラックに引き継ぐ（グループにしても鳴り方が変わらない）
    #[test]
    fn inner_track_effects_survive_grouping() {
        test_plugins();
        let (mut ed, seq, [_, t2], [ca, cb], d) = two_tracks("inner_track");
        let n = 20000;
        ed.apply(Command::SetTrack { timeline_id: seq.clone(), track_id: t2.clone(), name: None, muted: None, gain_db: Some(-6.0206) }).unwrap();
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: t2, effects: vec![delay_fx(), gain_fx(-6.0206)] }).unwrap();
        let (_, before) = mix(ed.project.clone(), &seq, n);
        let r = ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: vec![ca, cb], name: "g".into() }).unwrap();
        let (_, after) = mix(ed.project.clone(), &seq, n);
        assert!(close(&after, &before, 1.0), "グループにするとトラックの音量・エフェクトが消える");
        // 中のトラックのエフェクトを変えると、外のタイムラインの音も変わる（a だけが残る）
        let gseq = r.created[0].clone();
        let inner_t2 = ed.project.sequence(&gseq).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Audio).nth(1).unwrap().id.clone();
        ed.apply(Command::SetTrackPlugins { timeline_id: gseq.clone(), track_id: inner_t2.clone(), effects: vec![gain_fx(-60.0)] }).unwrap();
        ed.apply(Command::SetTrack { timeline_id: gseq, track_id: inner_t2, name: None, muted: None, gain_db: Some(0.0) }).unwrap();
        let (_, quiet) = mix(ed.project.clone(), &seq, n);
        let (_, a_only) = {
            let (p, s, _) = project(AudioLayout::Stereo, &d.join("a.wav"), ChannelMap::Auto);
            mix(p, &s, n)
        };
        assert!(quiet.iter().zip(&a_only).all(|(x, y)| (x - y).abs() < 2e-3), "グループの中のトラックのエフェクトが外で掛からない");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 最初の音声トラックに音量・ミュート・エフェクトがあっても、グループにまとめた音は変わらない（ほかのトラックの音にも掛かる・全部が無音になる、
    /// ということがない）
    #[test]
    fn first_track_settings_do_not_spread_when_grouping() {
        test_plugins();
        for (k, muted, gain) in [("gain", None, Some(-6.0206)), ("mute", Some(true), None)] {
            let (mut ed, seq, [t1, _], [ca, cb], d) = two_tracks(&format!("first_{k}"));
            let n = 20000;
            ed.apply(Command::SetTrack { timeline_id: seq.clone(), track_id: t1.clone(), name: None, muted, gain_db: gain }).unwrap();
            if gain.is_some() {
                ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: t1, effects: vec![delay_fx(), gain_fx(-6.0206)] }).unwrap();
            }
            let (_, before) = mix(ed.project.clone(), &seq, n);
            assert!(before.iter().any(|x| x.abs() > 0.01), "{k}: 元が無音");
            ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: vec![ca, cb], name: "g".into() }).unwrap();
            let (_, after) = mix(ed.project.clone(), &seq, n);
            assert!(close(&after, &before, 1.0), "{k}: グループにすると音が変わる");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// A2: ビットパーフェクトのタイムラインでは音声のプラグインを掛けない（プレビューも）。掛からないことを知らせる
    #[test]
    fn bit_perfect_disables_audio_plugins() {
        test_plugins();
        let d = dir("bp_plugins");
        let wav = d.join("n.wav");
        wav16(&wav, 2, 3, R as usize * 2, noise);
        let (p0, seq, clip) = project(AudioLayout::Stereo, &wav, ChannelMap::Auto);
        let n = 9600;
        let (_, base) = mix(p0.clone(), &seq, n);
        let mut ed = Editor::new(p0);
        ed.apply(Command::SetClipPlugins { timeline_id: seq.clone(), clip_id: clip, audio: true, effects: vec![gain_fx(-6.0206)] }).unwrap();
        let tid = ed.project.sequence(&seq).unwrap().tracks[0].id.clone();
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: tid, effects: vec![delay_fx(), gain_fx(-6.0206)] }).unwrap();
        let mut p = ed.project;
        let (_, float) = mix(p.clone(), &seq, n);
        assert!(close(&float, &base, 0.25));
        assert!(crate::bitperfect::plugin_note(&p, &seq).is_none());
        p.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.audio_processing = AudioProcessing::BitPerfect;
        let (_, bp) = mix(p.clone(), &seq, n);
        assert!(close(&bp, &base, 1.0), "ビットパーフェクトのプレビューでプラグインが掛かる");
        let note = crate::bitperfect::plugin_note(&p, &seq).expect("掛からないことの知らせがない");
        assert!(note.contains("3 個"), "{note}");
        let plan = crate::bitperfect::check(&p, &seq).expect("プラグインがあっても書き出しは止めない");
        assert_eq!(plan.notes, vec![note]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A11: プロキシの音声は「元素材の何番目の音声か」で同じものを開く（プロキシはストリームの番号が詰め直してある）
    #[test]
    fn proxy_audio_uses_same_numbered_stream() {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let d = dir("proxy_stream");
        let px = d.join("cam_Proxy.mkv");
        let st = std::process::Command::new(&ff)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "color=c=black:s=64x36:r=30:d=2", "-f", "lavfi", "-i", "aevalsrc=0.25|0.25:s=48000:d=2", "-f", "lavfi", "-i", "aevalsrc=-0.5|-0.5:s=48000:d=2"])
            .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "ffv1", "-c:a", "pcm_s16le"])
            .arg(&px)
            .status()
            .unwrap();
        assert!(st.success());
        // 元素材 (見つからない) は ストリーム 0・1 が映像、2・3 が音声
        let orig = d.join("cam.mov");
        let (mut p, seq, _) = project(AudioLayout::Stereo, &orig, ChannelMap::Auto);
        let a = |i| AudioInfo { stream_index: i, codec: "pcm_s16le".into(), channels: 2, sample_rate: R, title: None };
        p.media[0].info.as_mut().unwrap().audio = vec![a(2), a(3)];
        p.media[0].proxy = Some(ProxyRef { path: px.to_string_lossy().into(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None });
        let mid = p.media[0].id.clone();
        for (stream, want, proxy_stream) in [(2u32, 0.25f32, 1u32), (3, -0.5, 2)] {
            assert_eq!(crate::audio_path(&p, &mid, Some(stream), true), Some((px.clone(), Some(proxy_stream))));
            let mut q = p.clone();
            let c = &mut q.sequences.iter_mut().find(|s| s.id == seq).unwrap().tracks[0].clips[0];
            c.source = ClipSource::Media { media_id: mid.clone(), stream_index: Some(stream) };
            let (_, got) = mix(q, &seq, 4800);
            assert!((got[2000] - want).abs() < 1e-4, "元素材のストリーム {stream}: {} (期待 {want})", got[2000]);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A12: 5.1 のミックスで遅れのあるプラグインを付けても、プラグインを通らない 3ch 目以降も同じだけ遅らせて揃える
    #[test]
    fn surround_channels_wait_for_plugin_latency() {
        test_plugins();
        let d = dir("surround_latency");
        let w = d.join("s.wav");
        wav16(&w, 6, 0x3F, R as usize * 2, noise);
        let (p0, seq, clip) = project(AudioLayout::L5_1, &w, ChannelMap::Auto);
        let n = 9600;
        let (ch, base) = mix(p0.clone(), &seq, n);
        assert_eq!(ch, 6);
        let mut ed = Editor::new(p0.clone());
        ed.apply(Command::SetClipPlugins { timeline_id: seq.clone(), clip_id: clip, audio: true, effects: vec![delay_fx()] }).unwrap();
        let (_, got) = mix(ed.project, &seq, n);
        assert!(close(&got, &base, 1.0), "クリップ: 3ch 目以降が遅れの分だけずれる");
        let tid = p0.sequence(&seq).unwrap().tracks[0].id.clone();
        let mut ed = Editor::new(p0.clone());
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: tid.clone(), effects: vec![delay_fx()] }).unwrap();
        let got = mix_parts(ed.project, &seq, n, 1000);
        assert!(close(&got, &base, 1.0), "トラック: 3ch 目以降が遅れの分だけずれる");
        // 2ch ずつ全部に掛けても (遅れのある実体を 3 つ)、全部のチャンネルが揃う
        let mut pairs = delay_fx();
        pairs.channel_mode = lemonteavideo_core::PluginChannels::Pairs;
        let mut ed = Editor::new(p0);
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: tid, effects: vec![pairs] }).unwrap();
        let got = mix_parts(ed.project, &seq, n, 1000);
        assert!(close(&got, &base, 1.0), "2ch ずつ: チャンネルがずれる");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A13: 遅れが状態や値で変わるプラグイン: 保存した状態を入れたあとの遅れを打ち消す。値で変わったら、次の区切りから揃え直す
    #[test]
    fn plugin_latency_follows_state_and_values() {
        test_plugins();
        let d = dir("latency_state");
        let wav = d.join("n.wav");
        wav16(&wav, 2, 3, R as usize * 2, noise);
        let (p0, seq, clip) = project(AudioLayout::Stereo, &wav, ChannelMap::Auto);
        let n = 20000;
        let (_, base) = mix(p0.clone(), &seq, n);
        let with = |e: PluginEffect| {
            let mut ed = Editor::new(p0.clone());
            ed.apply(Command::SetClipPlugins { timeline_id: seq.clone(), clip_id: clip.clone(), audio: true, effects: vec![e] }).unwrap();
            ed.project
        };
        // 状態に遅れ 256 サンプルを入れたもの（Test Delay の状態: "LTVT"・ゲイン・反転・遅れ）
        let mut st = b"LTVT".to_vec();
        for v in [0f64, 0.0, 256.0] {
            st.extend_from_slice(&v.to_le_bytes());
        }
        let mut e = delay_fx();
        e.state = Some(lemonteavideo_plugin::b64::encode(&st));
        let (_, got) = mix(with(e), &seq, n);
        assert!(close(&got, &base, 1.0), "状態を入れたあとの遅れを打ち消していない");
        // 値で遅れを 512 にする: 最初の区切りのあとで遅れが変わったことに気づき、次の区切りからは揃う
        let mut e = delay_fx();
        e.params.insert("2".into(), 512.0);
        let parts = mix_parts(with(e.clone()), &seq, n, 4000);
        assert!(close(&parts[4000 * 2..], &base[4000 * 2..], 1.0), "値で変わった遅れを打ち消していない");
        // 鳴らしている途中でプラグインの一覧が変わっても（ほかのプラグインの登録・調べ直し。このプラグインは同じまま）、
        // 実体を作り直さない（作り直すと値で決まる遅れを最初の区切りで知らず、その区切りがずれる）
        let mut m = Mixer::<f32>::new(Arc::new(with(e)), &seq, R, false);
        let mut parts = vec![0f32; n * 2];
        for k in 0..n / 4000 {
            if k == 2 {
                let path = Path::new("C:/virtual/render-mixer-audit.clap");
                lemonteavideo_plugin::registry::register(lemonteavideo_plugin::clap::inspect(path).unwrap());
            }
            m.render((k * 4000) as i64, 4000, &mut parts[k * 4000 * 2..(k + 1) * 4000 * 2]).unwrap();
        }
        assert!(close(&parts[4000 * 2..], &base[4000 * 2..], 1.0), "一覧が変わったあとに遅れがずれた");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A15: トラックのエフェクトのキーフレームは、呼ぶ側の区切り方（書き出しの 1 秒・プレビューの 1024）によらず同じ値で、
    /// 256 サンプルごとに変わる（1 秒の階段にならない）
    #[test]
    fn track_effect_keyframes_do_not_depend_on_block_size() {
        test_plugins();
        let d = dir("track_keys");
        let wav = d.join("n.wav");
        wav16(&wav, 2, 3, R as usize * 2, noise);
        let (mut p0, seq, _) = project(AudioLayout::Stereo, &wav, ChannelMap::Auto);
        p0.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.edit_extended = true;
        let n = 24000;
        let (_, base) = mix(p0.clone(), &seq, n);
        let mut e = gain_fx(0.0);
        e.keyframes.insert("0".into(), vec![lemonteavideo_core::keyframe::Keyframe::new(Rational::ZERO, 0.0), lemonteavideo_core::keyframe::Keyframe::new(Rational::integer(1), -40.0)]);
        let tid = p0.sequence(&seq).unwrap().tracks[0].id.clone();
        let mut ed = Editor::new(p0);
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: tid, effects: vec![e] }).unwrap();
        let p = ed.project;
        let (_, whole) = mix(p.clone(), &seq, n);
        let parts = mix_parts(p.clone(), &seq, n, 1024);
        assert!(close(&parts, &whole, 1.0), "区切り方で値が変わる");
        // 0.25 秒あたり（格子 11776 から 12032）の大きさは、その格子の頭の値（-9.81 dB）
        let (a, b) = (11800 * 2, 12000 * 2);
        let num: f64 = (a..b).map(|i| whole[i] as f64 * base[i] as f64).sum();
        let den: f64 = (a..b).map(|i| (base[i] as f64).powi(2)).sum();
        let want = 10f64.powf(-40.0 * (11776.0 / R as f64) / 20.0);
        assert!((num / den - want).abs() < 1e-3, "0.25 秒の大きさ {} (期待 {want})", num / den);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A17: クリップのラウドネスは、そのクリップのエフェクトを通したあとの音で測る（ゲインもエフェクトのあとに掛かる）。
    /// エフェクトを変えたら測り直す（鍵が変わる）
    #[test]
    fn clip_loudness_is_measured_after_its_effects() {
        test_plugins();
        let d = dir("loud_fx");
        let wav = d.join("n.wav");
        wav16(&wav, 2, 3, R as usize * 2, |i, c| noise(i, c) / 8);
        let (p0, seq, clip) = project(AudioLayout::Stereo, &wav, ChannelMap::Auto);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let r0 = crate::loudness::request(&p0, &seq, &clip).unwrap();
        let m0 = crate::loudness::measure_only(&p0, &r0, &cancel, &mut |_| {}).unwrap();
        let mut ed = Editor::new(p0);
        ed.apply(Command::SetClipPlugins { timeline_id: seq.clone(), clip_id: clip.clone(), audio: true, effects: vec![delay_fx(), gain_fx(6.0206)] }).unwrap();
        let r1 = crate::loudness::request(&ed.project, &seq, &clip).unwrap();
        assert_ne!(r0.key, r1.key, "エフェクトを付けても測り直さない");
        let m1 = crate::loudness::measure_only(&ed.project, &r1, &cancel, &mut |_| {}).unwrap();
        assert!((m1.lufs - m0.lufs - 6.0206).abs() < 0.05, "エフェクトの前の音を測っている: {} → {}", m0.lufs, m1.lufs);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 再生中の編集（`set_project_from`）: 遅れのあるトラックのエフェクトは、作った所より遅れの分だけ先の音まで取り込んでいるので、
    /// その中だけが変わる編集も「変わる」とする（そのまま続けると、取り込んだ前の音が遅れの分だけ鳴る）
    #[test]
    fn edit_within_effect_latency_is_a_change() {
        test_plugins();
        let (mut ed, seq, t, c, d) = two_tracks("edit_latency");
        ed.apply(Command::SetTrackPlugins { timeline_id: seq.clone(), track_id: t[0].clone(), effects: vec![delay_fx()] }).unwrap();
        let to = 9_600i64;
        let mut m = Mixer::<f32>::new(Arc::new(ed.project.clone()), &seq, R, false);
        let mut buf = vec![0f32; to as usize * 2];
        m.render(0, to as usize, &mut buf).unwrap();
        // 作った所の 10 サンプル先から、A1 のクリップの音量を下げる
        let right = ed.apply(Command::SplitClip { timeline_id: seq.clone(), clip_id: c[0].clone(), at: Rational::new(to + 10, R as i64) }).unwrap().created[0].clone();
        ed.apply(Command::SetClipGain { timeline_id: seq.clone(), clip_id: right, gain_db: -6.0 }).unwrap();
        let got = m.set_project_from(Arc::new(ed.project.clone()), 0, to);
        assert!(got.is_some_and(|s| s <= to), "{got:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// タイムライン全体のエフェクトを `effects` にしたプロジェクト
    fn with_master(ed: &mut Editor, seq: &str, effects: Vec<PluginEffect>) -> Project {
        ed.apply(Command::SetTimelinePlugins { timeline_id: seq.into(), effects }).unwrap();
        ed.project.clone()
    }

    /// `p` を `chunk` サンプルずつ続けて鳴らす（プレビューのリミッターあり / なし）
    fn mix_chunks(p: Project, seq: &str, n: usize, chunk: usize, limiter: bool) -> (Vec<f32>, Vec<String>) {
        let mut m = Mixer::<f32>::new(Arc::new(p), seq, R, false);
        if limiter {
            m = m.with_preview_limiter();
        }
        let ch = m.channels;
        let mut out = vec![0f32; n * ch];
        let mut at = 0;
        while at < n {
            let k = chunk.min(n - at);
            m.render(at as i64, k, &mut out[at * ch..(at + k) * ch]).unwrap();
            at += k;
        }
        let mut keys: Vec<String> = m.fx.keys().cloned().collect();
        keys.sort();
        (out, keys)
    }

    /// タイムライン全体のエフェクトは、全部のトラックを混ぜた後に 1 回だけ (実体は 1 つ) 掛かり、
    /// そのあとにプレビューのリミッターが掛かる (エフェクトで下げた音はリミッターに掛からない)
    #[test]
    fn timeline_plugins_after_mix_before_limiter() {
        test_plugins();
        let (mut ed, seq, _, _, d) = two_tracks("master_order");
        // 2 本を重ねると 0 dB を超える (リミッターが働く) ようにする
        for t in &mut ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().tracks {
            t.gain_db = 6.0;
        }
        ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.loudness.peak_db = Some(-1.0);
        let n = 9600;
        let (raw, _) = mix_chunks(ed.project.clone(), &seq, n, 1024, false);
        assert!(raw.iter().any(|v| v.abs() > 1.0), "0 dB を超えていない");
        let (limited, _) = mix_chunks(ed.project.clone(), &seq, n, 1024, true);
        assert!(!close(&limited, &raw, 1.0), "リミッターが働いていない");
        // 比べる相手: トラックの音量で 20 dB 下げてからリミッターを通したもの (リミッターはトゥルーピークの見積もりの分だけ遅れる)
        let mut quiet = ed.project.clone();
        for t in &mut quiet.sequences.iter_mut().find(|s| s.id == seq).unwrap().tracks {
            t.gain_db -= 20.0;
        }
        let (want, _) = mix_chunks(quiet, &seq, n, 1024, true);
        assert!(want.iter().any(|v| v.abs() > 0.1));
        let p = with_master(&mut ed, &seq, vec![gain_fx(-20.0)]);
        let (got, keys) = mix_chunks(p, &seq, n, 1024, true);
        let worst = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(worst < 1e-5, "ミックス → エフェクト → リミッターの順になっていない (差 {worst})");
        assert_eq!(keys, vec!["timeline#0".to_string()], "全体のエフェクトの実体が 1 つでない");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 遅れのあるエフェクトは打ち消す (区切り方・飛んだ所から鳴らしても同じ)。オフのエフェクトは掛からない
    #[test]
    fn timeline_plugins_compensate_latency() {
        test_plugins();
        let (mut ed, seq, _, _, d) = two_tracks("master_latency");
        let n = 12000;
        let (base, _) = mix_chunks(ed.project.clone(), &seq, n, 1024, false);
        let p = with_master(&mut ed, &seq, vec![delay_fx(), gain_fx(-6.0206)]);
        for chunk in [1024, 333, 48000] {
            let (got, _) = mix_chunks(p.clone(), &seq, n, chunk, false);
            assert!(close(&got, &base, 0.5), "遅れが打ち消されていない (区切り {chunk})");
        }
        // 途中の位置から鳴らしても同じ
        let mut m = Mixer::<f32>::new(Arc::new(p.clone()), &seq, R, false);
        let mut part = vec![0f32; 2000 * 2];
        m.render(5000, 2000, &mut part).unwrap();
        assert!(close(&part, &base[5000 * 2..7000 * 2], 0.5), "飛んだ所で遅れが打ち消されていない");
        // オフにしたものは掛からない
        let mut off = gain_fx(-20.0);
        off.enabled = false;
        let p = with_master(&mut ed, &seq, vec![off]);
        let (got, keys) = mix_chunks(p, &seq, n, 1024, false);
        assert!(close(&got, &base, 1.0));
        assert!(keys.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 値のキーフレームはタイムラインの時刻で読む
    #[test]
    fn timeline_plugin_keyframes_use_timeline_time() {
        test_plugins();
        let (mut ed, seq, _, _, d) = two_tracks("master_keys");
        let n = 9600;
        let (base, _) = mix_chunks(ed.project.clone(), &seq, n, 1024, false);
        ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.edit_extended = true;
        let mut e = gain_fx(0.0);
        let key = |t: i64, v: f64| lemonteavideo_core::keyframe::Keyframe { time: Rational::new(t, R as i64), value: v, interp: lemonteavideo_core::keyframe::Interp::Hold, handles: None };
        // 4096 サンプル (格子の上) から -6 dB
        e.keyframes.insert("0".into(), vec![key(0, 0.0), key(4096, -6.0206)]);
        let p = with_master(&mut ed, &seq, vec![e]);
        let (got, _) = mix_chunks(p, &seq, n, 1000, false);
        assert!(close(&got[..4096 * 2], &base[..4096 * 2], 1.0), "キーフレームの前で音が変わる");
        assert!(close(&got[4096 * 2..], &base[4096 * 2..], 0.5), "キーフレームの後で音が下がらない");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// ビットパーフェクトでは掛からず、掛からないことの知らせに数える。全体のエフェクトを変えると、そこから音が変わる
    /// (再生中の編集で作り直す所。ビットパーフェクトでは変わらない)
    #[test]
    fn timeline_plugins_bit_perfect_and_edit() {
        test_plugins();
        let (mut ed, seq, _, _, d) = two_tracks("master_bp");
        let n = 4800;
        let p0 = ed.project.clone();
        let (base, _) = mix_chunks(p0.clone(), &seq, n, 1024, false);
        let p1 = with_master(&mut ed, &seq, vec![gain_fx(-6.0206)]);
        let mut m = Mixer::<f32>::new(Arc::new(p0.clone()), &seq, R, false);
        let mut buf = vec![0f32; n * 2];
        m.render(0, n, &mut buf).unwrap();
        assert_eq!(m.set_project_from(Arc::new(p1.clone()), 1000, n as i64), Some(1000), "全体のエフェクトを変えても作り直さない");
        assert!(crate::bitperfect::plugin_note(&p1, &seq).is_none());
        let bp = |mut p: Project| {
            p.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.audio_processing = AudioProcessing::BitPerfect;
            p
        };
        let (got, keys) = mix_chunks(bp(p1.clone()), &seq, n, 1024, false);
        let (bp_base, _) = mix_chunks(bp(p0.clone()), &seq, n, 1024, false);
        assert!(close(&got, &bp_base, 1.0), "ビットパーフェクトで全体のエフェクトが掛かる");
        assert!(keys.is_empty());
        let note = crate::bitperfect::plugin_note(&bp(p1.clone()), &seq).expect("掛からないことの知らせがない");
        assert!(note.contains("1 個"), "{note}");
        let mut m = Mixer::<f32>::new(Arc::new(bp(p0)), &seq, R, false);
        m.render(0, n, &mut buf).unwrap();
        assert_eq!(m.set_project_from(Arc::new(bp(p1)), 1000, n as i64), None, "掛からない全体のエフェクトで作り直す");
        let _ = base;
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 素材を 1 本 (モノラル) にまとめて読んだもの (パンの元の音)
    fn mono_of(path: &Path, n: usize) -> Vec<f32> {
        let mut r = AudioReader::<f32>::open_layout(path, None, R, "mono", false).unwrap();
        let mut v = Vec::new();
        r.read(n, &mut v).unwrap();
        v
    }

    fn with_pan(p: Project, seq: &str, clip: &str, pan: Option<Pan>) -> Project {
        let mut ed = Editor::new(p);
        ed.apply(Command::SetClipPan { timeline_id: seq.into(), clip_ids: vec![clip.into()], pan }).unwrap();
        ed.project
    }

    /// 出力が、まとめた音 `m` にチャンネルごとのゲイン `g` を掛けたものか
    fn spread_ok(got: &[f32], m: &[f32], g: &[f64]) -> bool {
        let ch = g.len();
        got.len() == m.len() * ch && m.iter().enumerate().all(|(i, x)| g.iter().enumerate().all(|(c, gc)| (got[i * ch + c] - x * *gc as f32).abs() < 1e-5))
    }

    /// パン: ステレオのタイムラインでは中央が両方 -3 dB (モノラルの素材を自動で置いたときと同じ)、端は片側だけ。
    /// 5.1 では既定 (前の中央) が C だけ (自動と同じ)、C を使わなければ L・R、後ろは Lb・Rb、部屋の中心は 5 つに等しく、LFE には送らない
    #[test]
    fn pan_places_mono_source() {
        let d = dir("pan");
        let n = 4800;
        let w = d.join("m.wav");
        wav16(&w, 1, 0x4, R as usize * 2, noise);
        let m = mono_of(&w, n);
        assert!(m.iter().any(|x| x.abs() > 1e-3));
        // ステレオ
        let (p, seq, c) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
        let (_, auto) = mix(p.clone(), &seq, n);
        let (_, center) = mix(with_pan(p.clone(), &seq, &c, Some(Pan::default())), &seq, n);
        assert!(auto.iter().zip(&center).all(|(a, b)| (a - b).abs() < 1e-6), "中央のパンが自動の置き方と違う");
        let h = std::f64::consts::FRAC_1_SQRT_2;
        assert!(spread_ok(&center, &m, &[h, h]));
        let (_, left) = mix(with_pan(p.clone(), &seq, &c, Some(Pan { x: -100.0, ..Default::default() })), &seq, n);
        assert!(spread_ok(&left, &m, &[1.0, 0.0]), "左の端が L だけでない");
        let (_, half) = mix(with_pan(p.clone(), &seq, &c, Some(Pan { x: 50.0, ..Default::default() })), &seq, n);
        let t = 0.75 * std::f64::consts::FRAC_PI_2;
        assert!(spread_ok(&half, &m, &[t.cos(), t.sin()]), "右へ半分が等パワーでない");
        // 番号どおりにしていても、パンがあればパンで置く
        let (pd, seqd, cd) = project(AudioLayout::Stereo, &w, ChannelMap::Direct);
        let (_, direct_pan) = mix(with_pan(pd, &seqd, &cd, Some(Pan::default())), &seqd, n);
        assert!(spread_ok(&direct_pan, &m, &[h, h]));
        // 5.1 (L R C LFE Lb Rb)
        let (p, seq, c) = project(AudioLayout::L5_1, &w, ChannelMap::Auto);
        let (_, auto) = mix(p.clone(), &seq, n);
        let (_, front) = mix(with_pan(p.clone(), &seq, &c, Some(Pan::default())), &seq, n);
        assert!(spread_ok(&front, &m, &[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]), "前の中央が C だけでない");
        assert!(auto.iter().zip(&front).all(|(a, b)| (a - b).abs() < 1e-6), "前の中央が自動の置き方と違う");
        let (_, no_c) = mix(with_pan(p.clone(), &seq, &c, Some(Pan { center: false, ..Default::default() })), &seq, n);
        assert!(spread_ok(&no_c, &m, &[h, h, 0.0, 0.0, 0.0, 0.0]), "C を使わないとき L・R に分かれない");
        let (_, back) = mix(with_pan(p.clone(), &seq, &c, Some(Pan { x: 0.0, y: -100.0, center: true })), &seq, n);
        assert!(spread_ok(&back, &m, &[0.0, 0.0, 0.0, 0.0, h, h]), "後ろが Lb・Rb でない");
        let (_, mid) = mix(with_pan(p.clone(), &seq, &c, Some(Pan { x: 0.0, y: 0.0, center: true })), &seq, n);
        let e = 1.0 / 5f64.sqrt();
        assert!(spread_ok(&mid, &m, &[e, e, e, 0.0, e, e]), "部屋の中心が 5 つに等しくない");
        // ビットパーフェクトでは効かない (素材のチャンネルのまま) ことを知らせる
        let mut bp = with_pan(p.clone(), &seq, &c, Some(Pan { x: -100.0, ..Default::default() }));
        assert!(crate::bitperfect::plugin_note(&bp, &seq).is_none());
        bp.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.audio_processing = AudioProcessing::BitPerfect;
        let note = crate::bitperfect::plugin_note(&bp, &seq).expect("パンが効かないことの知らせがない");
        assert!(note.contains("パンを付けたクリップが 1 個"), "{note}");
        let (bp_ch, bp_out) = mix(bp.clone(), &seq, n);
        let mut plain = bp;
        plain.sequences.iter_mut().find(|s| s.id == seq).unwrap().tracks[0].clips[0].pan = None;
        assert_eq!((bp_ch, bp_out), mix(plain, &seq, n), "ビットパーフェクトでパンが効いた");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// ステレオの素材を 1 本にまとめてから置く: 左右が同じ音 (2 本のモノラル) なら、ステレオのタイムラインの中央で元と同じ音
    #[test]
    fn pan_sums_stereo_source() {
        let d = dir("pan_st");
        let n = 4800;
        let dual = d.join("dual.wav");
        wav16(&dual, 2, 0x3, R as usize * 2, |i, _| noise(i, 0) / 2);
        let (p, seq, c) = project(AudioLayout::Stereo, &dual, ChannelMap::Auto);
        let (_, plain) = mix(p.clone(), &seq, n);
        let (_, summed) = mix(with_pan(p, &seq, &c, Some(Pan::default())), &seq, n);
        assert!(plain.iter().zip(&summed).all(|(a, b)| (a - b).abs() < 1e-4), "2 本のモノラルをまとめて中央に置いた音が元と違う");
        // 左右が違う音: 右へ置くと L は無音、R は左右を混ぜた音
        let st = d.join("st.wav");
        wav16(&st, 2, 0x3, R as usize * 2, |i, c| noise(i, c) / 2);
        let (p, seq, c) = project(AudioLayout::Stereo, &st, ChannelMap::Auto);
        let (_, right) = mix(with_pan(p, &seq, &c, Some(Pan { x: 100.0, ..Default::default() })), &seq, n);
        let m = mono_of(&st, n);
        assert!(spread_ok(&right, &m, &[0.0, 1.0]));
        let mix_lr: Vec<f32> = (0..n).map(|i| v16(noise(i, 0) / 2) + v16(noise(i, 1) / 2)).collect();
        let k = m.iter().zip(&mix_lr).map(|(a, b)| (a * b) as f64).sum::<f64>() / mix_lr.iter().map(|b| (b * b) as f64).sum::<f64>();
        assert!((k - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3, "まとめ方の倍率 {k}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 短いフェードが段にならず、サンプルごとに滑らかに変わる。区切り方によらず同じ音
    #[test]
    fn short_fade_is_smooth() {
        let d = dir("fade");
        let n = R as usize / 4;
        let w = d.join("m.wav");
        wav16(&w, 1, 0x4, R as usize, |_, _| 16384);
        let (p, seq, c) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
        let mut ed = Editor::new(p);
        let tr = Transition { kind: TransitionKind::ConstantGain, duration: Rational::new(1, 60) };
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c, edge: lemonteavideo_core::command::TransitionEdge::In, audio: true, transition: Some(tr) }).unwrap();
        let p = ed.project;
        let a = mix_parts(p.clone(), &seq, n, 4096);
        let b = mix_parts(p.clone(), &seq, n, 333);
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6), "区切り方で音が変わる");
        let len = R as f32 / 60.0;
        let full = a[(len as usize + 600) * 2];
        assert!(full > 0.2, "{full}");
        for i in 0..n {
            let want = full * (i as f32 / len).min(1.0);
            assert!((a[i * 2] - want).abs() < full * 0.01, "{i}: {} / {want}", a[i * 2]);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 開けなかった音声は、ファイルが戻ったら（次にシークしたとき・再生を始めたとき）鳴る
    #[test]
    fn missing_audio_plays_after_it_returns() {
        let d = dir("back");
        let w = d.join("m.wav");
        wav16(&w, 1, 0x4, R as usize, |_, _| 16384);
        let (p, seq, _) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
        let away = d.join("away.wav");
        std::fs::rename(&w, &away).unwrap();
        let mut m: Mixer<f32> = Mixer::new(Arc::new(p), &seq, R, false);
        let mut go = |start: i64| {
            let mut o = vec![0.0f32; 512 * 2];
            m.render(start, 512, &mut o).unwrap();
            o.iter().any(|v| v.abs() > 0.1)
        };
        assert!(!go(1000));
        std::fs::rename(&away, &w).unwrap();
        assert!(go(1000), "戻ったのに鳴らない");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// パンのキーフレーム: 左から右へ動き、区切り方によらず同じ音。チャンネルの割り当ての読み込みと別に開く
    #[test]
    fn pan_keyframes_move_and_do_not_depend_on_blocks() {
        let d = dir("pan_kf");
        let n = R as usize;
        let w = d.join("m.wav");
        wav16(&w, 1, 0x4, R as usize * 2, noise);
        let (mut p, seq, c) = project(AudioLayout::Stereo, &w, ChannelMap::Auto);
        p.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.edit_extended = true;
        let mut ed = Editor::new(p);
        let key = |t: i64, v: f64| lemonteavideo_core::Keyframe::new(Rational::integer(t), v);
        ed.apply(Command::SetClipKeyframes { timeline_id: seq.clone(), clip_id: c.clone(), param: lemonteavideo_core::keyframe::Param::PanX, keyframes: vec![key(0, -100.0), key(1, 100.0)] }).unwrap();
        assert!(ed.project.sequence(&seq).unwrap().tracks[0].clips[0].pan.is_some(), "キーフレームでパンが付かない");
        let p = ed.project;
        let a = mix_parts(p.clone(), &seq, n, 4096);
        let b = mix_parts(p.clone(), &seq, n, 333);
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6), "区切り方で音が変わる");
        let m = mono_of(&w, n);
        // 頭は左だけ、終わり近くは右に寄る
        assert!(a[1].abs() < 1e-6 && (a[0] - m[0]).abs() < 1e-5);
        assert!((0..200).all(|i| a[i * 2 + 1].abs() <= m[i].abs() * 0.02 + 1e-6));
        let tail = n - 300;
        let energy = |c: usize| (tail..n).map(|i| (a[i * 2 + c] as f64).powi(2)).sum::<f64>();
        assert!(energy(1) > energy(0) * 50.0, "終わりが右に寄っていない");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor, NewAngle};
    use lemonteavideo_core::*;

    fn info() -> MediaInfo {
        MediaInfo {
            video_tracks: Vec::new(),
            duration: Rational::integer(100),
            video: Some(VideoInfo {
                stream_index: 0,
                audio_streams: Vec::new(),
                codec: "hevc".into(),
                width: 640,
                height: 360,
                frame_rate: Rational::integer(25),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None,
                scan: None,
                sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
        }
    }

    /// 2 アングルのマルチカメラのタイムライン: (編集, タイムライン, 映像トラック, 2 つ目のアングル)
    fn multicam(audio_mode: MulticamAudioMode) -> (Editor, String, String, String) {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m1 = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = ed.apply(Command::AddMedia { path: "b".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let na = |m: String| NewAngle { media_id: m, name: None, offset: Rational::ZERO, vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(m1), na(m2)], settings: None }).unwrap().created[0].clone();
        let o = ed.apply(Command::CreateMulticamTimeline { name: "tl".into(), multicam_id: mc.clone(), audio_mode }).unwrap();
        let a2 = ed.project.sequence(&mc).unwrap().angles()[1].id.clone();
        (ed, o.created[0].clone(), o.created[1].clone(), a2)
    }

    fn audio_clip(p: &Project, seq: &str) -> String {
        p.sequence(seq).unwrap().tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().clips[0].id.clone()
    }

    /// 再生中の編集で、溜めた音のどこから変わるか（`set_project_from`）: アングルを切り替えても音が変わらない（ミックスの音）なら
    /// 変わらない、映像と同じアングルの音なら切り替えの手前まで同じ。映像だけの編集（不透明度・色の設定）・ほかのタイムラインを作る編集は
    /// 変わらない。音量は頭から変わる
    #[test]
    fn edit_change_points() {
        let r = 48000i64;
        let check = |before: &Project, after: &Project, seq: &str, from: i64, to: i64| {
            let mut m: Mixer<f32> = Mixer::new(Arc::new(before.clone()), seq, 48000, false);
            m.set_project_from(Arc::new(after.clone()), from, to)
        };
        for (mode, changes) in [(MulticamAudioMode::Mixed, false), (MulticamAudioMode::FollowVideo, true)] {
            let (mut ed, seq, vt, a2) = multicam(mode.clone());
            let before = ed.project.clone();
            ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt.clone(), at: Rational::integer(10), angle_id: a2 }).unwrap();
            let got = check(&before, &ed.project, &seq, 10 * r - 1000, 10 * r + r / 2);
            if changes {
                assert!(got.is_some_and(|s| (10 * r - FX_STEP..10 * r).contains(&s)), "{mode:?}: {got:?}");
            } else {
                assert_eq!(got, None, "{mode:?}");
            }
            // 切り替えより前だけなら、どちらも同じ
            assert_eq!(check(&before, &ed.project, &seq, 9 * r, 10 * r), None, "{mode:?}");
        }
        let (mut ed, seq, vt, _) = multicam(MulticamAudioMode::Mixed);
        let before = ed.project.clone();
        let clip = ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips[0].id.clone();
        let t = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 };
        ed.apply(Command::SetClipTransform { timeline_id: seq.clone(), clip_id: clip, transform: Some(t) }).unwrap();
        ed.apply(Command::CreateTimeline { name: "別".into(), settings: None }).unwrap();
        let mut after = ed.project.clone();
        let st = &mut after.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings;
        st.color_hdr_peak += 100.0;
        st.width = 1280;
        assert_eq!(check(&before, &after, &seq, r, 2 * r), None);
        let before = ed.project.clone();
        ed.apply(Command::SetClipGain { timeline_id: seq.clone(), clip_id: audio_clip(&ed.project, &seq), gain_db: -6.0 }).unwrap();
        assert_eq!(check(&before, &ed.project, &seq, r, 2 * r), Some(r));
    }

    /// ラウドネスを揃えたマルチカメラの音声クリップ: 音が変わらないアングルの切り替え（ミックスの音）では測り直さない
    /// （切れ目が増えても鍵が同じ）。映像と同じアングルの音なら、音が変わるので測り直す
    #[test]
    fn loudness_key_survives_angle_switch() {
        for (mode, same) in [(MulticamAudioMode::Mixed, true), (MulticamAudioMode::FollowVideo, false)] {
            let (mut ed, seq, vt, a2) = multicam(mode.clone());
            let ac = audio_clip(&ed.project, &seq);
            ed.apply(Command::SetClipLoudness { timeline_id: seq.clone(), clip_id: ac.clone(), target: Some(LoudnessTarget { integrated_lufs: -14.0 }) }).unwrap();
            let key = |p: &Project| crate::loudness::status(p, &seq, &ac).unwrap().0.key;
            let k0 = key(&ed.project);
            ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt.clone(), at: Rational::integer(10), angle_id: a2.clone() }).unwrap();
            assert_eq!(key(&ed.project) == k0, same, "{mode:?}");
            // 切り替えを 2 つ足しても同じ（区間の数によらない）
            let a1 = ed.project.sequences.iter().find(|s| s.id != seq && !s.angles().is_empty()).unwrap().angles()[0].id.clone();
            let k1 = key(&ed.project);
            ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt.clone(), at: Rational::integer(30), angle_id: a1 }).unwrap();
            if same {
                assert_eq!(key(&ed.project), k1, "{mode:?}");
            }
        }
    }
}
