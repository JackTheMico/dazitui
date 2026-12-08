//! 跟打会话：接收上屏文本，与原文逐字比对并维护回改记录。

use std::collections::HashMap;
use std::time::Duration;

use crate::settings::Settings;

/// 单个字符的比对状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharStatus {
    /// 与原文对齐，打对。
    Correct,
    /// 与原文对不齐，打错。
    Wrong,
}

/// 一次上屏文本后的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeResult {
    /// 本次上屏每个字符的对/错状态，与 committed 一一对应。
    pub statuses: Vec<CharStatus>,
    /// 本次上屏过程中发生的回改次数。
    pub edit_count: u32,
}

/// 错字类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorType {
    /// 与原文不一致的错字（typed: 输入的字符, expected: 期望的原文对应位置字符）。
    Mismatch { typed: char, expected: Option<char> },
    /// 回改（删除的字符）。
    Backspace { deleted: char },
}

/// 判断输入的字符与期望的字符在跟打比对中是否视为匹配。
///
/// 中文输入中，标点符号在不同输入法、键盘布局或状态下常有等价变体：
/// - 双引号：中文左双引号 `“` (\u{201c})、中文右双引号 `”` (\u{201d})、ASCII 双引号 `"` (\u{0022})、全角双引号 `＂` (\u{ff02}) 互为等价。
/// - 单引号：中文左单引号 `‘` (\u{2018})、中文右单引号 `’` (\u{2019})、ASCII 单引号 `'` (\u{0027})、全角单引号 `＇` (\u{ff07}) 互为等价。
pub fn chars_match(typed: char, expected: char) -> bool {
    if typed == expected {
        return true;
    }
    match expected {
        '“' | '”' | '"' | '＂' => matches!(typed, '“' | '”' | '"' | '＂'),
        '‘' | '’' | '\'' | '＇' => matches!(typed, '‘' | '’' | '\'' | '＇'),
        _ => false,
    }
}

/// 检查两个字符是否构成常见的成对引号或括号。
pub fn is_paired_punctuation(open: char, close: char) -> bool {
    matches!(
        (open, close),
        ('“', '”')
            | ('"', '"')
            | ('‘', '’')
            | ('\'', '\'')
            | ('（', '）')
            | ('(', ')')
            | ('【', '】')
            | ('[', ']')
            | ('《', '》')
            | ('<', '>')
            | ('「', '」')
            | ('『', '』')
    )
}

/// 打错点信息（发生时间 + 当时即时 WPM + 错误类型）。
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorPoint {
    /// 发生时间（相对会话开始的秒数）。
    pub time_secs: f64,
    /// 发生时刻的即时/平滑 WPM。
    pub wpm: f64,
    /// 错误类型。
    pub error_type: ErrorType,
}

/// 一次上屏提交占据的输入字符区间与提交时刻的累计用时。
///
/// 用于赛后专项练习按词归因耗时：词耗时 = 覆盖该词末字的提交时刻 − 该词之前最近一次提交时刻。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitMark {
    /// 本次上屏在输入中的起始字符下标（含）。
    pub start: usize,
    /// 本次上屏在输入中的结束字符下标（不含）。
    pub end: usize,
    /// 提交时刻相对会话开始的累计用时。
    pub elapsed: Duration,
}

/// 待练词类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrillWordKind {
    /// 错词：包含错字或回改的词。
    Wrong,
    /// 慢词：词内平均单字耗时显著高于本场中位水平。
    Slow,
}

/// 赛后专项练习的待练词。
#[derive(Debug, Clone, PartialEq)]
pub struct DrillWord {
    /// 原文中的正确写法。
    pub word: String,
    /// 归入待练的原因。
    pub kind: DrillWordKind,
    /// 严重度：错词为错误次数，慢词为词内平均单字耗时（秒）。
    pub severity: f64,
    /// 在原文中的起始字符下标。
    pub start: usize,
}

/// 慢词判定阈值：词内平均单字耗时超过本场中位的多少倍。
pub const SLOW_WORD_FACTOR: f64 = 1.5;
/// 单个词计入慢词判定的耗时上限（秒），避免 AFK 造成误判。
pub const SLOW_WORD_MAX_SECS: f64 = 5.0;
/// 中位基线所需的最少有效词样本数。
pub const SLOW_WORD_MIN_SAMPLES: usize = 5;

/// 内部记录的打字事件。
#[derive(Debug, Clone, PartialEq)]
struct TypingEvent {
    elapsed: Duration,
    strokes: u32,
    is_correct: bool,
    error: Option<ErrorType>,
}

/// 跟打进行中的实时指标读数（用于 TUI 对照区右下角实时渲染）。
#[derive(Debug, Clone, PartialEq)]
pub struct RealtimeMetrics {
    /// 累计平均 WPM（总录入字数 / 已用时分钟，毛速度口径，错字不扣）。
    pub cumulative_wpm: f64,
    /// 即时平滑 WPM（近 2.0 秒滑动窗口，含错字）。
    pub rolling_wpm: f64,
    /// 累计平均击速 KPS（总击数 / 已用时秒）。
    pub cumulative_kps: f64,
    /// 即时平滑击速 KPS（近 2.0 秒滑动窗口）。
    pub rolling_kps: f64,
    /// 平均码长（总击数 / 已上屏字数）。
    pub key_length: f64,
    /// 累计总击数（并击算 1 击，含回改）。
    pub total_strokes: u32,
}

/// 跟打统计结果（完成或提前结束时计算）。
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    /// WPM：每分钟正确字数（正确字数 / 用时分钟）。
    pub wpm: f64,
    /// KPS：每秒击键数（总击数 / 用时秒）。
    pub kps: f64,
    /// 码长：总击数 / 已上屏字数。
    pub key_length: f64,
    /// 总击数（含回改，并击算一击）。
    pub total_strokes: u32,
    /// 最终比对一致的字符数（正确字数）。
    pub correct_chars: usize,
    /// 最终比对不一致的字符数（不含回改）。
    pub wrong_chars: usize,
    /// 回改次数。
    pub edits: u32,
    /// 错字 = 最终不一致字符数 + 回改次数。
    pub wrong_total: u32,
    /// 已上屏字符数。
    pub typed_chars: usize,
    /// 打词字符数（通过多字词组提交输入的字符总数，用于 52dazi 打词率统计）。
    pub phrase_chars: usize,
    /// 按键频率（按键 → 次数，按次数降序）。
    pub key_frequency: Vec<(String, u32)>,
    /// 回改明细：被删除的字符（按删除顺序）。
    pub edit_details: Vec<char>,
    /// 速度折线采样点：[(时间秒, 即时/平滑WPM)]。
    pub speed_samples: Vec<(f64, f64)>,
    /// 击速折线采样点：[(时间秒, 即时/平滑KPS)]。
    pub kps_samples: Vec<(f64, f64)>,
    /// 打错点集合（按时间排序）。
    pub error_points: Vec<ErrorPoint>,
}

/// 内置赛文组大小：每组 10 个单位（单字赛文=10 字，词组赛文=10 词）。
/// 组内可自由打/退；组边界处设门槛——当前组全对才放行进下一组。
pub const GROUP_SIZE: usize = 10;

/// 判断字符是否为 ASCII 或常用中文全角标点符号。
fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '，' | '。'
                | '！'
                | '？'
                | '；'
                | '：'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '、'
                | '…'
                | '—'
                | '～'
                | '·'
                | '「'
                | '」'
                | '『'
                | '』'
                | '〔'
                | '〕'
                | '〈'
                | '〉'
                | '﹏'
                | '＿'
        )
}

/// 单字练习组末未达标信息。
#[derive(Debug, Clone, PartialEq)]
pub struct TargetFailure {
    /// 实际单组速度（WPM）。
    pub actual_wpm: f64,
    /// 目标速度（WPM，0.0 表示不设限），最多 1 位小数（ADR 0015）。
    pub target_wpm: f64,
    /// 实际单组击键（KPS）。
    pub actual_kps: f64,
    /// 目标击键（KPS，0.0 表示不设限）。
    pub target_kps: f64,
    /// 本组跟打期间是否发生过回改。
    pub has_edits: bool,
    /// 到达组末是否存在错字。
    pub has_mismatches: bool,
    /// 是否触发了就地乱序重打。
    pub shuffled: bool,
}

impl TargetFailure {
    /// 格式化未达标提示文案（展示失败原因与重置状态）。
    pub fn format_notice(&self) -> String {
        let has_kps = self.target_kps > 0.0;
        let has_wpm = self.target_wpm > 0.0;
        let speed_passed = match (has_kps, has_wpm) {
            (true, true) => {
                self.actual_kps >= self.target_kps || self.actual_wpm >= self.target_wpm
            }
            (true, false) => self.actual_kps >= self.target_kps,
            (false, true) => self.actual_wpm >= self.target_wpm,
            (false, false) => true,
        };
        let has_err = self.has_edits || self.has_mismatches;
        let suffix = if self.shuffled {
            "已打乱重置，请直接打字重打本组"
        } else {
            "已重置，请直接打字重打本组"
        };

        let mut parts = Vec::new();
        if has_err {
            parts.push("含错字/回改".to_string());
        }
        if !speed_passed {
            if has_wpm {
                parts.push(format!(
                    "速度: {}/{} WPM",
                    Settings::format_target_wpm(self.actual_wpm),
                    Settings::format_target_wpm(self.target_wpm)
                ));
            }
            if has_kps {
                parts.push(format!(
                    "击键: {}/{}",
                    Settings::format_target_kps(self.actual_kps),
                    Settings::format_target_kps(self.target_kps)
                ));
            }
        }

        if parts.is_empty() {
            format!("未达标 — {}", suffix)
        } else {
            format!("未达标 ({}) — {}", parts.join(", "), suffix)
        }
    }
}

#[derive(Debug, Clone)]
struct GroupSnapshot {
    events_len: usize,
    total_strokes: u32,
    edits: u32,
    phrase_chars: usize,
    key_counts: HashMap<String, u32>,
    edit_details_len: usize,
    commit_marks_len: usize,
}

/// 跟打会话状态机。
///
/// 持有原文与当前已上屏的输入，通过 LCS 对齐逐字比对。
/// `completed_groups` 跟踪已全对完成的组数，
/// 用于内置赛文的组边界门槛：组内可自由打/退，但退格不可跨越已完成组边界。
/// `group_gated` 为 true 时启用组边界门槛（内置赛文），为 false 时无门槛（离线/在线赛文）。
///
/// `group_bounds` 为预计算的每组字符范围 `[(start, end), ...]`（词组赛文用）。
/// 非空时 `current_group_bounds` 按词组边界确定组的字符范围
/// （每组 GROUP_SIZE 个词）；为空时回退到单字赛文逻辑（每组 GROUP_SIZE 字）。
pub struct Session {
    original: Vec<char>,
    input: Vec<char>,
    edits: u32,
    total_strokes: u32,
    phrase_chars: usize,
    key_counts: HashMap<String, u32>,
    edit_details: Vec<char>,
    commit_marks: Vec<CommitMark>,
    completed_groups: usize,
    group_gated: bool,
    group_bounds: Vec<(usize, usize)>,
    events: Vec<TypingEvent>,
    group_size: usize,
    target_kps: f64,
    target_wpm: f64,
    target_gated: bool,
    group_start_elapsed: Option<Duration>,
    group_snapshot: Option<GroupSnapshot>,
    last_target_failure: Option<TargetFailure>,
    resumed_chars: usize,
    retry_shuffle: bool,
}

