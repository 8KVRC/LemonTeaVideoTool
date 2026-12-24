//! テストの一覧・点数・快適さの判定。
//!
//! それぞれの結果を「快適に編集できる目安」と比べて何倍かにし、重みを付けた相乗平均の 10000 倍を点数にする。
//! どれも目安ちょうどなら 10000 点、全部が 2 倍速ければ 20000 点。目安と重みは 1.0.0 の公開のときに固定する

/// テスト。並びは計測の順
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Playback,
    Multicam,
    Effects,
    Seek,
    ExportGpu,
    ExportCpu,
    Proxy,
    Audio,
}

impl Kind {
    pub const ALL: [Kind; 8] = [Kind::Playback, Kind::Multicam, Kind::Effects, Kind::Seek, Kind::ExportGpu, Kind::ExportCpu, Kind::Proxy, Kind::Audio];

    /// 計測の長さ（秒）。合計は必ず 360 秒
    pub fn secs(self) -> f64 {
        match self {
            Kind::Playback | Kind::Multicam => 45.0,
            Kind::Effects | Kind::ExportGpu | Kind::ExportCpu => 60.0,
            Kind::Seek | Kind::Proxy | Kind::Audio => 30.0,
        }
    }

    /// 素材をプロキシで読むテスト（元の解像度によらない）
    pub fn proxy(self) -> bool {
        self == Kind::Multicam
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Playback => tr!("プレビュー再生"),
            Kind::Multicam => tr!("マルチカメラ再生"),
            Kind::Effects => tr!("合成・エフェクト"),
            Kind::Seek => tr!("シークの反応"),
            Kind::ExportGpu => tr!("書き出し (GPU)"),
            Kind::ExportCpu => tr!("書き出し (CPU)"),
            Kind::Proxy => tr!("プロキシ作成"),
            Kind::Audio => tr!("音声の同期・ミックス"),
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Kind::Playback => tr!("カメラを切り替えながら、元の素材を再生します"),
            Kind::Multicam => tr!("4 台のカメラを、プロキシで同時に再生します"),
            Kind::Effects => tr!("色補正・エフェクト・小窓・文字を重ねて再生します"),
            Kind::Seek => tr!("いろいろな位置へ飛び、絵が出るまでの時間を測ります"),
            Kind::ExportGpu => tr!("GPU のエンコーダーで書き出します"),
            Kind::ExportCpu => tr!("CPU のエンコーダー (AV1) で書き出します"),
            Kind::Proxy => tr!("4 台分の素材から、軽い編集用の動画を作ります"),
            Kind::Audio => tr!("4 台の音声を波形で同期し、重ねて 1 本にします"),
        }
    }

    /// 快適の目安（`Seek` はミリ秒で小さいほどよい。`Audio` は等速の何倍か。ほかは fps）
    pub fn target(self) -> f64 {
        match self {
            Kind::Playback | Kind::Multicam | Kind::Effects => 60.0,
            Kind::Seek => 150.0,
            Kind::ExportGpu | Kind::ExportCpu => 30.0,
            Kind::Proxy => 240.0,
            Kind::Audio => 200.0,
        }
    }

    fn weight(self) -> f64 {
        match self {
            Kind::Playback | Kind::Effects => 0.20,
            Kind::Multicam | Kind::ExportGpu => 0.15,
            Kind::Seek => 0.10,
            Kind::ExportCpu => 0.08,
            Kind::Proxy => 0.07,
            Kind::Audio => 0.05,
        }
    }

    /// 目安の何倍か（測れなかったものは下限）
    pub fn ratio(self, value: f64) -> f64 {
        let r = if value <= 0.0 {
            0.0
        } else if self == Kind::Seek {
            self.target() / value
        } else {
            value / self.target()
        };
        r.clamp(0.01, 100.0)
    }

    pub fn show(self, value: f64) -> String {
        if value <= 0.0 {
            return tr!("測定できませんでした").to_string();
        }
        match self {
            Kind::Seek => format!("{value:.0} ms"),
            Kind::Audio => tf!("{value:.0} 倍速"),
            _ if value < 10.0 => format!("{value:.1} fps"),
            _ => format!("{value:.0} fps"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub kind: Kind,
    pub value: f64,
    /// 使ったエンコーダー、代わりに使ったもの、失敗の理由など
    pub note: String,
}

pub fn score(r: &[Outcome]) -> u32 {
    let (mut s, mut w) = (0.0, 0.0);
    for o in r {
        s += o.kind.ratio(o.value).ln() * o.kind.weight();
        w += o.kind.weight();
    }
    if w == 0.0 { 0 } else { ((s / w).exp() * 10000.0).round() as u32 }
}

/// 快適さ（目安の何倍かで決める。全体の点数なら 10000 点が 1 倍）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Comfort {
    Heavy,
    SlightlyHeavy,
    Fair,
    SlightlyGood,
    Good,
    VeryGood,
    Excellent,
}

impl Comfort {
    pub fn of(ratio: f64) -> Comfort {
        match ratio {
            r if r >= 4.0 => Comfort::Excellent,
            r if r >= 2.0 => Comfort::VeryGood,
            r if r >= 1.0 => Comfort::Good,
            r if r >= 0.7 => Comfort::SlightlyGood,
            r if r >= 0.4 => Comfort::Fair,
            r if r >= 0.2 => Comfort::SlightlyHeavy,
            _ => Comfort::Heavy,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Comfort::Excellent => tr!("極めて快適"),
            Comfort::VeryGood => tr!("とても快適"),
            Comfort::Good => tr!("快適"),
            Comfort::SlightlyGood => tr!("やや快適"),
            Comfort::Fair => tr!("普通"),
            Comfort::SlightlyHeavy => tr!("やや重い"),
            Comfort::Heavy => tr!("重い"),
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Comfort::Excellent => tr!("この解像度の編集を、大きな余裕を持って行えます"),
            Comfort::VeryGood => tr!("この解像度の編集を、余裕を持って行えます"),
            Comfort::Good => tr!("この解像度の編集を、快適に行えます"),
            Comfort::SlightlyGood => tr!("この解像度の編集を、おおむね快適に行えます"),
            Comfort::Fair => tr!("プロキシを使えば、この解像度でも編集できます"),
            Comfort::SlightlyHeavy => tr!("この解像度では待ち時間が増えます。プロキシの使用をおすすめします"),
            Comfort::Heavy => tr!("この PC では、もう少し低い解像度での編集をおすすめします"),
        }
    }

    pub fn color(self) -> [u8; 3] {
        match self {
            Comfort::Excellent => [255, 214, 64],
            Comfort::VeryGood => [126, 224, 129],
            Comfort::Good => [92, 205, 190],
            Comfort::SlightlyGood => [98, 176, 240],
            Comfort::Fair => [170, 180, 200],
            Comfort::SlightlyHeavy => [240, 170, 90],
            Comfort::Heavy => [236, 112, 99],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_is_six_minutes() {
        assert_eq!(Kind::ALL.iter().map(|k| k.secs()).sum::<f64>(), 360.0);
        assert!((Kind::ALL.iter().map(|k| k.weight()).sum::<f64>() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn score_follows_the_targets() {
        let all = |f: f64| -> Vec<Outcome> { Kind::ALL.iter().map(|k| Outcome { kind: *k, value: if *k == Kind::Seek { k.target() / f } else { k.target() * f }, note: String::new() }).collect() };
        assert_eq!(score(&all(1.0)), 10000);
        assert_eq!(score(&all(2.0)), 20000);
        assert_eq!(Comfort::of(1.0), Comfort::Good);
        // 1 つ測れなくても点数は出る
        let mut r = all(1.0);
        r[5].value = 0.0;
        assert!(score(&r) > 0 && score(&r) < 10000);
    }
}
