//! 文字の書き順（文字の出し方「手書き」）。ひらがな・カタカナ・英数字は、ここの表のとおりに書く。表にない字（漢字など）は、
//! 描いた字の芯の線（`auto`）を、左の部分から・上から下・左から右の順に書く（本当の書き順とは違うことがある）。
//!
//! 表の座標は、字の見えている範囲を 0〜100 とした、線の通り道のおよその位置（下が正）。どのフォントにも、字の見えている範囲に
//! 合わせて使う。塗りの各点は一番近い線と一緒に現れるので、線は字の芯からずれていてもよい。`!` は角（なめらかにつながない）

use std::collections::HashMap;
use std::sync::OnceLock;

pub(crate) type Line = Vec<[f32; 2]>;

const TABLE: &str = "
あ 14,20 45,20 80,15;42,3 40,40 47,88;68,34 55,62 30,88 12,80 16,60 45,45 75,50 90,70 78,90 55,98
い 8,10 6,50 22,88 36,70;78,18 92,40 96,68
う 28,4 52,8 72,15;8,42 40,30 72,32 84,52 74,76 40,98
え 35,3 52,7 66,14;12,36! 74,32! 8,92! 44,62 56,68 60,90 78,95 96,92
お 8,26 35,26 62,22;34,4 35,50 34,86 20,90 6,76 30,56 60,48 84,60 84,82 66,94 48,90;74,12 86,20 96,32
か 8,34 40,30 62,30 62,60 52,92 36,88;40,5 28,50 8,95;76,22 88,38 96,58
き 16,20 48,20 80,12;12,42 48,40 86,32;42,3 58,35 74,64;22,66 16,80 34,94 70,96
く 72,4 30,45 28,52 78,97
け 12,8 6,45 14,92 20,80;34,32 62,32 95,28;72,5 74,50 66,82 48,98
こ 16,12 45,14 82,10;12,64 22,88 55,94 92,88
さ 12,28 45,26 86,18;40,3 56,36 74,64;24,62 14,78 32,94 72,96
し 22,4 20,50 26,88 55,94 86,66
す 6,22 50,20 96,18;56,3 58,40 50,62 34,58 34,44 50,36 60,52 56,76 36,98
せ 4,40 50,36 97,32;72,6 74,44 70,64 58,60;28,14 28,60 34,90 62,94 86,92
そ 26,8! 74,6! 24,42 10,50! 92,40 56,52 42,74 56,94 78,96
た 6,22 35,22 60,16;34,3 26,45 6,96;54,46 74,42 94,44;50,72 56,88 74,94 96,90
ち 10,22 45,22 84,16;44,3 34,36 20,66 50,50 80,54 88,74 72,92 36,97
つ 4,28 40,14 76,16 94,42 80,72 36,90
て 6,16! 94,8! 56,34 44,64 58,88 82,94
と 28,5 36,28 46,46;84,28 40,48 14,72 34,93 86,92
な 6,24 34,24 56,18;32,4 26,36 8,66;70,20 84,28 95,38;60,42 62,72 56,92 36,92 30,80 48,72 74,82 92,94
に 12,10 6,50 14,92 20,80;42,22 66,22 90,18;42,66 48,86 70,90 94,86
ぬ 14,16 26,52 42,84;58,8 44,48 22,84 6,74 12,46 42,26 74,26 92,50 88,80 68,94 56,84 70,74 96,94
ね 24,4 25,50 24,97;6,28 26,26 34,26! 8,72! 40,42 68,28 86,44 86,74 74,94 56,92 56,78 76,78 97,94
の 50,14 42,50 24,82 8,70 6,46 26,16 56,8 86,24 94,52 82,80 58,96
は 10,8 4,50 12,92 18,80;38,28 64,28 94,24;68,6 69,50 66,88 48,94 40,82 54,74 76,80 95,94
ひ 6,18! 34,12! 16,48 20,80 44,94 66,74 70,14! 80,40 96,60
ふ 38,4 50,10 62,16;50,30 42,46 60,64 52,90 34,84;22,54 16,72 6,86;76,52 88,66 96,82
へ 4,62 34,28 44,28 96,84
ほ 10,8 4,50 12,92 18,80;38,14 64,14 92,11;38,40 64,40 94,36;66,14 67,55 64,88 47,94 39,82 53,74 76,80 95,94
ま 14,18 50,18 86,14;16,42 50,42 82,38;48,3 50,50 48,84 28,94 14,84 26,72 56,76 90,92
み 16,12! 52,10! 34,60 14,88 4,76 18,58 52,60 96,76;80,36 76,64 54,97
む 6,24 34,24 58,20;32,3 33,40 30,60 16,60 14,46 28,42 34,58 34,84 48,94 78,92 84,68;76,20 88,30 96,44
め 18,14 30,50 46,82;64,6 48,52 22,88 6,76 12,48 42,26 76,28 94,54 84,82 54,97
も 46,3 40,45 40,80 56,96 82,88 88,64;10,28 36,30 66,26;8,54 36,56 64,52
や 6,44 42,30 78,20 94,36 84,54 62,56;50,4 56,12 62,20;24,14 38,55 54,97
ゆ 14,16 8,50 16,78 28,46 54,22 84,28 92,52 76,72 52,66;56,4 62,45 56,80 38,98
よ 50,26 68,26 90,22;48,3 49,50 48,84 28,94 10,84 22,72 56,76 94,94
ら 30,4 48,9 60,18;20,26 14,64 40,46 74,46 86,68 70,90 34,97
り 18,6 10,40 22,60 30,44;78,5 88,45 76,76 48,98
る 22,10! 74,5! 10,66! 44,44 80,50 92,74 74,93 46,94 36,80 54,72 68,88
れ 24,4 25,50 24,97;6,28 26,26 34,26! 6,74! 40,40 66,26 72,40 66,76 78,92 97,78
ろ 20,10! 76,5! 10,68! 44,44 82,50 92,74 72,92 34,97
わ 24,4 25,50 24,97;6,28 26,26 34,26! 6,74! 42,40 74,32 94,52 86,80 58,96
を 10,20 45,20 80,14;44,3 30,38 10,64 38,46 52,54 52,76;92,40 52,56 26,78 44,95 86,94
ん 52,4 30,48 4,96 30,56 48,56 54,88 72,92 96,64
ア 8,10! 92,10! 74,30 56,44;50,26 48,62 22,97
イ 80,4 50,36 8,60;54,36 54,97
ウ 50,3 50,20;10,24 10,50;10,24! 90,24! 82,60 40,97
エ 12,10 88,10;50,10 50,90;4,90 96,90
オ 6,30 94,30;64,4 64,96 50,90;62,32 40,60 8,82
カ 8,28! 90,28! 86,70 74,95 60,90;46,4 40,56 8,96
キ 12,30 86,20;6,60 94,50;42,3 60,97
ク 36,4 26,28 6,48;32,20! 88,20! 74,62 24,97
ケ 30,4 22,30 4,52;26,28 95,28;66,28 62,66 30,97
コ 10,14! 88,14! 88,92;6,88 88,88
サ 4,30 96,30;28,6 28,60;72,4 72,50 66,78 36,97
シ 16,8 34,20;6,34 24,46;10,92 50,78 94,22
ス 12,12! 82,12! 60,54 6,94;52,58 74,76 94,95
セ 4,42! 92,28! 84,46 70,58;34,5! 34,84! 44,92 92,92
ソ 10,10 20,26 26,40;90,8 78,56 32,97
タ 38,4 26,30 6,50;34,20! 88,20! 74,62 24,97;34,44 54,56 72,70
チ 80,6 50,16 16,20;4,46 96,46;52,18 50,64 24,97
ツ 8,16 18,40;38,10 48,34;90,12 78,58 30,97
テ 18,10 82,10;4,38 96,38;52,38 48,70 24,97
ト 20,3 20,97;20,38 52,52 82,68
ナ 4,32 96,32;54,4 52,56 22,97
ニ 14,16 86,16;4,86 96,86
ヌ 10,12! 86,12! 66,60 8,96;28,38 56,58 84,84
ネ 42,3 56,16;12,26! 82,26! 54,56 4,76;52,52 52,97;64,54 80,64 94,76
ノ 88,6 68,58 8,96
ハ 32,14 24,54 4,90;64,10 82,48 96,90
ヒ 88,22 56,38 14,46;12,6! 12,80! 24,92 90,92
フ 6,12! 92,12! 78,60 24,97
ヘ 4,60! 34,24! 96,80
ホ 4,30 96,30;50,3 50,96 36,90;28,46 8,82;72,46 94,82
マ 6,14! 94,14! 76,42 48,66;34,50 52,66 64,86
ミ 20,8 80,22;22,38 76,52;8,70 88,94
ム 44,4 30,50 8,84! 84,78;66,50 96,96
メ 84,6 62,60 6,96;22,30 52,50 84,80
モ 14,12 86,12;4,46 96,46;42,12! 42,80! 52,90 92,90
ヤ 6,36! 92,22! 82,42 66,56;30,4 54,97
ユ 16,16! 74,16! 68,86;4,86 96,86
ヨ 10,10! 90,10! 90,94;14,50 90,50;8,90 90,90
ラ 16,10 84,10;6,38! 92,38! 78,72 26,97
リ 14,6 14,60;84,4 84,50 76,76 42,97
ル 28,12 24,60 4,92;56,6! 56,90! 96,54
レ 12,5! 12,92! 94,44
ロ 10,12 10,92;10,12! 90,12! 90,92;10,88 90,88
ワ 10,12 10,44;10,12! 90,12! 80,60 36,97
ヲ 6,12! 92,12! 78,62 24,97;12,42 86,42
ン 8,12 22,22 36,34;6,92 52,76 94,22
ー 4,50 96,50
A 50,2 4,98;50,2 96,98;20,64 80,64
B 10,2 10,98;10,2 60,2 78,24 56,47 10,48;10,48 64,48 90,72 64,98 10,98
C 92,20 56,2 12,34 12,66 54,98 94,82
D 8,2 8,98;8,2 50,2 94,50 50,98 8,98
E 10,2 10,98;10,2 92,2;10,48 80,48;10,98 94,98
F 10,2 10,98;10,2 94,2;10,50 80,50
G 90,18 54,2 8,36 10,70 52,98 92,84! 92,54! 58,54
H 8,2 8,98;92,2 92,98;8,50 92,50
I 50,2 50,98
J 76,2 76,70 50,98 16,82
K 10,2 10,98;90,2 10,60;38,42 94,98
L 10,2! 10,98! 92,98
M 6,98 6,2;6,2! 50,80! 94,2;94,2 94,98
N 8,98 8,2;8,2 92,98;92,98 92,2
O 50,2 6,50 50,98 94,50 50,2
P 10,2 10,98;10,2 62,2 90,28 62,54 10,54
Q 50,2 6,48 50,94 94,48 50,2;60,70 94,98
R 10,2 10,98;10,2 60,2 86,26 60,50 10,50;50,50 92,98
S 88,16 52,2 14,24 50,48 90,74 52,98 8,84
T 4,2 96,2;50,2 50,98
U 8,2 8,64 50,98 92,64 92,2
V 4,2! 50,98! 96,2
W 2,2! 26,98! 50,20! 74,98! 98,2
X 6,2 94,98;94,2 6,98
Y 4,2 50,52;96,2 50,52! 50,98
Z 8,2! 92,2! 6,98! 94,98
a 16,22 50,2 84,24! 84,98;84,40 30,50 8,76 40,98 84,74
b 10,2 10,98;10,56 50,34 92,66 50,98 10,80
c 90,22 50,2 8,50 50,98 92,80
d 88,56 48,34 8,66 48,98 88,78;88,2 88,98
e 10,48 90,48! 88,26 50,2 8,50 50,98 88,80
f 90,6 60,4 46,24! 46,98;8,36 84,36
g 88,24 48,4 8,34 48,62 88,44;88,4 88,76 50,98 12,88
h 10,2 10,98;10,56 54,34 90,54! 90,98
i 50,34 50,98;50,4 50,8
j 66,28 66,84 34,98 8,94;66,3 66,7
k 12,2 12,98;86,38 12,76;40,62 92,98
l 50,2 50,98
m 6,4 6,98;6,26 32,2 50,24! 50,98;50,26 76,2 94,24! 94,98
n 10,4 10,98;10,28 54,2 90,26! 90,98
o 50,2 6,50 50,98 94,50 50,2
p 10,4 10,98;10,22 50,2 92,34 50,66 10,46
q 88,22 48,2 8,34 48,66 88,46;88,4 88,98
r 14,4 14,98;14,36 44,6 90,6
s 88,16 52,2 14,24 50,48 90,74 52,98 8,84
t 42,3 42,80 62,97 92,94;6,26 88,26
u 10,3 10,70 44,98 90,74;90,3 90,98
v 4,2! 50,98! 96,2
w 2,2! 26,98! 50,20! 74,98! 98,2
x 6,2 94,98;94,2 6,98
y 6,3 50,66;94,3 50,66 34,94 8,97
z 8,2! 92,2! 6,98! 94,98
0 50,2 8,50 50,98 92,50 50,2
1 20,22 56,3! 56,98
2 12,24 48,2 86,26 60,62 8,98! 92,98
3 12,14 50,2 84,24 44,47! 90,72 48,98 8,84
4 62,2 6,70! 96,70;70,2 70,98
5 24,3 14,46 54,36 90,66 50,98 8,84;24,3 84,3
6 78,8 34,30 10,70 50,98 90,70 50,44 14,62
7 8,3! 92,3! 40,98
8 82,16 48,2 18,22 50,46 88,72 50,98 12,72 50,46 82,16
9 86,30 50,54 12,28 50,2 86,26 80,66 30,97
";