impl Session {
    /// 以赛文原文初始化跟打会话（无组门槛）。
    pub fn new(original: &str) -> Self {
        Self::new_gated(original, false)
    }

    /// 以赛文原文初始化跟打会话，指定是否启用组边界门槛（内置赛文，使用默认组大小 10）。
    pub fn new_gated(original: &str, group_gated: bool) -> Self {
        Self::new_gated_with_words(original, group_gated, &[])
    }

    /// 以赛文原文初始化跟打会话，指定组边界门槛及词组边界（默认组大小 10）。
    pub fn new_gated_with_words(
        original: &str,
        group_gated: bool,
        word_boundaries: &[(usize, usize)],
    ) -> Self {
        Self::new_gated_with_words_and_size(original, group_gated, word_boundaries, GROUP_SIZE)
    }

    /// 以赛文原文初始化跟打会话，指定组边界门槛、词组边界及自定义分组大小。
    pub fn new_gated_with_words_and_size(
        original: &str,
        group_gated: bool,
        word_boundaries: &[(usize, usize)],
        group_size: usize,
    ) -> Self {
        let group_size = group_size.max(1);
        let group_bounds = if group_gated && !word_boundaries.is_empty() {
            // 每 group_size 个词合并为一组的字符范围
            word_boundaries
                .chunks(group_size)
                .map(|chunk| {
                    let start = chunk.first().map(|b| b.0).unwrap_or(0);
                    let end = chunk.last().map(|b| b.1).unwrap_or(0);
                    (start, end)
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            original: original.chars().collect(),
            input: Vec::new(),
            edits: 0,
            total_strokes: 0,
            phrase_chars: 0,
            key_counts: HashMap::new(),
            edit_details: Vec::new(),
            commit_marks: Vec::new(),
            completed_groups: 0,
            group_gated,
            group_bounds,
            events: Vec::new(),
            group_size,
            target_kps: 0.0,
            target_wpm: 0.0,
            target_gated: false,
            group_start_elapsed: None,
            group_snapshot: None,
            last_target_failure: None,
            resumed_chars: 0,
            retry_shuffle: false,
        }
    }

    /// 获取当前总击数（并击算一击，含回改）。
    pub fn total_strokes(&self) -> u32 {
        self.total_strokes
    }

    /// 设置单字练习目标门槛（目标击键 KPS 与目标速度 WPM，均支持 1 位小数，ADR 0015）。
    pub fn set_targets(&mut self, target_kps: f64, target_wpm: f64) {
        self.target_kps = target_kps.max(0.0);
        self.target_wpm = target_wpm.max(0.0);
        self.target_gated = true;
    }

    /// 获取当前目标击键设置。
    pub fn target_kps(&self) -> f64 {
        self.target_kps
    }

    /// 获取当前目标速度设置。
    pub fn target_wpm(&self) -> f64 {
        self.target_wpm
    }

    /// 是否开启了目标门槛且至少有一项设定值 > 0。
    pub fn is_target_gated(&self) -> bool {
        self.target_gated && (self.target_kps > 0.0 || self.target_wpm > 0.0)
    }

    /// 提取并清空最近一次目标未达标信息。
    pub fn take_target_failure(&mut self) -> Option<TargetFailure> {
        self.last_target_failure.take()
    }

    /// 查看最近一次目标未达标信息。
    pub fn last_target_failure(&self) -> Option<&TargetFailure> {
        self.last_target_failure.as_ref()
    }

    /// 设置单字练习未达标乱序重打开关。
    pub fn set_retry_shuffle(&mut self, retry_shuffle: bool) {
        self.retry_shuffle = retry_shuffle;
    }

    /// 获取单字练习未达标乱序重打开关状态。
    pub fn is_retry_shuffle(&self) -> bool {
        self.retry_shuffle
    }

    /// 获取已上屏字符切片。
    pub fn input_chars(&self) -> &[char] {
        &self.input
    }

    /// 获取当前组目标字符。
    pub fn current_group_target_chars(&self) -> Vec<char> {
        let (start, end) = self.current_group_bounds();
        self.original
            .get(start..end)
            .map(|s| s.to_vec())
            .unwrap_or_default()
    }

    /// 就地随机打乱指定字符区间的顺序（保证不同于打乱前）。
    pub fn shuffle_group(&mut self, group_start: usize, group_end: usize) {
        if group_end <= group_start || group_end > self.original.len() {
            return;
        }
        let slice = &mut self.original[group_start..group_end];
        if slice.len() <= 1 {
            return;
        }
        let all_same = slice.windows(2).all(|w| w[0] == w[1]);
        if all_same {
            return;
        }
        use rand::seq::SliceRandom;
        let mut rng = rand::rng();
        let prev = slice.to_vec();
        for _ in 0..10 {
            slice.shuffle(&mut rng);
            if slice != prev.as_slice() {
                break;
            }
        }
    }

    fn take_snapshot(&self) -> GroupSnapshot {
        GroupSnapshot {
            events_len: self.events.len(),
            total_strokes: self.total_strokes,
            edits: self.edits,
            phrase_chars: self.phrase_chars,
            key_counts: self.key_counts.clone(),
            edit_details_len: self.edit_details.len(),
            commit_marks_len: self.commit_marks.len(),
        }
    }

    fn rollback_current_group(&mut self, group_start: usize) {
        self.input.truncate(group_start);
        if let Some(snap) = self.group_snapshot.take() {
            self.events.truncate(snap.events_len);
            self.total_strokes = snap.total_strokes;
            self.edits = snap.edits;
            self.phrase_chars = snap.phrase_chars;
            self.key_counts = snap.key_counts;
            self.edit_details.truncate(snap.edit_details_len);
            self.commit_marks.truncate(snap.commit_marks_len);
        }
        self.group_start_elapsed = None;
    }

    fn calculate_group_metrics(
        &self,
        group_start: usize,
        group_end: usize,
        elapsed: Duration,
    ) -> (f64, f64, bool) {
        let dur = elapsed.saturating_sub(self.group_start_elapsed.unwrap_or(elapsed));
        let dur_secs = dur.as_secs_f64();
        let dur_mins = dur_secs / 60.0;
        let char_count = group_end - group_start;
        let group_wpm = if dur_mins > 0.0001 {
            char_count as f64 / dur_mins
        } else {
            0.0
        };
        let snap_strokes = self
            .group_snapshot
            .as_ref()
            .map(|s| s.total_strokes)
            .unwrap_or(0);
        let group_strokes = self.total_strokes.saturating_sub(snap_strokes);
        let group_kps = if dur_secs > 0.0001 {
            group_strokes as f64 / dur_secs
        } else {
            0.0
        };

        let has_kps = self.target_gated && self.target_kps > 0.0;
        let has_wpm = self.target_gated && self.target_wpm > 0.0;
        let speed_passed = match (has_kps, has_wpm) {
            (true, true) => group_kps >= self.target_kps || group_wpm >= self.target_wpm,
            (true, false) => group_kps >= self.target_kps,
            (false, true) => group_wpm >= self.target_wpm,
            (false, false) => true,
        };

        (group_wpm, group_kps, speed_passed)
    }

    /// 上屏一段文本：追加到输入末尾，重新与原文比对，返回本次字符的对/错。
    pub fn type_text(&mut self, committed: &str) -> TypeResult {
        self.type_text_with_strokes_at(committed, committed.chars().count() as u32, Duration::ZERO)
    }

    /// 上屏一段文本并携带相对时间戳。
    ///
    /// 组边界门槛（内置赛文）：当前组（`GROUP_SIZE` 字）全对才放行。
    /// 多字符输入跨组边界时只接受到当前组末尾，超出部分丢弃。
    pub fn type_text_at(&mut self, committed: &str, elapsed: Duration) -> TypeResult {
        self.type_text_with_strokes_at(committed, committed.chars().count() as u32, elapsed)
    }

    /// 上屏一段文本，指定本次物理击数（支持并击算一击）并携带相对时间戳。
    pub fn type_text_with_strokes_at(
        &mut self,
        committed: &str,
        strokes: u32,
        elapsed: Duration,
    ) -> TypeResult {
        let mut chars: Vec<char> = committed.chars().collect();
        let start = self.input.len();

        // 针对输入法/终端自动成对符号上屏（如按 " 自动上屏 “” 并把光标移至中间，但终端只收到 “” 两个字符）：
        // 若输入前缀是 2 字符的成对标点，且当前待打位置期望开符号、而原文紧随其后的下一个位置并非闭符号，
        // 则自动剥离冗余的闭符号，防止多录入字符导致后续正文全部错位标红。
        if chars.len() >= 2 && is_paired_punctuation(chars[0], chars[1]) {
            if let Some(&expected_char) = self.original.get(start) {
                if chars_match(chars[0], expected_char) {
                    let next_expected = self.original.get(start + 1).copied();
                    if next_expected.map_or(true, |ne| !chars_match(chars[1], ne)) {
                        chars.remove(1);
                    }
                }
            }
        }

        let accept_len = if self.group_gated {
            let (_, group_end) = self.current_group_bounds();
            group_end.saturating_sub(self.input.len()).min(chars.len())
        } else {
            chars.len()
        };

        let is_single_char = self.group_bounds.is_empty();
        if accept_len > 0
            && self.group_gated
            && ((self.target_gated && (self.target_kps > 0.0 || self.target_wpm > 0.0))
                || (self.retry_shuffle && is_single_char))
            && self.group_start_elapsed.is_none()
        {
            self.group_start_elapsed = Some(elapsed);
            self.group_snapshot = Some(self.take_snapshot());
        }

        if accept_len > 0 {
            let accepted_slice = &chars[..accept_len];
            let mut word_len = accepted_slice.len();
            if word_len > 1 {
                if let Some(&last_char) = accepted_slice.last() {
                    if is_punctuation(last_char) {
                        word_len -= 1;
                    }
                }
                if word_len > 1 {
                    self.phrase_chars += word_len;
                }
            }
        }

        self.input.extend(chars[..accept_len].iter().copied());
        if accept_len > 0 {
            self.commit_marks.push(CommitMark {
                start,
                end: start + accept_len,
                elapsed,
            });
        }

        let all_statuses = self.align();
        let statuses = all_statuses[start..].to_vec();

        let effective_strokes = if accept_len == 0 { 0 } else { strokes.max(1) };
        self.total_strokes += effective_strokes;

        for (offset, &c) in chars[..accept_len].iter().enumerate() {
            let pos = start + offset;
            let is_correct = statuses.get(offset) == Some(&CharStatus::Correct);
            let expected = self.original.get(pos).copied();
            let error = if is_correct {
                None
            } else {
                Some(ErrorType::Mismatch { typed: c, expected })
            };
            let ev_strokes = if offset == 0 { effective_strokes } else { 0 };
            self.events.push(TypingEvent {
                elapsed,
                strokes: ev_strokes,
                is_correct,
                error,
            });
        }

        // 检查当前组是否达到组末（仅组门槛模式）
        if self.group_gated {
            let (group_start, group_end) = self.current_group_bounds();
            if self.input.len() >= group_end && group_end > group_start {
                let is_single_char = self.group_bounds.is_empty();
                let all_correct = (group_start..group_end).all(|i| {
                    self.input
                        .get(i)
                        .is_some_and(|&ic| chars_match(ic, self.original[i]))
                });

                if self.retry_shuffle && is_single_char {
                    let initial_edits = self.group_snapshot.as_ref().map(|s| s.edits).unwrap_or(0);
                    let has_edits = self.edits > initial_edits;
                    let has_mismatches = !all_correct;
                    let (group_wpm, group_kps, speed_passed) =
                        self.calculate_group_metrics(group_start, group_end, elapsed);
                    let passed = all_correct && !has_edits && speed_passed;

                    if passed {
                        self.completed_groups += 1;
                        self.group_start_elapsed = None;
                        self.group_snapshot = None;
                        self.last_target_failure = None;
                    } else {
                        self.last_target_failure = Some(TargetFailure {
                            actual_wpm: group_wpm,
                            target_wpm: if self.target_gated {
                                self.target_wpm
                            } else {
                                0.0
                            },
                            actual_kps: group_kps,
                            target_kps: if self.target_gated {
                                self.target_kps
                            } else {
                                0.0
                            },
                            has_edits,
                            has_mismatches,
                            shuffled: true,
                        });
                        self.rollback_current_group(group_start);
                        self.shuffle_group(group_start, group_end);
                    }
                } else if all_correct {
                    if self.target_gated && (self.target_kps > 0.0 || self.target_wpm > 0.0) {
                        let (group_wpm, group_kps, passed) =
                            self.calculate_group_metrics(group_start, group_end, elapsed);

                        if passed {
                            self.completed_groups += 1;
                            self.group_start_elapsed = None;
                            self.group_snapshot = None;
                            self.last_target_failure = None;
                        } else {
                            self.last_target_failure = Some(TargetFailure {
                                actual_wpm: group_wpm,
                                target_wpm: self.target_wpm,
                                actual_kps: group_kps,
                                target_kps: self.target_kps,
                                has_edits: false,
                                has_mismatches: false,
                                shuffled: false,
                            });
                            self.rollback_current_group(group_start);
                        }
                    } else {
                        self.completed_groups += 1;
                        self.group_start_elapsed = None;
                        self.group_snapshot = None;
                        self.last_target_failure = None;
                    }
                }
            }
        }
        TypeResult {
            statuses,
            edit_count: 0,
        }
    }

    /// 回改一次：删除最后一个已上屏字符，返回是否成功。
    pub fn backspace(&mut self) -> bool {
        self.backspace_at(Duration::ZERO)
    }

    /// 回改一次并携带相对时间戳。
    ///
    /// 组边界门槛（内置赛文）：已完成组的起始位置不可回改（锁住已完成组）。
    pub fn backspace_at(&mut self, elapsed: Duration) -> bool {
        let group_start = if self.group_gated {
            let (start, _) = self.current_group_bounds();
            if self.input.len() <= start {
                return false;
            }
            start
        } else {
            0
        };
        if let Some(c) = self.input.pop() {
            if self.group_gated && self.target_gated && self.input.len() == group_start {
                self.rollback_current_group(group_start);
                return true;
            }
            self.edits += 1;
            self.total_strokes += 1;
            self.edit_details.push(c);
            self.events.push(TypingEvent {
                elapsed,
                strokes: 1,
                is_correct: false,
                error: Some(ErrorType::Backspace { deleted: c }),
            });
            true
        } else {
            false
        }
    }

    /// 记录一次按键（用于按键频率统计）。
    ///
    /// `key` 为按键的字符串表示，如 "a"、"Backspace"、"Enter"。
    pub fn record_key(&mut self, key: &str) {
        *self.key_counts.entry(key.to_string()).or_insert(0) += 1;
    }

    /// 获取当前按键频率统计映射。
    pub fn key_counts(&self) -> &HashMap<String, u32> {
        &self.key_counts
    }

    /// 筛选在滑动窗口 `(t_start, t]` 内的打字事件及有效时间跨度（带前 0.5s 平滑防抖）。
    fn events_in_window(&self, t: f64, window: f64) -> (impl Iterator<Item = &TypingEvent>, f64) {
        let t_start = (t - window).max(0.0);
        let dt = (t - t_start).max(0.5);
        let iter = self.events.iter().filter(move |e| {
            let s = e.elapsed.as_secs_f64();
            if t_start == 0.0 {
                s >= 0.0 && s <= t
            } else {
                s > t_start && s <= t
            }
        });
        (iter, dt)
    }

    /// 计算给定时间点 `t` 处的即时/平滑 WPM（基于 2 秒滑动窗口）。
    fn calc_rolling_wpm(&self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        let (events, dt) = self.events_in_window(t, 2.0);
        // 毛速度口径：统计窗口内"实际录入的字符数"（含错字），退格不计入字符数。
        let char_count = events
            .filter(|e| !matches!(e.error, Some(ErrorType::Backspace { .. })))
            .count();
        (char_count as f64 / dt) * 60.0
    }

    /// 计算给定时间点 `t` 处的即时/平滑 KPS（基于 2 秒滑动窗口）。
    fn calc_rolling_kps(&self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        let (events, dt) = self.events_in_window(t, 2.0);
        let stroke_count: u32 = events.map(|e| e.strokes).sum();
        stroke_count as f64 / dt
    }

    /// 计算时间序列速度采样点。
    fn compute_speed_samples(&self, total_secs: f64) -> Vec<(f64, f64)> {
        if total_secs <= 0.0 {
            return vec![(0.0, 0.0)];
        }
        let mut samples = Vec::new();
        samples.push((0.0, 0.0));

        let mut t = 1.0;
        while t < total_secs {
            let wpm = self.calc_rolling_wpm(t);
            samples.push((t, wpm));
            t += 1.0;
        }
        if total_secs > 0.0 {
            let last_t = samples.last().map(|s| s.0).unwrap_or(0.0);
            if (total_secs - last_t).abs() > 0.01 {
                let wpm = self.calc_rolling_wpm(total_secs);
                samples.push((total_secs, wpm));
            }
        }
        samples
    }

    /// 计算时间序列击速采样点。
    fn compute_kps_samples(&self, total_secs: f64) -> Vec<(f64, f64)> {
        if total_secs <= 0.0 {
            return vec![(0.0, 0.0)];
        }
        let mut samples = Vec::new();
        samples.push((0.0, 0.0));

        let mut t = 1.0;
        while t < total_secs {
            let kps = self.calc_rolling_kps(t);
            samples.push((t, kps));
            t += 1.0;
        }
        if total_secs > 0.0 {
            let last_t = samples.last().map(|s| s.0).unwrap_or(0.0);
            if (total_secs - last_t).abs() > 0.01 {
                let kps = self.calc_rolling_kps(total_secs);
                samples.push((total_secs, kps));
            }
        }
        samples
    }

    /// 计算打错点信息列表。
    fn compute_error_points(&self) -> Vec<ErrorPoint> {
        self.events
            .iter()
            .filter_map(|e| {
                e.error.as_ref().map(|err| {
                    let t = e.elapsed.as_secs_f64();
                    let wpm = self.calc_rolling_wpm(t);
                    ErrorPoint {
                        time_secs: t,
                        wpm,
                        error_type: err.clone(),
                    }
                })
            })
            .collect()
    }

    /// 获取当前时刻的实时复合指标（用于 TUI 对照区右下角实时渲染）。
    pub fn realtime_metrics(&self, elapsed: Duration) -> RealtimeMetrics {
        let secs = elapsed.as_secs_f64();
        let effective_secs = secs.max(0.5);
        let session_typed = self.input.len().saturating_sub(self.resumed_chars);
        let cumulative_wpm = if secs <= 0.0 {
            0.0
        } else {
            (session_typed as f64 / effective_secs) * 60.0
        };
        let cumulative_kps = if secs <= 0.0 {
            0.0
        } else {
            self.total_strokes as f64 / effective_secs
        };
        let rolling_wpm = self.calc_rolling_wpm(secs);
        let rolling_kps = self.calc_rolling_kps(secs);
        let key_length = if session_typed == 0 {
            0.0
        } else {
            self.total_strokes as f64 / session_typed as f64
        };
        RealtimeMetrics {
            cumulative_wpm,
            rolling_wpm,
            cumulative_kps,
            rolling_kps,
            key_length,
            total_strokes: self.total_strokes,
        }
    }

    /// 计算跟打统计（完成或提前结束时调用，不消耗会话）。
    pub fn finish(&self, elapsed: Duration) -> Stats {
        let statuses = self.align();
        let session_statuses = if self.resumed_chars < statuses.len() {
            &statuses[self.resumed_chars..]
        } else {
            &[]
        };
        let correct = session_statuses
            .iter()
            .filter(|s| **s == CharStatus::Correct)
            .count();
        let wrong = session_statuses.len() - correct;
        let total_secs = elapsed.as_secs_f64();
        // 毛速度（52dazi 口径）：以当前会话"实际录入字数"为分子，错字不扣速度。
        let typed = self.input.len().saturating_sub(self.resumed_chars);
        let wpm = if total_secs <= 0.0 {
            0.0
        } else if total_secs < 0.5 {
            // 防御性保护：对于 <0.5s 的极短用时或单次瞬间上屏，按最小 0.5s 分母归一化并硬顶截断在 2000 WPM
            (typed as f64 / 0.5 * 60.0).min(2000.0)
        } else {
            typed as f64 / total_secs * 60.0
        };
        let kps = if total_secs <= 0.0 {
            0.0
        } else if total_secs < 0.5 {
            (self.total_strokes as f64 / 0.5).min(100.0)
        } else {
            self.total_strokes as f64 / total_secs
        };
        let key_length = if typed == 0 {
            0.0
        } else {
            self.total_strokes as f64 / typed as f64
        };
        let mut key_frequency: Vec<(String, u32)> = self
            .key_counts
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        key_frequency.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let speed_samples = self.compute_speed_samples(total_secs);
        let kps_samples = self.compute_kps_samples(total_secs);
        let error_points = self.compute_error_points();
        Stats {
            wpm,
            kps,
            key_length,
            total_strokes: self.total_strokes,
            correct_chars: correct,
            wrong_chars: wrong,
            edits: self.edits,
            wrong_total: (wrong as u32) + self.edits,
            typed_chars: typed,
            phrase_chars: self.phrase_chars,
            key_frequency,
            edit_details: self.edit_details.clone(),
            speed_samples,
            kps_samples,
            error_points,
        }
    }

    /// 本次会话的提交级时间标记（按提交先后排列）。
    pub fn commit_marks(&self) -> &[CommitMark] {
        &self.commit_marks
    }

    /// 提取赛后专项练习的待练词（错词 + 慢词）。
    ///
    /// `boundaries` 为原文的词边界 `[(start, end), ...]`（字符下标，左闭右开），
    /// 一般由 `WordIndex::word_boundaries()` 给出。纯标点/空白词会被剔除，单字词保留。
    ///
    /// - 错词：词内任一字符曾打错或回改，按词去重后保留错误次数最多的一次。
    /// - 慢词：词内平均单字耗时超过本场中位 `SLOW_WORD_FACTOR` 倍；
    ///   中位基线只统计「一次打对」且已完成提交的词；有效样本不足
    ///   `SLOW_WORD_MIN_SAMPLES` 时不做慢词提取；单词耗时上限 `SLOW_WORD_MAX_SECS`。
    /// - 去重：错词优先于慢词；同类保留更严重的一次。
    ///
    /// 返回顺序：错词优先（按错误次数降序），其后慢词（按平均单字耗时降序），
    /// 同严重度按原文位置升序。
    pub fn extract_drill_words(&self, boundaries: &[(usize, usize)]) -> Vec<DrillWord> {
        let total = self.original.len();
        if total == 0 || boundaries.is_empty() {
            return Vec::new();
        }

        // 逐字错误计数（含错字与回改落点）。
        let mut error_counts = vec![0u32; total];
        let mut pos = 0usize;
        for event in &self.events {
            match &event.error {
                Some(ErrorType::Mismatch { .. }) => {
                    if pos < total {
                        error_counts[pos] += 1;
                    }
                    pos += 1;
                }
                Some(ErrorType::Backspace { .. }) => {
                    if pos > 0 {
                        pos -= 1;
                        if pos < total {
                            error_counts[pos] += 1;
                        }
                    }
                }
                None => pos += 1,
            }
        }

        struct Candidate {
            start: usize,
            end: usize,
            errors: u32,
            avg_secs: Option<f64>,
        }

        let mut candidates = Vec::new();
        let mut baseline = Vec::new();
        for &(start, end) in boundaries {
            let start = start.min(total);
            let end = end.min(total);
            if end <= start {
                continue;
            }
            let word: String = self.original[start..end].iter().collect();
            if word.chars().all(|c| c.is_whitespace() || is_punctuation(c)) {
                continue;
            }
            let errors: u32 = error_counts[start..end].iter().sum();
            let avg_secs = self.word_average_char_secs(start, end);
            if errors == 0
                && let Some(avg) = avg_secs
            {
                baseline.push(avg);
            }
            candidates.push(Candidate {
                start,
                end,
                errors,
                avg_secs,
            });
        }

        let slow_threshold = if baseline.len() >= SLOW_WORD_MIN_SAMPLES {
            median(&baseline) * SLOW_WORD_FACTOR
        } else {
            f64::INFINITY
        };

        let mut merged: HashMap<String, DrillWord> = HashMap::new();
        for candidate in candidates {
            let word: String = self.original[candidate.start..candidate.end]
                .iter()
                .collect();
            let (kind, severity) = if candidate.errors > 0 {
                (DrillWordKind::Wrong, candidate.errors as f64)
            } else if let Some(avg) = candidate.avg_secs
                && avg > slow_threshold
            {
                (DrillWordKind::Slow, avg)
            } else {
                continue;
            };
            let entry = DrillWord {
                word: word.clone(),
                kind,
                severity,
                start: candidate.start,
            };
            match merged.get(&word) {
                Some(existing) if !drill_word_more_severe(&entry, existing) => {}
                _ => {
                    merged.insert(word, entry);
                }
            }
        }

        let mut words: Vec<DrillWord> = merged.into_values().collect();
        words.sort_by(|a, b| {
            let kind_rank = |kind: DrillWordKind| match kind {
                DrillWordKind::Wrong => 0u8,
                DrillWordKind::Slow => 1u8,
            };
            kind_rank(a.kind)
                .cmp(&kind_rank(b.kind))
                .then(b.severity.total_cmp(&a.severity))
                .then(a.start.cmp(&b.start))
        });
        words
    }

    /// 词内平均单字耗时（秒）：完成该词末字的提交时刻 − 该词之前最近一次提交时刻。
    ///
    /// 词未被提交完成时返回 `None`；耗时按 `SLOW_WORD_MAX_SECS` 截断。
    fn word_average_char_secs(&self, start: usize, end: usize) -> Option<f64> {
        if end <= start {
            return None;
        }
        let last_index = end - 1;
        let completion = self.commit_marks.iter().find(|m| m.end > last_index)?;
        let previous = self
            .commit_marks
            .iter()
            .rev()
            .find(|m| m.end <= start)
            .map(|m| m.elapsed)
            .unwrap_or(Duration::ZERO);
        let duration = completion
            .elapsed
            .saturating_sub(previous)
            .min(Duration::from_secs_f64(SLOW_WORD_MAX_SECS));
        Some(duration.as_secs_f64() / (end - start) as f64)
    }

    /// 当前跟打区的全部字符及其对/错状态（TUI 全量渲染用）。
    pub fn display(&self) -> Vec<(char, CharStatus)> {
        self.align()
            .into_iter()
            .zip(self.input.iter().copied())
            .map(|(s, c)| (c, s))
            .collect()
    }

    /// 原文侧每个字符的跟打状态（TUI 对照区着色用）。
    ///
    /// 逐位比较：input 的第 k 个字符对应 original 的第 k 个位置；
    /// 相同 → `Some(Correct)`，不同 → `Some(Wrong)`，未被 input 覆盖 → `None`。
    pub fn original_status(&self) -> Vec<(char, Option<CharStatus>)> {
        self.original
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let status = self.input.get(i).map(|&ic| {
                    if chars_match(ic, c) {
                        CharStatus::Correct
                    } else {
                        CharStatus::Wrong
                    }
                });
                (c, status)
            })
            .collect()
    }