/// 小さい字 → 大きい字
const SMALL: &str = "ぁあぃいぅうぇえぉおっつゃやゅゆょよゎわァアィイゥウェエォオッツャヤュユョヨヮワヵカヶケ";
/// 濁点・半濁点の付いた字 → もとの字
const VOICED: &str = "がかぎきぐくげけごこざさじしずすぜせぞそだたぢちづつでてどとばはびひぶふべへぼほゔうガカギキグクゲケゴコザサジシズスゼセゾソダタヂチヅツデテドトバハビヒブフベヘボホヴウ";
const ROUND: &str = "ぱはぴひぷふぺへぽほパハピヒプフペヘポホ";

fn pair(list: &str, c: char) -> Option<char> {
    let mut i = list.chars();
    while let (Some(a), Some(b)) = (i.next(), i.next()) {
        if a == c {
            return Some(b);
        }
    }
    None
}

/// 字 `c` の書き順の線（0〜100 の座標。なめらかな曲線にしたもの）。表にない字は None
pub(crate) fn known(c: char) -> Option<Vec<Line>> {
    static MAP: OnceLock<HashMap<char, Vec<Line>>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        let point = |p: &str| {
            let (x, y) = p.trim_end_matches('!').split_once(',').expect("書き順の表の座標");
            ([x.parse().expect("書き順の表の x"), y.parse().expect("書き順の表の y")], p.ends_with('!'))
        };
        TABLE.lines().filter_map(|l| l.split_once(' ')).map(|(c, s)| (c.chars().next().unwrap(), s.split(';').map(|s| smooth_line(&s.split(' ').map(point).collect::<Vec<_>>())).collect())).collect()
    });
    // 全角の英数字
    let c = if ('！'..='～').contains(&c) { char::from_u32(c as u32 - 0xFEE0).unwrap_or(c) } else { c };
    let c = pair(SMALL, c).unwrap_or(c);
    if let Some(v) = map.get(&c) {
        return Some(v.clone());
    }
    let (base, round) = pair(VOICED, c).map(|b| (b, false)).or(pair(ROUND, c).map(|b| (b, true)))?;
    let mut v: Vec<Line> = map.get(&base)?.iter().map(|l| l.iter().map(|p| [p[0] * 0.86, 8.0 + p[1] * 0.92]).collect()).collect();
    if round {
        v.push((0..=12).map(|i| (i as f32 / 12.0 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| [89.0 - s * 8.0, 9.0 - c * 8.0]).collect());
    } else {
        v.push(vec![[79.0, 4.0], [86.0, 17.0]]);
        v.push(vec![[91.0, 1.0], [98.0, 13.0]]);
    }
    Some(v)
}