    /// 已上屏的字符数。
    pub fn len(&self) -> usize {
        self.input.len()
    }

    /// 赛文总字符数。
    pub fn original_len(&self) -> usize {
        self.original.len()
    }

    /// 是否还没有任何上屏字符（续打模式下，历史预填字符不算入当前会话上屏字符）。
    pub fn is_empty(&self) -> bool {
        self.input.len() <= self.resumed_chars
    }

    /// 续打时预填的历史字符数（不计入当前会话的打字用时、字数及毛速度）。
    pub fn resumed_chars(&self) -> usize {
        self.resumed_chars
    }

    /// 是否已上屏完整篇原文。
    ///
    /// 组边界门槛（内置赛文）：所有组全部全对才算完成。
    /// 词组赛文：`completed_groups >= group_bounds.len()`。
    /// 单字赛文：`completed_groups * group_size >= original.len()`。
    /// 非门槛模式：上屏长度 ≥ 原文长度即完成。
    pub fn is_complete(&self) -> bool {
        if self.group_gated {
            if !self.group_bounds.is_empty() {
                self.completed_groups >= self.group_bounds.len()
            } else {
                self.completed_groups * self.group_size >= self.original.len()
            }
        } else {
            self.input.len() >= self.original.len()
        }
    }

    /// 累计回改次数。
    pub fn edit_count(&self) -> u32 {
        self.edits
    }