/// 折れ線を、角（true の点）以外ではなめらかな曲線にする
fn smooth_line(p: &[([f32; 2], bool)]) -> Line {
    let mut o = vec![p[0].0];
    for i in 0..p.len() - 1 {
        let (b, c) = (p[i].0, p[i + 1].0);
        // 角の先は、つながりを見ない
        let a = if i == 0 || p[i].1 { b } else { p[i - 1].0 };
        let d = if i + 2 >= p.len() || p[i + 1].1 { c } else { p[i + 2].0 };
        for k in 1..=8 {
            let t = k as f32 / 8.0;
            o.push(std::array::from_fn(|n| 0.5 * (2.0 * b[n] + (c[n] - a[n]) * t + (2.0 * a[n] - 5.0 * b[n] + 4.0 * c[n] - d[n]) * t * t + (3.0 * b[n] - a[n] - 3.0 * c[n] + d[n]) * t * t * t)));
        }
    }
    o
}

/// 塗りのます `on`（`w` x `h`）の芯の線を、書く順の線にしたもの（ますの座標）。`s` は文字の大きさが何ますか
pub(crate) fn auto(on: &[bool], w: usize, h: usize, s: f32) -> Vec<Line> {
    let mut m: Vec<u8> = on.iter().map(|v| *v as u8).collect();
    // 端のますは空ける（まわりの 8 ますを見るため）
    for x in 0..w {
        (m[x], m[(h - 1) * w + x]) = (0, 0);
    }
    for y in 0..h {
        (m[y * w], m[y * w + w - 1]) = (0, 0);
    }
    let around = |m: &[u8], i: usize| [m[i - w], m[i - w + 1], m[i + 1], m[i + w + 1], m[i + w], m[i + w - 1], m[i - 1], m[i - w - 1]];
    // 上・下・左・右の順に外側から 1 ますずつ削って、1 ますの太さの線にする。
    // 線が切れる所（つながりの数が 1 でない所）と端のますは残すので、小さな点も消えない
    let mut list: Vec<usize> = (0..w * h).filter(|i| m[*i] > 0).collect();
    loop {
        let before = list.len();
        for side in [0usize, 4, 6, 2] {
            let edge: Vec<usize> = list.iter().copied().filter(|&i| around(&m, i)[side] == 0).collect();
            for i in edge {
                let n = around(&m, i);
                // つながりの数: まわりの塗りが、いくつに分かれているか
                let links: i32 = [0usize, 2, 4, 6].iter().map(|&k| (1 - n[k] as i32) * (1 - (1 - n[k + 1] as i32) * (1 - n[(k + 2) % 8] as i32))).sum();
                if n.iter().sum::<u8>() >= 2 && links == 1 {
                    m[i] = 0;
                }
            }
            list.retain(|i| m[*i] > 0);
        }
        if list.len() == before {
            break;
        }
    }
    let near = |i: usize| -> Vec<usize> { [i - w, i + 1, i + w, i - 1, i - w + 1, i + w + 1, i + w - 1, i - w - 1].into_iter().filter(|j| m[*j] > 0).collect() };
    let deg: HashMap<usize, usize> = list.iter().map(|&i| (i, near(i).len())).collect();
    // 端・分かれ目から、次の端・分かれ目まで
    let mut used: std::collections::HashSet<(usize, usize)> = Default::default();
    let mut seen: std::collections::HashSet<usize> = Default::default();
    let mut parts: Vec<Vec<usize>> = Vec::new();
    let mut follow = |from: usize, to: usize, used: &mut std::collections::HashSet<(usize, usize)>, seen: &mut std::collections::HashSet<usize>| {
        let mut p = vec![from, to];
        used.insert((from, to));
        loop {
            let (a, b) = (p[p.len() - 2], p[p.len() - 1]);
            seen.insert(b);
            used.insert((b, a));
            if deg[&b] != 2 || b == from {
                break;
            }
            let Some(n) = near(b).into_iter().find(|n| *n != a) else { break };
            used.insert((b, n));
            p.push(n);
        }
        parts.push(p);
    };
    for &i in list.iter().filter(|i| deg[i] != 2) {
        seen.insert(i);
        for n in near(i) {
            if !used.contains(&(i, n)) {
                follow(i, n, &mut used, &mut seen);
            }
        }
    }
    for &i in &list {
        if !seen.contains(&i) {
            if let Some(n) = near(i).first() {
                follow(i, *n, &mut used, &mut seen);
            }
        }
    }
    // 分かれ目のますどうしをつなぐだけの、短い線は使わない（まっすぐ続く線をつなぐじゃまになる）
    parts.retain(|p| p.len() > 3 || deg[&p[0]] < 3 || deg[&p[p.len() - 1]] < 3);
    let at = |i: usize| [(i % w) as f32 + 0.5, (i / w) as f32 + 0.5];
    let mut lines: Vec<Line> = parts.into_iter().map(|p| p.into_iter().map(at).collect()).collect();
    let length = |l: &Line| l.windows(2).map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1])).sum::<f32>();
    let far = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    // 分かれ目で、まっすぐ続くものどうしをつなぐ
    let dir = |l: &Line, head: bool| {
        let k = (s * 0.09) as usize + 1;
        let (a, b) = if head { (l[k.min(l.len() - 1)], l[0]) } else { (l[l.len() - 1 - k.min(l.len() - 1)], l[l.len() - 1]) };
        let d = far(a, b).max(1e-3);
        [(b[0] - a[0]) / d, (b[1] - a[1]) / d]
    };
    lines.retain(|l| l.len() > 1);
    loop {
        let mut best: Option<(f32, usize, usize, bool, bool)> = None;
        for i in 0..lines.len() {
            for j in i + 1..lines.len() {
                for (hi, hj) in [(false, true), (false, false), (true, true), (true, false)] {
                    let (a, b) = (if hi { lines[i][0] } else { *lines[i].last().unwrap() }, if hj { lines[j][0] } else { *lines[j].last().unwrap() });
                    if far(a, b) > s * 0.05 + 1.5 {
                        continue;
                    }
                    let (p, q) = (dir(&lines[i], hi), dir(&lines[j], hj));
                    let turn = p[0] * q[0] + p[1] * q[1];
                    if turn < -0.8 && best.is_none_or(|v| turn < v.0) {
                        best = Some((turn, i, j, hi, hj));
                    }
                }
            }
        }
        let Some((_, i, j, hi, hj)) = best else { break };
        let mut b = lines.remove(j);
        let a = &mut lines[i];
        if hi {
            a.reverse();
        }
        if !hj {
            b.reverse();
        }
        a.extend(b);
    }
    // 細らせたときのひげを除く
    let whole = lines.iter().map(length).fold(0.0, f32::max);
    lines.retain(|l| length(l) > (s * 0.07).min(whole * 0.9));
    // 書く向きをそろえる。数字は書く順（上から、同じ高さなら左から）
    let rank = |l: &[[f32; 2]]| l.iter().map(|p| p[1]).fold(f32::MAX, f32::min) + 0.35 * l.iter().map(|p| p[0]).fold(f32::MAX, f32::min);
    let mut o: Vec<(f32, Line)> = Vec::with_capacity(lines.len() * 2);
    for mut l in lines {
        let (a, b) = (l[0], l[l.len() - 1]);
        if far(a, b) < 2.0 && l.len() > 8 {
            // 閉じた線: 上から左回りに
            l.pop();
            let r = l.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |m, p| [m[0].min(p[0]), m[1].min(p[1]), m[2].max(p[0]), m[3].max(p[1])]);
            let to = |l: &Line, c: [f32; 2]| (0..l.len()).min_by(|i, j| far(l[*i], c).total_cmp(&far(l[*j], c))).unwrap();
            let boxed = [[r[0], r[1]], [r[2], r[1]], [r[0], r[3]], [r[2], r[3]]].iter().all(|c| far(l[to(&l, *c)], *c) < s * 0.05 + 1.0);
            let top = if boxed { to(&l, [r[0], r[1]]) } else { (0..l.len()).min_by(|i, j| l[*i][1].total_cmp(&l[*j][1])).unwrap() };
            l.rotate_left(top);
            if l[l.len() / 4][0] > l[l.len() * 3 / 4][0] {
                l[1..].reverse();
            }
            l.push(l[0]);
            let (p, q) = (to(&l, [r[0], r[3]]), to(&l, [r[2], r[3]]));
            if boxed && p < q {
                // 口の形: 左の縦、上から右の縦、下の横
                let first = rank(&l);
                o.push((first, l[..=p].to_vec()));
                o.push((first + 1e-3, l[q..].iter().rev().copied().collect()));
                o.push((rank(&l[p..=q]), l[p..=q].to_vec()));
                continue;
            }
        } else {
            // 横の線は左から、縦・ななめの線は上から
            if if (b[0] - a[0]).abs() > (b[1] - a[1]).abs() * 1.3 { a[0] > b[0] } else { a[1] > b[1] } {
                l.reverse();
            }
            // 冂の形（下から上がって右へ）: 左の縦は上から、そのあと上から右へ
            let high = l.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
            let k = l.iter().position(|p| p[1] < high + s * 0.04).unwrap_or(0);
            if l[0][1] - l[k][1] > s * 0.12 && (l[k][0] - l[0][0]).abs() < (l[0][1] - l[k][1]) * 0.8 && length(&l[k..].to_vec()) > s * 0.15 {
                let first = rank(&l);
                o.push((first, l[..=k].iter().rev().copied().collect()));
                o.push((first + 1e-3, l[k..].to_vec()));
                continue;
            }
        }
        o.push((rank(&l), l));
    }
    arrange(o, s, 0)
}

/// 書く順に並べる（数字は、上から・左からの順）。左右に分かれる字（へんとつくり）は、左の部分を書き終えてから右へ
fn arrange(mut v: Vec<(f32, Line)>, s: f32, depth: u32) -> Vec<Line> {
    if let Some(x) = (depth < 3).then(|| parting(&v, s)).flatten() {
        let (a, b): (Vec<_>, Vec<_>) = v.into_iter().partition(|l| middle(&l.1) < x);
        let mut o = arrange(a, s, depth + 1);
        o.extend(arrange(b, s, depth + 1));
        return o;
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().map(|v| v.1).collect()
}

/// 線の真ん中の、横の位置
fn middle(l: &Line) -> f32 {
    l.iter().map(|p| p[0]).sum::<f32>() / l.len().max(1) as f32
}

/// 左の部分と右の部分に分ける、縦の線の位置。その線を横切るのは長さの合計の 3% までで、どちらの部分も、もとの高さの 6 割より高いもの
fn parting(v: &[(f32, Line)], s: f32) -> Option<f32> {
    let all = v.iter().flat_map(|l| &l.1).fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |m, p| [m[0].min(p[0]), m[1].min(p[1]), m[2].max(p[0]), m[3].max(p[1])]);
    let total: usize = v.iter().map(|l| l.1.len()).sum();
    if v.len() < 2 || all[2] - all[0] < s * 0.25 {
        return None;
    }
    let mut best: Option<(usize, f32)> = None;
    for i in 1..40 {
        let x = all[0] + (all[2] - all[0]) * i as f32 / 40.0;
        // (長さ, 上の端, 下の端)。長さは線の点の数で数える（点は 1 ますごと）
        let mut side = [(0usize, f32::MAX, f32::MIN); 2];
        let mut over = 0;
        for (_, l) in v {
            let right = l.iter().filter(|p| p[0] >= x).count();
            over += right.min(l.len() - right);
            let q = &mut side[(middle(l) >= x) as usize];
            q.0 += l.len();
            l.iter().for_each(|p| (q.1, q.2) = (q.1.min(p[1]), q.2.max(p[1])));
        }
        let fine = side.iter().all(|q| q.0 as f32 > total as f32 * 0.12 && q.2 - q.1 > (all[3] - all[1]) * 0.6);
        if fine && over as f32 <= total as f32 * 0.03 && best.is_none_or(|b| over < b.0) {
            best = Some((over, x));
        }
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ひらがな・カタカナ・英数字がすべて表にあり、座標は 0〜100 の中。濁点・小さい字・全角も引ける
    #[test]
    fn table_covers_kana_and_latin() {
        let all = ('ぁ'..='ん').chain('ァ'..='ヶ').chain('A'..='Z').chain('a'..='z').chain('0'..='9').chain(['ー', 'Ａ', '９']);
        for c in all.filter(|c| !"ゐゑヰヱ".contains(*c)) {
            let v = known(c).unwrap_or_else(|| panic!("{c} がない"));
            assert!(!v.is_empty() && v.iter().flatten().flatten().all(|v| (-8.0..=108.0).contains(v)), "{c}: {v:?}");
        }
        assert_eq!((known('か').unwrap().len(), known('が').unwrap().len(), known('ぱ').unwrap().len()), (3, 5, 4));
        assert!(known('漢').is_none());
    }

    /// 表にない字は、芯の線を上から・左から書く（十の字: 横が先ではなく上にある縦からでも、2 本の線になる）
    #[test]
    fn auto_lines_follow_the_shape() {
        let (w, h) = (60usize, 60usize);
        let on: Vec<bool> = (0..w * h).map(|i| (i % w, i / w)).map(|(x, y)| (27..33).contains(&x) && (8..52).contains(&y) || (27..33).contains(&y) && (8..52).contains(&x)).collect();
        let l = auto(&on, w, h, 60.0);
        assert_eq!(l.len(), 2, "{l:?}");
        for l in &l {
            let (a, b) = (l[0], *l.last().unwrap());
            assert!((b[0] - a[0] > 30.0) != (b[1] - a[1] > 30.0), "{a:?} {b:?}");
        }
    }
    /// 左右に分かれる字は、右の部分の方が上から始まっていても、左の部分を書き終えてから。口の形は、左の縦・上から右の縦・下の横の順
    #[test]
    fn auto_writes_the_left_part_first() {
        let (w, h) = (80usize, 60usize);
        let bar = |x: usize, y: usize, r: [usize; 4]| (r[0]..r[2]).contains(&x) && (r[1]..r[3]).contains(&y);
        // 左: 縦と、下の横。右: 上の横と、縦
        let shape = [[14, 14, 19, 52], [8, 40, 30, 45], [40, 6, 72, 11], [54, 6, 59, 54]];
        let on: Vec<bool> = (0..w * h).map(|i| shape.iter().any(|r| bar(i % w, i / w, *r))).collect();
        let l = auto(&on, w, h, 60.0);
        let first = l.iter().position(|l| middle(l) > 36.0).unwrap();
        assert!(first > 0 && l[..first].iter().all(|l| middle(l) < 36.0) && l[first..].iter().all(|l| middle(l) > 36.0), "{l:?}");
        let on: Vec<bool> = (0..w * h).map(|i| bar(i % w, i / w, [10, 10, 60, 50]) && !bar(i % w, i / w, [16, 16, 54, 44])).collect();
        let l = auto(&on, w, h, 60.0);
        let ends: Vec<_> = l.iter().map(|l| (l[0], *l.last().unwrap())).collect();
        assert_eq!(l.len(), 3, "{ends:?}");
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 5.0;
        let (tl, bl, br) = ([13.0, 13.0], [13.0, 47.0], [57.0, 47.0]);
        assert!(near(ends[0].0, tl) && near(ends[0].1, bl) && near(ends[1].0, tl) && near(ends[1].1, br) && near(ends[2].0, bl) && near(ends[2].1, br), "{ends:?}");
    }
}