    /// 已全对完成的组数。TUI 据此计算当前页起始。
    pub fn completed_groups(&self) -> usize {
        self.completed_groups
    }

    /// 当前会话的分组大小（字/词数）。
    pub fn group_size(&self) -> usize {
        self.group_size
    }

    /// 从指定已完成组数续打（用于跨会话保留进度）。
    ///
    /// 将内部已完成组计数直接置为 `completed`（裁剪到合法范围），并把 `input`
    /// 预填为这 `completed` 组的正确原文，使会话状态与「用户已亲手打完这些组」一致：
    /// `current_group_bounds()` / TUI 当前页起始落到第 `completed` 组，且已完成组的
    /// 对照状态为全对，续打时从正确位置继续而非从篇首重打。
    pub fn set_completed_groups(&mut self, completed: usize) {
        let completed = completed.min(self.total_groups());
        self.completed_groups = completed;
        self.group_start_elapsed = None;
        self.group_snapshot = None;
        self.last_target_failure = None;
        self.input.clear();
        self.commit_marks.clear();
        if completed == 0 {
            self.resumed_chars = 0;
            return;
        }
        // 词组赛文：已完成范围 = 第 0 组到已完成组最后一个词的结束边界。
        if let Some(&(_, last_end)) = self.group_bounds.get(completed - 1) {
            let end = last_end.min(self.original.len());
            self.input.extend_from_slice(&self.original[..end]);
        } else {
            // 单字赛文：每组 group_size 字。
            let end = (completed * self.group_size).min(self.original.len());
            self.input.extend_from_slice(&self.original[..end]);
        }
        self.resumed_chars = self.input.len();
    }

    /// 从指定字符偏移量续打（用于分章赛文或长文精确断点续打）。
    ///
    /// 将 `offset` 之前的字符预填为正确原文，使光标直接停在 `offset` 处接续输入；
    /// `resumed_chars` 记录为该偏移量，后续打字成绩（WPM、准确率、用时）从断点后开始计算。
    pub fn set_resumed_chars(&mut self, offset: usize) {
        let offset = offset.min(self.original.len());
        self.input.clear();
        self.commit_marks.clear();
        self.group_start_elapsed = None;
        self.group_snapshot = None;
        self.last_target_failure = None;
        if offset == 0 {
            self.resumed_chars = 0;
            return;
        }
        self.input.extend_from_slice(&self.original[..offset]);
        self.resumed_chars = self.input.len();
    }

    /// 总组数。
    pub fn total_groups(&self) -> usize {
        if !self.group_bounds.is_empty() {
            self.group_bounds.len()
        } else if self.original.is_empty() {
            0
        } else {
            (self.original.len() + self.group_size - 1) / self.group_size
        }
    }

    /// 当前组的字符范围 `[start, end)`（`end` 尾组截断到原文长度）。
    ///
    /// 词组赛文（`group_bounds` 非空）：按词组边界确定，每组 `group_size` 个词。
    /// 单字赛文（`group_bounds` 为空）：按字符索引，每组 `group_size` 字。
    pub fn current_group_bounds(&self) -> (usize, usize) {
        if let Some(&(s, e)) = self.group_bounds.get(self.completed_groups) {
            let end = e.min(self.original.len());
            (s, end)
        } else {
            let start = self.completed_groups * self.group_size;
            let end = (start + self.group_size).min(self.original.len());
            (start, end)
        }
    }

    /// 对 input 与 original 做 LCS 对齐，返回 input 每个字符的对/错。
    fn align(&self) -> Vec<CharStatus> {
        let m = self.input.len();
        let n = self.original.len();
        if m == 0 || n == 0 {
            return vec![CharStatus::Wrong; m];
        }

        // dp[i][j] = LCS(input[0..i], original[0..j]) 长度
        let mut dp = vec![vec![0usize; n + 1]; m + 1];
        for i in 1..=m {
            for j in 1..=n {
                dp[i][j] = if chars_match(self.input[i - 1], self.original[j - 1]) {
                    dp[i - 1][j - 1] + 1
                } else {
                    dp[i - 1][j].max(dp[i][j - 1])
                };
            }
        }

        // 回溯：input 中参与 LCS 的字符为 Correct，其余为 Wrong。
        let mut statuses = vec![CharStatus::Wrong; m];
        let (mut i, mut j) = (m, n);
        while i > 0 && j > 0 {
            if chars_match(self.input[i - 1], self.original[j - 1]) {
                statuses[i - 1] = CharStatus::Correct;
                i -= 1;
                j -= 1;
            } else if dp[i - 1][j] >= dp[i][j - 1] {
                i -= 1;
            } else {
                j -= 1;
            }
        }
        statuses
    }
}

/// 计算中位数（偶数取下中位与上中位的平均值）。
fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.is_empty() {
        0.0
    } else if sorted.len() % 2 == 0 {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

/// 判断 `candidate` 是否比 `existing` 更该保留（错词优先，同类严重度更高者优先）。
fn drill_word_more_severe(candidate: &DrillWord, existing: &DrillWord) -> bool {
    let rank = |kind: DrillWordKind| match kind {
        DrillWordKind::Wrong => 0u8,
        DrillWordKind::Slow => 1u8,
    };
    let candidate_rank = rank(candidate.kind);
    let existing_rank = rank(existing.kind);
    candidate_rank < existing_rank
        || (candidate_rank == existing_rank && candidate.severity > existing.severity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_correct_type_text_marks_every_char_correct() {
        let mut session = Session::new("你好世界");
        let r = session.type_text("你好世界");
        assert_eq!(
            r.statuses,
            vec![
                CharStatus::Correct,
                CharStatus::Correct,
                CharStatus::Correct,
                CharStatus::Correct
            ]
        );
        assert!(session.is_complete());
    }

    #[test]
    fn wrong_char_is_marked_wrong() {
        let mut session = Session::new("你好世界");
        // 打错一个字：把「世」打成「四」
        let r = session.type_text("你好四界");
        assert_eq!(
            r.statuses,
            vec![
                CharStatus::Correct,
                CharStatus::Correct,
                CharStatus::Wrong,
                CharStatus::Correct
            ]
        );
    }

    #[test]
    fn extra_typed_char_is_wrong_but_does_not_crash() {
        let mut session = Session::new("你好世界");
        // 多打一个字：你好呀世界 — 非门槛模式不截断，全部接受
        let r = session.type_text("你好呀世界");
        // LCS 对齐后「呀」为 Wrong，其余 Correct
        assert_eq!(r.statuses.len(), 5);
        assert_eq!(r.statuses[2], CharStatus::Wrong);
        assert!(
            r.statuses
                .iter()
                .filter(|s| **s == CharStatus::Correct)
                .count()
                == 4
        );
    }

    #[test]
    fn missing_char_advances_without_crash() {
        let mut session = Session::new("你好世界");
        // 少打一个字：你好界
        let r = session.type_text("你好界");
        assert_eq!(r.statuses.len(), 3);
        assert!(r.statuses.iter().all(|s| *s == CharStatus::Correct));
    }

    #[test]
    fn backspace_counts_as_edit() {
        let mut session = Session::new("你好世界");
        session.type_text("你好");
        assert_eq!(session.edit_count(), 0);
        assert!(session.backspace());
        assert_eq!(session.edit_count(), 1);
        assert_eq!(session.len(), 1);
        // 空输入时回改无效
        assert!(session.backspace());
        assert!(!session.backspace());
    }

    #[test]
    fn display_reflects_current_statuses() {
        let mut session = Session::new("你好世界");
        session.type_text("你好四");
        let display = session.display();
        assert_eq!(display.len(), 3);
        assert_eq!(display[0], ('你', CharStatus::Correct));
        assert_eq!(display[2], ('四', CharStatus::Wrong));
    }

    #[test]
    fn finish_all_correct_gives_correct_wpm() {
        let mut session = Session::new("你好世界");
        session.type_text("你好世界");
        // 10 个正确字 / 60 秒 = 10 WPM
        let stats = session.finish(Duration::from_secs(60));
        assert_eq!(stats.correct_chars, 4);
        assert_eq!(stats.wrong_chars, 0);
        assert_eq!(stats.wrong_total, 0);
        assert_eq!(stats.typed_chars, 4);
        assert!(
            (stats.wpm - 4.0).abs() < 1e-9,
            "wpm 应为 4.0，得到 {}",
            stats.wpm
        );
    }

    #[test]
    fn finish_wrong_plus_edits_is_wrong_total() {
        let mut session = Session::new("你好世界");
        session.type_text("你好四"); // 「四」错
        session.backspace(); // 回改一次
        session.type_text("世");
        session.type_text("界");
        let stats = session.finish(Duration::from_secs(60));
        // 最终不一致 0（都改对了），回改 1 → 错字 1
        assert_eq!(stats.wrong_chars, 0);
        assert_eq!(stats.edits, 1);
        assert_eq!(stats.wrong_total, 1);
        assert_eq!(stats.edit_details, vec!['四']);
    }

    #[test]
    fn finish_wpm_zero_when_no_elapsed_time() {
        let mut session = Session::new("你好世界");
        session.type_text("你好");
        let stats = session.finish(Duration::ZERO);
        assert_eq!(stats.wpm, 0.0);
    }

    #[test]
    fn original_status_none_when_nothing_typed() {
        let session = Session::new("你好世界");
        let statuses = session.original_status();
        assert_eq!(statuses.len(), 4);
        assert!(statuses.iter().all(|(_, s)| s.is_none()));
    }

    #[test]
    fn original_status_correct_for_matching_prefix() {
        let mut session = Session::new("你好世界");
        session.type_text("你好");
        let statuses = session.original_status();
        assert_eq!(statuses[0], ('你', Some(CharStatus::Correct)));
        assert_eq!(statuses[1], ('好', Some(CharStatus::Correct)));
        assert_eq!(statuses[2], ('世', None));
        assert_eq!(statuses[3], ('界', None));
    }

    #[test]
    fn original_status_wrong_at_mismatched_position() {
        let mut session = Session::new("你好世界");
        session.type_text("你好四");
        let statuses = session.original_status();
        assert_eq!(statuses[0], ('你', Some(CharStatus::Correct)));
        assert_eq!(statuses[1], ('好', Some(CharStatus::Correct)));
        assert_eq!(statuses[2], ('世', Some(CharStatus::Wrong)));
        assert_eq!(statuses[3], ('界', None));
    }

    #[test]
    fn original_status_ignores_extra_input_chars() {
        let mut session = Session::new("你好世界");
        session.type_text("你好世界四"); // 多打一个
        let statuses = session.original_status();
        assert!(
            statuses
                .iter()
                .all(|(_, s)| *s == Some(CharStatus::Correct))
        );
        assert_eq!(statuses.len(), 4);
    }

    #[test]
    fn original_status_after_backspace_reverts() {
        let mut session = Session::new("你好世界");
        session.type_text("你好四");
        session.backspace();
        let statuses = session.original_status();
        assert_eq!(statuses[2], ('世', None)); // 回改后该位置回到未打到
        assert_eq!(statuses[0], ('你', Some(CharStatus::Correct)));
    }

    #[test]
    fn key_frequency_reconstructed_sorted() {
        let mut session = Session::new("你好世界");
        session.record_key("n");
        session.record_key("i");
        session.record_key("n");
        session.record_key("Backspace");
        session.record_key("n");
        let stats = session.finish(Duration::from_secs(60));
        let freq: Vec<(String, u32)> = stats.key_frequency;
        assert_eq!(freq[0], ("n".to_string(), 3));
        assert_eq!(freq[1], ("Backspace".to_string(), 1));
        assert_eq!(freq[2], ("i".to_string(), 1));
        // 按次数降序：n(3) > Backspace(1) = i(1)，同次数按键名升序
        assert_eq!(freq.len(), 3);
    }

    #[test]
    fn completed_groups_starts_at_zero() {
        let session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        assert_eq!(session.completed_groups(), 0);
    }

    #[test]
    fn type_text_advances_group_when_all_correct() {
        // 13 字赛文：第一组 10 字全对 → completed_groups 推进到 1
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        session.type_text("一二三四五六七八九十");
        assert_eq!(session.completed_groups(), 1, "第一组 10 字全对应推进到 1");
        assert!(!session.is_complete(), "尾组未打完不应判定完成");
    }

    #[test]
    fn type_text_does_not_advance_when_wrong() {
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        // 第 10 字打错 → 组未全对 → completed_groups 不推进
        session.type_text("一二三四五六七八九X");
        assert_eq!(session.completed_groups(), 0, "组内有错字不应推进");
        assert!(!session.is_complete());
    }

    #[test]
    fn type_text_advances_after_correcting_wrong_in_group() {
        // 组内打错 → 回改 → 改对 → 推进
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        session.type_text("一二三四五六七八九X");
        assert_eq!(session.completed_groups(), 0);
        session.backspace(); // 删掉 'X'
        session.type_text("十"); // 改对
        assert_eq!(session.completed_groups(), 1, "改对后应推进");
    }

    #[test]
    fn backspace_locked_at_group_boundary() {
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        session.type_text("一二三四五六七八九十");
        assert_eq!(session.completed_groups(), 1);
        // 已完成组的起始位置不可退格
        assert!(!session.backspace(), "组边界处退格应返回 false");
        assert_eq!(session.len(), 10, "退格失败不应改变 input 长度");
    }

    #[test]
    fn backspace_works_within_group() {
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        session.type_text("一二三");
        assert!(session.backspace(), "组内退格应成功");
        assert_eq!(session.len(), 2);
    }

    #[test]
    fn type_text_truncates_at_group_boundary() {
        // 赛文 13 字，第一组 10 字。一次上屏 12 字 → 只接受 10 字
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        let r = session.type_text("一二三四五六七八九十甲乙");
        assert_eq!(session.len(), 10, "跨组边界应截断到 10 字");
        assert_eq!(r.statuses.len(), 10, "返回的状态应只含接受的 10 字");
        assert_eq!(session.completed_groups(), 1, "第一组全对应推进");
    }

    #[test]
    fn is_complete_requires_all_groups_correct() {
        // 13 字赛文：第一组 10 字 + 尾组 3 字，尾组全对才算完成
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        session.type_text("一二三四五六七八九十");
        assert!(!session.is_complete(), "尾组未打不应完成");
        session.type_text("甲乙丙");
        assert!(session.is_complete(), "尾组全对应判定完成");
        assert_eq!(session.completed_groups(), 2);
    }

    #[test]
    fn is_complete_false_when_group_has_wrong() {
        let mut session = Session::new_gated("一二三四五六七八九十甲乙丙", true);
        session.type_text("一二三四五六七八九十");
        session.type_text("甲乙X"); // 尾组有错字
        assert!(!session.is_complete(), "尾组有错字不应完成");
        assert_eq!(session.completed_groups(), 1);
    }

    // ---- Issue #39 时序速度采样与打错事件记录测试 ----

    #[test]
    fn time_series_speed_samples_reflects_burst_and_pause() {
        let mut session = Session::new("一二三四五六七八九十");
        // 第 1 秒打了 2 个字（正确）
        session.type_text_at("一二", Duration::from_secs(1));
        // 第 2 秒打了 2 个字（正确）
        session.type_text_at("三四", Duration::from_secs(2));
        // 第 3-4 秒暂停（无输入）
        // 第 5 秒打了 2 个字（正确）
        session.type_text_at("五六", Duration::from_secs(5));

        let stats = session.finish(Duration::from_secs(5));
        assert!(!stats.speed_samples.is_empty());
        assert_eq!(stats.speed_samples[0], (0.0, 0.0));

        // 第 1 秒样本
        let s1 = stats
            .speed_samples
            .iter()
            .find(|(t, _)| (*t - 1.0).abs() < 1e-3)
            .unwrap();
        // 2 字 / 1s * 60 = 120 WPM
        assert!((s1.1 - 120.0).abs() < 1.0);

        // 第 4 秒样本（暂停阶段：在 [2.0, 4.0] 窗口内只有 2.0s 时的输入，窗口内无新字增量）
        let s4 = stats
            .speed_samples
            .iter()
            .find(|(t, _)| (*t - 4.0).abs() < 1e-3)
            .unwrap();
        assert_eq!(s4.1, 0.0);
    }

    #[test]
    fn error_points_records_mismatches_and_backspaces() {
        let mut session = Session::new("你好世界");
        // 1.0s: 打对「你」
        session.type_text_at("你", Duration::from_secs_f64(1.0));
        // 2.0s: 打错「四」（期望「好」）
        session.type_text_at("四", Duration::from_secs_f64(2.0));
        // 2.5s: 回改删掉「四」
        session.backspace_at(Duration::from_secs_f64(2.5));
        // 3.0s: 改对「好」
        session.type_text_at("好", Duration::from_secs_f64(3.0));

        let stats = session.finish(Duration::from_secs_f64(3.0));
        assert_eq!(stats.error_points.len(), 2);

        // 错误点 1：Mismatch
        let ep1 = &stats.error_points[0];
        assert!((ep1.time_secs - 2.0).abs() < 1e-3);
        assert_eq!(
            ep1.error_type,
            ErrorType::Mismatch {
                typed: '四',
                expected: Some('好'),
            }
        );

        // 错误点 2：Backspace
        let ep2 = &stats.error_points[1];
        assert!((ep2.time_secs - 2.5).abs() < 1e-3);
        assert_eq!(ep2.error_type, ErrorType::Backspace { deleted: '四' });
    }

    #[test]
    fn finish_empty_session_has_default_speed_samples_and_error_points() {
        let session = Session::new("你好");
        let stats = session.finish(Duration::ZERO);
        assert_eq!(stats.speed_samples, vec![(0.0, 0.0)]);
        assert_eq!(stats.kps_samples, vec![(0.0, 0.0)]);
        assert_eq!(stats.kps, 0.0);
        assert_eq!(stats.key_length, 0.0);
        assert_eq!(stats.total_strokes, 0);
        assert!(stats.error_points.is_empty());
    }

    #[test]
    fn strokes_and_chording_kps_calculation() {
        let mut session = Session::new("到是王");
        // 「到」：并击 1 击，用时 1.0s
        session.type_text_with_strokes_at("到", 1, Duration::from_secs_f64(1.0));
        assert_eq!(session.total_strokes(), 1);

        // 「是」：三码 3 击，用时 2.0s
        session.type_text_with_strokes_at("是", 3, Duration::from_secs_f64(2.0));
        assert_eq!(session.total_strokes(), 4);

        // 回改 1 击（删「是」），用时 2.5s
        session.backspace_at(Duration::from_secs_f64(2.5));
        assert_eq!(session.total_strokes(), 5);

        // 重新打「是」3 击，用时 3.0s
        session.type_text_with_strokes_at("是", 3, Duration::from_secs_f64(3.0));
        assert_eq!(session.total_strokes(), 8);

        // 打「王」4 击，用时 4.0s
        session.type_text_with_strokes_at("王", 4, Duration::from_secs_f64(4.0));
        assert_eq!(session.total_strokes(), 12);

        let stats = session.finish(Duration::from_secs_f64(4.0));
        assert_eq!(stats.total_strokes, 12);
        // KPS = 12 击 / 4s = 3.0
        assert_eq!(stats.kps, 3.0);
        // 码长 = 12 击 / 3 字 = 4.0
        assert_eq!(stats.key_length, 4.0);
        assert_eq!(stats.correct_chars, 3);
        assert_eq!(stats.edits, 1);
        assert!(!stats.kps_samples.is_empty());
    }

    #[test]
    fn realtime_metrics_cumulative_and_rolling() {
        let mut session = Session::new("一二三四五六");
        // 0.0s 初始状态
        let m0 = session.realtime_metrics(Duration::ZERO);
        assert_eq!(m0.cumulative_wpm, 0.0);
        assert_eq!(m0.cumulative_kps, 0.0);
        assert_eq!(m0.rolling_wpm, 0.0);
        assert_eq!(m0.rolling_kps, 0.0);

        // 1.0s: 打 2 字（2 击）
        session.type_text_with_strokes_at("一二", 2, Duration::from_secs_f64(1.0));
        let m1 = session.realtime_metrics(Duration::from_secs_f64(1.0));
        assert_eq!(m1.cumulative_wpm, 120.0); // 2 字 / 1s * 60 = 120
        assert_eq!(m1.cumulative_kps, 2.0); // 2 击 / 1s = 2.0
        assert_eq!(m1.key_length, 1.0); // 2 击 / 2 字 = 1.0

        // 2.0s: 打 2 字（2 击）
        session.type_text_with_strokes_at("三四", 2, Duration::from_secs_f64(2.0));
        let m2 = session.realtime_metrics(Duration::from_secs_f64(2.0));
        assert_eq!(m2.cumulative_wpm, 120.0); // 4 字 / 2s * 60 = 120
        assert_eq!(m2.cumulative_kps, 2.0); // 4 击 / 2s = 2.0
    }

    #[test]
    fn session_tracks_phrase_chars_on_word_commits() {
        let mut session = Session::new("我们一起打字推练习。");
        // 词组「我们」（2字）
        session.type_text("我们");
        // 单字「一」
        session.type_text("一");
        // 单字「起」
        session.type_text("起");
        // 词组「打字推」（3字）
        session.type_text("打字推");
        // 词组带标点「练习。」（2字中文 + 1标点，去除末尾标点后为 2 字词）
        session.type_text("练习。");

        let stats = session.finish(Duration::from_secs(5));
        // 打词字符总数 = 2(我们) + 0(一) + 0(起) + 3(打字推) + 2(练习) = 7
        assert_eq!(stats.phrase_chars, 7);
    }

    #[test]
    fn finish_clamps_sub_second_burst_wpm() {
        let mut session = Session::new("你好");
        session.type_text("你好");
        // 模拟瞬时 200 微秒上屏完成
        let stats = session.finish(Duration::from_micros(200));
        // 2 字 / 0.5s * 60 = 240 WPM，而非 579,433 WPM
        assert_eq!(stats.wpm, 240.0);
        assert!(stats.wpm <= 2000.0);
    }

    #[test]
    fn finish_gross_wpm_includes_uncorrected_wrong_chars() {
        // 52dazi 口径：错字不扣速度，毛速度按"总录入字数"计。
        let mut session = Session::new("你好世界");
        session.type_text("你好四"); // 「四」错且未改
        let stats = session.finish(Duration::from_secs(60));
        // 总录入 3 字 / 60s = 3 WPM（净口径下应为 2 WPM）
        assert_eq!(stats.typed_chars, 3);
        assert_eq!(stats.correct_chars, 2);
        assert_eq!(stats.wrong_chars, 1);
        assert!(
            (stats.wpm - 3.0).abs() < 1e-9,
            "毛速度 WPM 应为 3.0，得到 {}",
            stats.wpm
        );
    }

    #[test]
    fn custom_group_size_single_chars() {
        // 12 字赛文，每组 5 字
        let mut session =
            Session::new_gated_with_words_and_size("一二三四五六七八九十一二", true, &[], 5);
        assert_eq!(session.group_size(), 5);
        assert_eq!(session.total_groups(), 3); // 5 + 5 + 2 = 3 组
        assert_eq!(session.completed_groups(), 0);

        // 输入 5 字全对
        session.type_text("一二三四五");
        assert_eq!(session.completed_groups(), 1);
        assert!(!session.is_complete());

        // 输入第 2 组 5 字
        session.type_text("六七八九十");
        assert_eq!(session.completed_groups(), 2);
        assert!(!session.is_complete());

        // 输入最后 2 字
        session.type_text("一二");
        assert_eq!(session.completed_groups(), 3);
        assert!(session.is_complete());
    }

    #[test]
    fn resume_at_seeds_completed_groups() {
        // 12 字赛文，每组 5 字，共 3 组。
        let mut session =
            Session::new_gated_with_words_and_size("一二三四五六七八九十一二", true, &[], 5);
        assert_eq!(session.total_groups(), 3);
        // 从已完成 2 组的位置续打：completed_groups 被种到 2。
        session.set_completed_groups(2);
        assert_eq!(session.completed_groups(), 2);
        // 当前组应是第 3 组（字符 10..12 = "一二"）。
        session.type_text("一二");
        assert_eq!(session.completed_groups(), 3);
        assert!(session.is_complete());
    }

    #[test]
    fn custom_group_size_words() {
        // 6 个词，每组 3 词
        let word_bounds = vec![(0, 2), (2, 4), (4, 6), (6, 8), (8, 10), (10, 12)];
        let mut session = Session::new_gated_with_words_and_size(
            "我们大家一起练习跟打输入",
            true,
            &word_bounds,
            3,
        );
        assert_eq!(session.group_size(), 3);
        assert_eq!(session.total_groups(), 2); // 6 词 / 3 = 2 组

        // 输入前 3 词
        session.type_text("我们大家一起");
        assert_eq!(session.completed_groups(), 1);
        assert!(!session.is_complete());

        // 输入后 3 词
        session.type_text("练习跟打输入");
        assert_eq!(session.completed_groups(), 2);
        assert!(session.is_complete());
    }

    #[test]
    fn session_target_gating_kps_pass_and_wpm_pass() {
        let text = "一二三四五六七八九十";
        // 目标：6.0 KPS 或 60 WPM
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        session.set_targets(6.0, 60.0);
        assert!(session.is_target_gated());

        // 模拟 10 个字用时 5 秒打完，总击数 35 次：
        // KPS = 35 / 5.0 = 7.0 (>= 6.0，达标！)
        // WPM = 10 / (5/60) = 120 (>= 60，达标！)
        session.type_text_with_strokes_at("一二三四五", 15, Duration::from_secs(2));
        session.type_text_with_strokes_at("六七八九十", 20, Duration::from_secs(5));

        assert_eq!(session.completed_groups(), 1);
        assert!(session.is_complete());
        assert!(session.last_target_failure().is_none());
    }

    #[test]
    fn session_target_gating_fails_and_rollbacks() {
        let text = "一二三四五六七八九十";
        // 目标：8.0 KPS 或 100 WPM
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        session.set_targets(8.0, 100.0);

        // 两次输入在 10s 和 20s 发生，组跨度为 20s - 10s = 10s：
        // KPS = 10 / 10 = 1.0 (< 8.0)
        // WPM = 10 / (10/60) = 60 (< 100)
        // 两者皆未达标，应触发自动回滚重打！
        session.type_text_with_strokes_at("一二三四五", 5, Duration::from_secs(10));
        session.type_text_with_strokes_at("六七八九十", 5, Duration::from_secs(20));

        assert_eq!(session.completed_groups(), 0, "未达标不应放行进下一组");
        assert_eq!(session.len(), 0, "输入应被清空回退到组首");
        assert_eq!(session.total_strokes(), 0, "击数应回滚剥离");

        let failure = session.take_target_failure().expect("应记录未达标信息");
        assert_eq!(failure.target_wpm, 100.0);
        assert_eq!(failure.target_kps, 8.0);
        assert!((failure.actual_wpm - 60.0).abs() < 1.0);
        assert!((failure.actual_kps - 1.0).abs() < 0.1);
        assert!(session.take_target_failure().is_none(), "take 后应清空");

        // 重试尝试：快速打完，用时 1 秒，总击数 10 击
        // KPS = 10.0 (>= 8.0)，WPM = 600 (>= 100)，达标放行！
        session.type_text_with_strokes_at("一二三四五", 5, Duration::from_secs(25));
        session.type_text_with_strokes_at("六七八九十", 5, Duration::from_secs(26));

        assert_eq!(session.completed_groups(), 1, "重试达标后应放行进下一组");
        assert!(session.is_complete());
        assert_eq!(
            session.total_strokes(),
            10,
            "最终统计只包含成功重试的 10 击"
        );
    }

    #[test]
    fn session_target_gating_or_logic_one_met() {
        let text = "一二三四五六七八九十";
        // 目标：苛刻的 15.0 KPS 或 宽松的 30 WPM
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        session.set_targets(15.0, 30.0);

        // 用时 10 秒打完，10 击：
        // KPS = 1.0 (< 15.0，未达成)
        // WPM = 60 (>= 30，达成！)
        // OR 逻辑下应该放行！
        session.type_text_with_strokes_at("一", 1, Duration::ZERO);
        session.type_text_with_strokes_at("二三四五六七八九十", 9, Duration::from_secs(10));
        assert_eq!(session.completed_groups(), 1);
        assert!(session.is_complete());
        assert!(session.take_target_failure().is_none());
    }

    #[test]
    fn repro_single_target_kps_below_target_should_fail() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        // 用户仅配置目标击键 8.0，目标速度为 0（关）
        session.set_targets(8.0, 0.0);

        // 用时 10 秒打完 10 个字（第一字 0s，后续 10s），实际击键 1.0 < 8.0，实际速度 60 WPM
        session.type_text_with_strokes_at("一", 1, Duration::ZERO);
        session.type_text_with_strokes_at("二三四五六七八九十", 9, Duration::from_secs(10));

        // 预期未达标被阻断（completed_groups 应为 0）
        assert_eq!(
            session.completed_groups(),
            0,
            "仅设目标击键且未达标时，绝不能放行"
        );
        assert!(session.take_target_failure().is_some());
    }

    #[test]
    fn repro_single_target_wpm_below_target_should_fail() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        // 用户仅配置目标速度 120 WPM，目标击键为 0.0（关）
        session.set_targets(0.0, 120.0);

        // 用时 10 秒打完 10 个字，实际速度 60 WPM < 120 WPM
        session.type_text_with_strokes_at("一", 1, Duration::ZERO);
        session.type_text_with_strokes_at("二三四五六七八九十", 9, Duration::from_secs(10));

        // 预期未达标被阻断（completed_groups 应为 0）
        assert_eq!(
            session.completed_groups(),
            0,
            "仅设目标速度且未达标时，绝不能放行"
        );
        assert!(session.take_target_failure().is_some());
    }

    #[test]
    fn repro_single_batch_commit_should_not_fabricate_speed() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        session.set_targets(8.0, 100.0);

        // 一次性打完/提交 10 个字，耗时为 0 时绝不能虚构 600,000 WPM 放行！
        session.type_text_with_strokes_at("一二三四五六七八九十", 10, Duration::from_secs(5));
        assert_eq!(
            session.completed_groups(),
            0,
            "单次瞬间提交不能虚构速度放行"
        );
        assert!(session.take_target_failure().is_some());
    }

    #[test]
    fn repro_resume_does_not_inflate_wpm_or_stats() {
        // 模拟用户续打场景：500 字，每组 10 字，已完成 31 组（310 字）。
        let original: String = "一".repeat(500);
        let mut session = Session::new_gated_with_words_and_size(&original, true, &[], 10);
        session.set_completed_groups(31);

        // 续打开始前，当前跟打会话应处于就绪/空态（is_empty 为 true）
        assert!(session.is_empty(), "续打尚未输入字符时应处于就绪/空态");

        // 用户在第 32 组打入 10 个字，用时 30 秒（实际打字速度应为 20 WPM，绝非 500+ WPM）
        for _ in 0..10 {
            session.type_text_at("一", Duration::from_secs(30));
        }

        let metrics = session.realtime_metrics(Duration::from_secs(30));
        // 30 秒打 10 字： (10 / 30) * 60 = 20 WPM
        assert!(
            metrics.cumulative_wpm < 50.0,
            "续打实时速度不应把历史预填的 310 字算入当前用时：实际为 {:.1} WPM",
            metrics.cumulative_wpm
        );
        assert!(
            (metrics.cumulative_wpm - 20.0).abs() < 1.0,
            "实时速度应约为 20 WPM，实际为 {:.1}",
            metrics.cumulative_wpm
        );

        let stats = session.finish(Duration::from_secs(30));
        assert_eq!(
            stats.typed_chars, 10,
            "本轮跟打统计的 typed_chars 应仅为续打打入的 10 字"
        );
        assert_eq!(
            stats.correct_chars, 10,
            "本轮跟打统计的 correct_chars 应仅为续打打入的 10 字"
        );
        assert!(
            (stats.wpm - 20.0).abs() < 1.0,
            "结算速度应约为 20 WPM，实际为 {:.1}",
            stats.wpm
        );
    }

    #[test]
    fn test_backspace_to_group_start_resets_target_gating_timer() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        session.set_targets(8.0, 100.0);

        // 用户在 t = 10s 打错 2 字（6 击）
        session.type_text_with_strokes_at("一一", 6, Duration::from_secs(10));
        assert_eq!(session.total_strokes(), 6);
        assert_eq!(session.len(), 2);

        // 用户连续退格删回组首（t = 12s）
        assert!(session.backspace_at(Duration::from_secs(11)));
        assert_eq!(session.len(), 1);
        assert!(session.backspace_at(Duration::from_secs(12)));
        assert_eq!(session.len(), 0);

        // 回到组首后，击数与打错事件被剥离，起跑时钟被重置为待机态
        assert_eq!(
            session.total_strokes(),
            0,
            "回退到组首应完全剥离组内按键流水"
        );

        // 用户停顿至 t = 25s 才重新开始打字，并在 1 秒内（t = 26s）迅速打完 10 字（10 击）
        // 若时钟未重置，dur = 26 - 10 = 16s，KPS = 10 / 16 = 0.625 < 8.0（必然被误杀未达标）；
        // 正常重置后，dur = 26 - 25 = 1s，KPS = 10.0 >= 8.0，成功达标放行！
        session.type_text_with_strokes_at("一二三四五", 5, Duration::from_secs(25));
        session.type_text_with_strokes_at("六七八九十", 5, Duration::from_secs(26));

        assert_eq!(
            session.completed_groups(),
            1,
            "退格回退组首重置计时后，应能顺利达标放行"
        );
        assert!(session.is_complete());
        assert!(session.take_target_failure().is_none());
    }

    #[test]
    fn fractional_wpm_target_gates_at_its_exact_value() {
        // ADR 0015：目标速度支持小数后，判定按原值比较，不得先取整。
        // 10 字 / 5.2s => 实际 115.3846 WPM，恰好落在 115.0 与 115.5 之间。
        let text = "一二三四五六七八九十";
        let run = |target_wpm: f64| {
            let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
            session.set_targets(0.0, target_wpm);
            session.type_text_with_strokes_at("一", 1, Duration::ZERO);
            session.type_text_with_strokes_at("二三四五六七八九十", 9, Duration::from_millis(5200));
            session
        };

        let mut passed = run(115.0);
        assert_eq!(passed.completed_groups(), 1, "115.3846 WPM 应达标 115.0");
        assert!(passed.take_target_failure().is_none());

        let mut failed = run(115.5);
        assert_eq!(failed.completed_groups(), 0, "115.3846 WPM 不应达标 115.5");
        assert!(failed.take_target_failure().is_some());
    }

    #[test]
    fn test_target_failure_notice_wording() {
        let failure = TargetFailure {
            actual_wpm: 60.0,
            target_wpm: 100.0,
            actual_kps: 2.4,
            target_kps: 4.0,
            has_edits: false,
            has_mismatches: false,
            shuffled: false,
        };
        let notice = failure.format_notice();
        assert!(notice.contains("请直接打字重打本组"));
        assert!(!notice.contains("按任意键重打"));
    }

    #[test]
    fn target_failure_notice_keeps_display_consistent_with_gate() {
        // ADR 0015 D5：未达标提示中实际值与目标值同规渲染，
        // 避免出现「显示 115 却判定未达 115.5」这类自相矛盾的文案。
        let failure = TargetFailure {
            actual_wpm: 115.4,
            target_wpm: 115.5,
            actual_kps: 4.2,
            target_kps: 4.3,
            has_edits: false,
            has_mismatches: false,
            shuffled: false,
        };
        let notice = failure.format_notice();
        assert!(
            notice.contains("速度: 115.4/115.5 WPM"),
            "小数速度应原值渲染，实际: {notice}"
        );
        assert!(
            notice.contains("击键: 4.2/4.3"),
            "击键恒 1 位小数，实际: {notice}"
        );

        // 整数目标速度省去小数位
        let integral = TargetFailure {
            actual_wpm: 45.0,
            target_wpm: 100.0,
            actual_kps: 0.0,
            target_kps: 0.0,
            has_edits: false,
            has_mismatches: false,
            shuffled: false,
        };
        assert!(
            integral.format_notice().contains("速度: 45/100 WPM"),
            "整数速度不带小数，实际: {}",
            integral.format_notice()
        );
    }

    #[test]
    fn test_retry_shuffle_on_speed_failure() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated(text, true);
        session.set_targets(0.0, 100.0);
        session.set_retry_shuffle(true);
        assert!(session.is_retry_shuffle());

        // 慢速敲完本组（用时 60s，WPM = 10 < 100 触发未达标）
        session.type_text_with_strokes_at("一二三四五六七八九十", 10, Duration::from_secs(60));

        // 判定未达标：已完成组数为 0，输入已清空回退，且当前组字符顺序已被随机打乱
        assert_eq!(session.completed_groups(), 0);
        assert!(session.input_chars().is_empty());
        assert!(session.take_target_failure().is_some());

        let new_chars: String = session.current_group_target_chars().into_iter().collect();
        assert_eq!(new_chars.chars().count(), 10);
        assert_ne!(new_chars, text, "未达标后当前组字符顺序应被打乱");

        // 字符集合仍保持一致
        let mut sorted_orig: Vec<char> = text.chars().collect();
        sorted_orig.sort();
        let mut sorted_new: Vec<char> = new_chars.chars().collect();
        sorted_new.sort();
        assert_eq!(sorted_orig, sorted_new);
    }

    #[test]
    fn test_retry_shuffle_false_preserves_order_on_failure() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated(text, true);
        session.set_targets(0.0, 100.0);
        session.set_retry_shuffle(false);
        assert!(!session.is_retry_shuffle());

        session.type_text_with_strokes_at("一二三四五六七八九十", 10, Duration::from_secs(60));

        assert_eq!(session.completed_groups(), 0);
        assert!(session.input_chars().is_empty());
        let current_chars: String = session.current_group_target_chars().into_iter().collect();
        assert_eq!(current_chars, text, "关闭乱序重打时字符顺序不应被改变");
    }

    #[test]
    fn test_retry_shuffle_fails_on_group_end_with_edits_without_speed_targets() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated(text, true);
        // 不设速度与击键门槛（均为 0）
        session.set_targets(0.0, 0.0);
        session.set_retry_shuffle(true);

        // 先敲入 "一二"，再回改删除 "二"（产生回改），再打完本组
        session.type_text("一二");
        session.backspace();
        session.type_text("二三四五六七八九十");

        // 到达组末，虽然当前屏幕全部匹配原文，但因为发生了回改，必须判定未达标并就地打乱重跑！
        assert_eq!(session.completed_groups(), 0, "有回改时不得放行进下一组");
        assert!(session.input_chars().is_empty(), "未达标应清空本组输入");
        let failure = session.take_target_failure().expect("必须生成未达标记录");
        assert!(failure.has_edits);
        let notice = failure.format_notice();
        assert!(notice.contains("含错字/回改"));
        assert!(notice.contains("已打乱重置"));

        let new_chars: String = session.current_group_target_chars().into_iter().collect();
        assert_ne!(new_chars, text, "有回改未达标后当前组字符顺序必须被打乱");
    }

    #[test]
    fn test_retry_shuffle_passes_clean_run_without_targets() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated(text, true);
        session.set_targets(0.0, 0.0);
        session.set_retry_shuffle(true);

        // 零错字零回改一次性打完
        session.type_text("一二三四五六七八九十");

        assert_eq!(session.completed_groups(), 1);
        assert!(session.is_complete());
        assert!(session.take_target_failure().is_none());
    }

    #[test]
    fn test_retry_shuffle_fails_on_uncorrected_mismatch_at_group_end() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated(text, true);
        session.set_targets(0.0, 0.0);
        session.set_retry_shuffle(true);

        // 前 9 个对，第 10 个打错为 "错"
        session.type_text("一二三四五六七八九错");

        // 到达组末长度且存在错字，触发未达标清空并打乱
        assert_eq!(session.completed_groups(), 0);
        assert!(session.input_chars().is_empty());
        let failure = session
            .take_target_failure()
            .expect("错字到达组末必须触发未达标");
        assert!(failure.has_mismatches);

        let new_chars: String = session.current_group_target_chars().into_iter().collect();
        assert_ne!(new_chars, text);
    }

    #[test]
    fn test_retry_shuffle_consecutive_failures_reshuffles_each_time() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated(text, true);
        session.set_targets(0.0, 100.0);
        session.set_retry_shuffle(true);

        // 第 1 次慢速打完触发未达标
        let round1_target = session.current_group_target_chars();
        let str1: String = round1_target.iter().collect();
        session.type_text_with_strokes_at(&str1, 10, Duration::from_secs(30));
        assert!(session.take_target_failure().is_some());
        let round2_target = session.current_group_target_chars();
        assert_ne!(round1_target, round2_target);

        // 第 2 次针对新乱序依然慢速打完触发未达标
        let str2: String = round2_target.iter().collect();
        session.type_text_with_strokes_at(&str2, 10, Duration::from_secs(30));
        assert!(session.take_target_failure().is_some());
        let round3_target = session.current_group_target_chars();
        assert_ne!(round2_target, round3_target);
    }

    #[test]
    fn test_set_resumed_chars() {
        let text = "白日依山尽，黄河入海流。欲穷千里目，更上一层楼。";
        let mut session = Session::new(text);
        assert_eq!(session.resumed_chars(), 0);

        session.set_resumed_chars(6);
        assert_eq!(session.resumed_chars(), 6);
        assert_eq!(session.input_chars().len(), 6);
        assert_eq!(session.input_chars(), &['白', '日', '依', '山', '尽', '，']);

        // 接续输入正确的下一个字符
        session.type_text("黄");
        assert_eq!(session.input_chars().len(), 7);
        let stats = session.finish(Duration::from_secs(1));
        // 新击键字符为 1 个
        assert_eq!(stats.typed_chars, 1);
        assert_eq!(stats.correct_chars, 1);
    }

    #[test]
    fn test_quote_variants_match() {
        assert!(chars_match('“', '“'));
        assert!(chars_match('”', '“'));
        assert!(chars_match('"', '“'));
        assert!(chars_match('＂', '“'));
        assert!(chars_match('“', '”'));
        assert!(chars_match('"', '”'));

        assert!(chars_match('‘', '‘'));
        assert!(chars_match('’', '‘'));
        assert!(chars_match('\'', '‘'));
        assert!(chars_match('＇', '‘'));
        assert!(chars_match('‘', '’'));
        assert!(chars_match('\'', '’'));

        assert!(!chars_match('“', '‘'));
        assert!(!chars_match('a', '“'));
    }

    #[test]
    fn test_paired_quotes_auto_unpair() {
        let mut session = Session::new("“你好”");
        // 输入法按 " 输出成对 “”
        let res = session.type_text("“”");
        // 应自动剔除多余的闭引号，只接受开引号
        assert_eq!(res.statuses, vec![CharStatus::Correct]);
        assert_eq!(session.input_chars(), &['“']);

        // 输入正文
        let res2 = session.type_text("你好");
        assert_eq!(
            res2.statuses,
            vec![CharStatus::Correct, CharStatus::Correct]
        );

        // 输入闭引号时输入法再次输出成对 “”
        let res3 = session.type_text("“”");
        assert_eq!(res3.statuses, vec![CharStatus::Correct]);
        assert_eq!(session.input_chars(), &['“', '你', '好', '“']);
        assert!(session.is_complete());
    }

    #[test]
    fn test_quotes_in_full_dialogue_typing() {
        let text = "“呼，终于回来了。”松了一口气。";
        let mut session = Session::new(text);

        // 模拟输入法使用 ASCII 双引号 " 输入开闭引号
        session.type_text("\"呼，终于回来了。\"松了一口气。");
        assert_eq!(session.input_chars().len(), text.chars().count());
        let statuses = session.original_status();
        assert!(
            statuses
                .iter()
                .all(|(_, s)| *s == Some(CharStatus::Correct))
        );
        assert!(session.is_complete());
    }

    // ---- 赛后专项练习：待练词提取 ----

    #[test]
    fn extract_drill_words_dedups_repeated_wrong_word_keeping_worst() {
        let mut session = Session::new("世界世界");
        let boundaries = vec![(0, 2), (2, 4)];
        // 第一处「世界」：打错 → 回改 → 打对（2 次错误）
        session.type_text_at("世X", Duration::from_secs(1));
        session.backspace_at(Duration::from_secs(2));
        session.type_text_at("界", Duration::from_secs(3));
        // 第二处「世界」：打错 1 次
        session.type_text_at("四界", Duration::from_secs(4));

        let words = session.extract_drill_words(&boundaries);
        assert_eq!(words.len(), 1, "同一词只保留一条");
        assert_eq!(words[0].word, "世界");
        assert_eq!(words[0].kind, DrillWordKind::Wrong);
        assert_eq!(words[0].severity, 2.0, "应保留错误次数最多的一次");
    }

    #[test]
    fn extract_drill_words_marks_slow_word_against_median() {
        let text = "甲乙丙丁戊己庚辛壬癸子丑";
        let boundaries: Vec<(usize, usize)> = (0..12).step_by(2).map(|i| (i, i + 2)).collect();
        let mut session = Session::new(text);
        // 前 5 个词各 1 秒完成（平均 0.5s/字），第 6 个词用 3 秒（1.5s/字）
        let words: Vec<String> = text
            .chars()
            .collect::<Vec<_>>()
            .chunks(2)
            .map(|c| c.iter().collect())
            .collect();
        for (i, w) in words.iter().enumerate() {
            let secs = if i < 5 { i + 1 } else { 8 };
            session.type_text_at(w, Duration::from_secs(secs as u64));
        }

        let drill = session.extract_drill_words(&boundaries);
        assert_eq!(drill.len(), 1, "只有明显偏慢的词应被提取");
        assert_eq!(drill[0].word, "子丑");
        assert_eq!(drill[0].kind, DrillWordKind::Slow);
        assert!((drill[0].severity - 1.5).abs() < 1e-9);
    }

    #[test]
    fn extract_drill_words_skips_slow_detection_when_samples_too_few() {
        let text = "甲乙丙丁戊己庚辛";
        let boundaries: Vec<(usize, usize)> = (0..8).step_by(2).map(|i| (i, i + 2)).collect();
        let mut session = Session::new(text);
        let words: Vec<String> = text
            .chars()
            .collect::<Vec<_>>()
            .chunks(2)
            .map(|c| c.iter().collect())
            .collect();
        // 仅 4 个有效词（< 5），不做慢词提取
        for (i, w) in words.iter().enumerate() {
            let secs = if i < 3 { i + 1 } else { 20 };
            session.type_text_at(w, Duration::from_secs(secs as u64));
        }
        assert!(session.extract_drill_words(&boundaries).is_empty());
    }

    #[test]
    fn extract_drill_words_caps_single_word_duration_at_five_seconds() {
        let text = "甲乙丙丁戊己庚辛壬癸子丑";
        let boundaries: Vec<(usize, usize)> = (0..12).step_by(2).map(|i| (i, i + 2)).collect();
        let mut session = Session::new(text);
        let words: Vec<String> = text
            .chars()
            .collect::<Vec<_>>()
            .chunks(2)
            .map(|c| c.iter().collect())
            .collect();
        for (i, w) in words.iter().enumerate() {
            let secs = if i < 5 { i + 1 } else { 100 };
            session.type_text_at(w, Duration::from_secs(secs as u64));
        }
        let drill = session.extract_drill_words(&boundaries);
        assert_eq!(drill.len(), 1);
        assert!((drill[0].severity - SLOW_WORD_MAX_SECS / 2.0).abs() < 1e-9);
    }

    #[test]
    fn extract_drill_words_filters_pure_punctuation_tokens() {
        let mut session = Session::new("你，好");
        let boundaries = vec![(0, 1), (1, 2), (2, 3)];
        session.type_text_at("你X好", Duration::from_secs(1));
        assert!(
            session.extract_drill_words(&boundaries).is_empty(),
            "纯标点词不应进入待练词"
        );
    }

    #[test]
    fn commit_marks_are_recorded_and_truncated_on_group_rollback() {
        let text = "一二三四五六七八九十";
        let mut session = Session::new_gated_with_words_and_size(text, true, &[], 10);
        session.set_targets(0.0, 100.0);
        session.type_text_with_strokes_at(text, 10, Duration::from_secs(60));
        assert!(session.take_target_failure().is_some());
        assert!(
            session.commit_marks().is_empty(),
            "回滚应清理本组的提交标记"
        );
        assert!(session.input_chars().is_empty());
    }
}
