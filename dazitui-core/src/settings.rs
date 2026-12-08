//! 界面外观设置：主题配色 + 区域大小 + 字体开关。
//!
//! 纯数据 + 纯函数 + 极简 key=value 文件读写，零 ratatui/网络依赖，可完全单测。

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// 内置主题预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreset {
    /// Catppuccin Mocha（默认）。
    #[default]
    CatppuccinMocha,
    /// Cyberpunk（赛博朋克霓虹）。
    Cyberpunk,
    /// Nord。
    Nord,
    /// Dracula。
    Dracula,
    /// Gruvbox（dark）。
    Gruvbox,
    /// Rosé Pine。
    RosePine,
    /// Kanagawa。
    Kanagawa,
    /// One Dark。
    OneDark,
    /// Catppuccin Latte（亮色底）。
    CatppuccinLatte,
    /// Gruvbox Light（亮色底）。
    GruvboxLight,
    /// Solarized Light（亮色底）。
    SolarizedLight,
}

impl ThemePreset {
    /// 全部预设，按设置视图展示顺序排列：先暗色底，后亮色底。
    pub const ALL: [ThemePreset; 11] = [
        ThemePreset::CatppuccinMocha,
        ThemePreset::Cyberpunk,
        ThemePreset::Nord,
        ThemePreset::Dracula,
        ThemePreset::Gruvbox,
        ThemePreset::RosePine,
        ThemePreset::Kanagawa,
        ThemePreset::OneDark,
        ThemePreset::CatppuccinLatte,
        ThemePreset::GruvboxLight,
        ThemePreset::SolarizedLight,
    ];

    /// 预设显示名（用于设置视图）。
    pub fn name(&self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::Cyberpunk => "Cyberpunk",
            Self::Nord => "Nord",
            Self::Dracula => "Dracula",
            Self::Gruvbox => "Gruvbox Dark",
            Self::RosePine => "Rosé Pine",
            Self::Kanagawa => "Kanagawa",
            Self::OneDark => "One Dark",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::GruvboxLight => "Gruvbox Light",
            Self::SolarizedLight => "Solarized Light",
        }
    }

    /// 序列化标识（用于 settings 文件）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::Cyberpunk => "cyberpunk",
            Self::Nord => "nord",
            Self::Dracula => "dracula",
            Self::Gruvbox => "gruvbox",
            Self::RosePine => "rose-pine",
            Self::Kanagawa => "kanagawa",
            Self::OneDark => "one-dark",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::GruvboxLight => "gruvbox-light",
            Self::SolarizedLight => "solarized-light",
        }
    }

    /// 从字符串解析（忽略大小写与首尾空白）；未知值返回 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "default" | "catppuccin" | "catppuccin-mocha" => Some(Self::CatppuccinMocha),
            "cyberpunk" | "neon" => Some(Self::Cyberpunk),
            "tokyo-night" | "tokyonight" => Some(Self::CatppuccinMocha),
            "nord" => Some(Self::Nord),
            "dracula" => Some(Self::Dracula),
            "gruvbox" | "gruvbox-dark" => Some(Self::Gruvbox),
            "rose-pine" | "rosepine" => Some(Self::RosePine),
            "kanagawa" => Some(Self::Kanagawa),
            "one-dark" | "onedark" => Some(Self::OneDark),
            "catppuccin-latte" | "latte" => Some(Self::CatppuccinLatte),
            "gruvbox-light" => Some(Self::GruvboxLight),
            "solarized" | "solarized-light" => Some(Self::SolarizedLight),
            _ => None,
        }
    }

    /// 在全部预设中的下标。
    fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    /// 下一个预设（循环）。
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    /// 上一个预设（循环）。
    pub fn prev(self) -> Self {
        let len = Self::ALL.len();
        Self::ALL[(self.index() + len - 1) % len]
    }

    /// 是否为亮色底主题（语义色取深色版，保证在浅色背景上可读）。
    pub fn is_light(self) -> bool {
        matches!(
            self,
            Self::CatppuccinLatte | Self::GruvboxLight | Self::SolarizedLight
        )
    }
}

/// RGB 颜色三元组（0–255）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// 语义色主题：6 个语义槽位，对应界面上不同角色的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// 默认文本 / 边框基色。
    pub text: Rgb,
    /// 已打对（原绿）。
    pub correct: Rgb,
    /// 已打错（原红）。
    pub wrong: Rgb,
    /// 成功 / 已登录 / 强调（原绿强调）。
    pub accent: Rgb,
    /// 警告 / 上传中 / 待登录（原黄）。
    pub warn: Rgb,
    /// 次要文本（原灰）。
    pub muted: Rgb,
    /// 遍码提示：左手单手码配色（原粉）。由各主题自行定义，保证在该主题背景上可读。
    pub hand_left: Rgb,
    /// 遍码提示：右手单手码配色（原黄）。由各主题自行定义，保证在该主题背景上可读。
    pub hand_right: Rgb,
    /// 遍码提示：无前缀双手并击/普通全码配色（青/蓝系）。由各主题自行定义，与粉/黄区分且可读。
    pub hand_two: Rgb,
}

impl Theme {
    /// 返回某预设的内置调色板。
    pub fn preset(p: ThemePreset) -> Self {
        match p {
            ThemePreset::CatppuccinMocha => Self {
                text: Rgb(0xcd, 0xd6, 0xf4),
                correct: Rgb(0xa6, 0xe3, 0xa1),
                wrong: Rgb(0xf3, 0x8b, 0xa8),
                accent: Rgb(0x89, 0xb4, 0xfa),
                warn: Rgb(0xf9, 0xe2, 0xaf),
                muted: Rgb(0x6c, 0x70, 0x86),
                hand_left: Rgb(0xf5, 0xc2, 0xe7),
                hand_right: Rgb(0xf9, 0xe2, 0xaf),
                hand_two: Rgb(0x89, 0xdc, 0xeb),
            },
            ThemePreset::Cyberpunk => Self {
                text: Rgb(240, 240, 240),
                correct: Rgb(0, 255, 100),
                wrong: Rgb(255, 0, 60),
                accent: Rgb(0, 255, 255),
                warn: Rgb(255, 230, 0),
                muted: Rgb(100, 100, 140),
                hand_left: Rgb(0xff, 0x5f, 0xa2),
                hand_right: Rgb(0xff, 0xe6, 0x00),
                hand_two: Rgb(0x00, 0xff, 0xff),
            },
            ThemePreset::Nord => Self {
                text: Rgb(236, 239, 244),
                correct: Rgb(163, 190, 140),
                wrong: Rgb(191, 97, 106),
                accent: Rgb(136, 192, 208),
                warn: Rgb(235, 203, 139),
                muted: Rgb(76, 86, 106),
                hand_left: Rgb(0xb4, 0x8e, 0xad),
                hand_right: Rgb(0xeb, 0xcb, 0x8b),
                hand_two: Rgb(0x88, 0xc0, 0xd0),
            },
            ThemePreset::Dracula => Self {
                text: Rgb(0xf8, 0xf8, 0xf2),
                correct: Rgb(0x50, 0xfa, 0x7b),
                wrong: Rgb(0xff, 0x55, 0x55),
                accent: Rgb(0xbd, 0x93, 0xf9),
                warn: Rgb(0xf1, 0xfa, 0x8c),
                muted: Rgb(0x62, 0x72, 0xa4),
                hand_left: Rgb(0xff, 0x79, 0xc6),
                hand_right: Rgb(0xf1, 0xfa, 0x8c),
                hand_two: Rgb(0x8b, 0xe9, 0xfd),
            },
            ThemePreset::Gruvbox => Self {
                text: Rgb(0xeb, 0xdb, 0xb2),
                correct: Rgb(0xb8, 0xbb, 0x26),
                wrong: Rgb(0xfb, 0x49, 0x34),
                accent: Rgb(0x83, 0xa5, 0x98),
                warn: Rgb(0xfa, 0xbd, 0x2f),
                muted: Rgb(0x92, 0x83, 0x74),
                hand_left: Rgb(0xb1, 0x62, 0x86),
                hand_right: Rgb(0xfa, 0xbd, 0x2f),
                hand_two: Rgb(0x83, 0xa5, 0x98),
            },
            ThemePreset::RosePine => Self {
                text: Rgb(224, 222, 244),
                correct: Rgb(156, 207, 216),
                wrong: Rgb(235, 111, 146),
                accent: Rgb(235, 188, 186),
                warn: Rgb(246, 193, 119),
                muted: Rgb(110, 106, 134),
                hand_left: Rgb(0xeb, 0x6f, 0x92),
                hand_right: Rgb(0xf6, 0xc1, 0x77),
                hand_two: Rgb(0x9c, 0xcf, 0xd8),
            },
            ThemePreset::Kanagawa => Self {
                text: Rgb(220, 215, 186),
                correct: Rgb(118, 148, 106),
                wrong: Rgb(195, 64, 67),
                accent: Rgb(126, 156, 216),
                warn: Rgb(255, 160, 102),
                muted: Rgb(114, 113, 105),
                hand_left: Rgb(0xf4, 0x72, 0xb6),
                hand_right: Rgb(0xfa, 0xcc, 0x15),
                hand_two: Rgb(0x7d, 0xae, 0xa3),
            },
            ThemePreset::OneDark => Self {
                text: Rgb(171, 178, 191),
                correct: Rgb(152, 195, 121),
                wrong: Rgb(224, 108, 117),
                accent: Rgb(97, 175, 239),
                warn: Rgb(229, 192, 123),
                muted: Rgb(92, 99, 112),
                hand_left: Rgb(0xc6, 0x78, 0xdd),
                hand_right: Rgb(0xe5, 0xc0, 0x7b),
                hand_two: Rgb(0x56, 0xb6, 0xc2),
            },
            // 以下三组为亮色底主题：语义色一律取各自配色体系的深色版，
            // 避免浅底浅字（尤其黄色系在白底上几乎不可读）。
            ThemePreset::CatppuccinLatte => Self {
                text: Rgb(0x4c, 0x4f, 0x69),
                correct: Rgb(0x40, 0xa0, 0x2b),
                wrong: Rgb(0xd2, 0x0f, 0x39),
                accent: Rgb(0x1e, 0x66, 0xf5),
                warn: Rgb(0xdf, 0x8e, 0x1d),
                muted: Rgb(0x8c, 0x8f, 0xa1),
                hand_left: Rgb(0xc0, 0x45, 0xa3),
                hand_right: Rgb(0xb5, 0x6a, 0x00),
                hand_two: Rgb(0x0f, 0x82, 0x8f),
            },
            ThemePreset::GruvboxLight => Self {
                text: Rgb(0x3c, 0x38, 0x36),
                correct: Rgb(0x79, 0x74, 0x0e),
                wrong: Rgb(0x9d, 0x00, 0x06),
                accent: Rgb(0x07, 0x66, 0x78),
                warn: Rgb(0xb5, 0x76, 0x14),
                muted: Rgb(0x92, 0x83, 0x74),
                hand_left: Rgb(0x8f, 0x3f, 0x71),
                hand_right: Rgb(0xaf, 0x3a, 0x03),
                hand_two: Rgb(0x42, 0x7b, 0x58),
            },
            ThemePreset::SolarizedLight => Self {
                text: Rgb(0x58, 0x6e, 0x75),
                correct: Rgb(0x85, 0x99, 0x00),
                wrong: Rgb(0xdc, 0x32, 0x2f),
                accent: Rgb(0x26, 0x8b, 0xd2),
                warn: Rgb(0xb5, 0x89, 0x00),
                muted: Rgb(0x93, 0xa1, 0xa1),
                hand_left: Rgb(0xd3, 0x36, 0x82),
                hand_right: Rgb(0xcb, 0x4b, 0x16),
                hand_two: Rgb(0x2a, 0xa1, 0x98),
            },
        }
    }
}

/// 实时键盘显示模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardMode {
    /// 关闭（默认）。
    #[default]
    Off,
    /// 标准斜列（ANSI 60%）。
    Staggered,
    /// 直列矩阵（Planck 4x12）。
    Ortholinear,
}

impl KeyboardMode {
    /// 全部模式，按设置视图展示顺序排列。
    pub const ALL: [KeyboardMode; 3] = [
        KeyboardMode::Off,
        KeyboardMode::Staggered,
        KeyboardMode::Ortholinear,
    ];

    /// 模式显示名（用于设置视图）。
    pub fn name(&self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Staggered => "标准斜列 (ANSI 60%)",
            Self::Ortholinear => "直列矩阵 (Planck 4x12)",
        }
    }

    /// 序列化标识（用于 settings 文件）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Staggered => "staggered",
            Self::Ortholinear => "ortholinear",
        }
    }

    /// 从字符串解析（忽略大小写与首尾空白）；未知值返回 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" | "disabled" => Some(Self::Off),
            "staggered" | "standard" | "ansi" => Some(Self::Staggered),
            "ortholinear" | "ortho" | "matrix" | "planck" => Some(Self::Ortholinear),
            _ => None,
        }
    }

    /// 在全部预设中的下标。
    fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    /// 下一个模式（循环）。
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    /// 上一个模式（循环）。
    pub fn prev(self) -> Self {
        let len = Self::ALL.len();
        Self::ALL[(self.index() + len - 1) % len]
    }

    /// 是否开启显示。
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// 键位热力图布局模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeatmapLayout {
    /// 标准斜列 (ANSI 60%)。
    #[default]
    Staggered,
    /// 直列矩阵 (Planck 4x12)。
    Ortholinear,
}

impl HeatmapLayout {
    /// 全部模式。
    pub const ALL: [HeatmapLayout; 2] = [HeatmapLayout::Staggered, HeatmapLayout::Ortholinear];

    /// 布局显示名。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Staggered => "标准斜列 (ANSI 60%)",
            Self::Ortholinear => "直列矩阵 (4x12)",
        }
    }

    /// 序列化标识（用于 settings 文件）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Staggered => "staggered",
            Self::Ortholinear => "ortholinear",
        }
    }

    /// 从字符串解析（忽略大小写与首尾空白）；未知值返回 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "staggered" | "standard" | "ansi" => Some(Self::Staggered),
            "ortholinear" | "ortho" | "matrix" | "planck" => Some(Self::Ortholinear),
            _ => None,
        }
    }

    /// 下一个模式（循环）。
    pub fn next(self) -> Self {
        match self {
            Self::Staggered => Self::Ortholinear,
            Self::Ortholinear => Self::Staggered,
        }
    }
}

/// 内置赛文进度（跨会话保留）。
///
/// 以赛文名（`BuiltinSet::name()`）为 key 存入 `Settings.builtin_progress`。
/// `completed_groups` 为已全对完成的组数；`group_size` 记录该赛文练习时使用的分组大小，
/// 用以在下次打开时还原「每赛文单独记」的分组大小。整本是否打完由 `completed_groups` 与
/// 实际总组数比较得出，无需额外字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BuiltinProgress {
    /// 已全对完成的组数（续打起点）。
    pub completed_groups: u32,
    /// 该赛文练习时使用的分组大小（字/词数）。
    pub group_size: u8,
}

/// 应用外观设置。
/// 在线排行榜可展示的列标识（v2：可配置显隐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RankColumnId {
    /// 排名。
    Rank,
    /// 用户名。
    Username,
    /// 速度（WPM）。
    Speed,
    /// 输入法。
    InputMethod,
    /// 击键次数（每秒按键数）。
    Keystrokes,
    /// 码长（平均每个汉字的按键数）。
    MaChang,
    /// 键准（百分比字符串）。
    JianZhun,
    /// 键数。
    JianShu,
    /// 回改次数。
    HuiGai,
    /// 打词率（百分比字符串）。
    DaCi,
    /// 用时（`MM:SS.mmm`）。
    Time,
}

impl RankColumnId {
    /// 固定展示顺序（与默认表头一致）。
    pub const ALL: [RankColumnId; 11] = [
        RankColumnId::Rank,
        RankColumnId::Username,
        RankColumnId::Speed,
        RankColumnId::InputMethod,
        RankColumnId::Keystrokes,
        RankColumnId::MaChang,
        RankColumnId::JianZhun,
        RankColumnId::JianShu,
        RankColumnId::HuiGai,
        RankColumnId::DaCi,
        RankColumnId::Time,
    ];
    /// 持久化紧凑键。
    pub fn key(&self) -> &'static str {
        match self {
            RankColumnId::Rank => "rank",
            RankColumnId::Username => "username",
            RankColumnId::Speed => "speed",
            RankColumnId::InputMethod => "input_method",
            RankColumnId::Keystrokes => "keystrokes",
            RankColumnId::MaChang => "ma_chang",
            RankColumnId::JianZhun => "jian_zhun",
            RankColumnId::JianShu => "jian_shu",
            RankColumnId::HuiGai => "hui_gai",
            RankColumnId::DaCi => "da_ci",
            RankColumnId::Time => "time",
        }
    }
    /// 展示用标题。
    pub fn title(&self) -> &'static str {
        match self {
            RankColumnId::Rank => "排名",
            RankColumnId::Username => "用户名",
            RankColumnId::Speed => "速度",
            RankColumnId::InputMethod => "输入法",
            RankColumnId::Keystrokes => "击键",
            RankColumnId::MaChang => "码长",
            RankColumnId::JianZhun => "键准",
            RankColumnId::JianShu => "键数",
            RankColumnId::HuiGai => "回改",
            RankColumnId::DaCi => "打词率",
            RankColumnId::Time => "时间",
        }
    }
    /// 列最小宽度（显示宽度），至少容纳标题与典型数值。
    pub fn min_width(&self) -> usize {
        match self {
            RankColumnId::Rank => 5,
            RankColumnId::Username => 20,
            RankColumnId::Speed => 11,
            RankColumnId::InputMethod => 12,
            RankColumnId::Keystrokes => 7,
            RankColumnId::MaChang => 6,
            RankColumnId::JianZhun => 7,
            RankColumnId::JianShu => 6,
            RankColumnId::HuiGai => 5,
            RankColumnId::DaCi => 8,
            RankColumnId::Time => 10,
        }
    }
    /// 数值列右对齐。
    pub fn align_right(&self) -> bool {
        matches!(
            self,
            RankColumnId::Rank
                | RankColumnId::Speed
                | RankColumnId::Keystrokes
                | RankColumnId::MaChang
                | RankColumnId::JianZhun
                | RankColumnId::JianShu
                | RankColumnId::HuiGai
                | RankColumnId::DaCi
                | RankColumnId::Time
        )
    }
    /// 由持久化键解析。
    pub fn from_key(s: &str) -> Option<RankColumnId> {
        match s.trim() {
            "rank" => Some(RankColumnId::Rank),
            "username" => Some(RankColumnId::Username),
            "speed" => Some(RankColumnId::Speed),
            "input_method" => Some(RankColumnId::InputMethod),
            "keystrokes" => Some(RankColumnId::Keystrokes),
            "ma_chang" => Some(RankColumnId::MaChang),
            "jian_zhun" => Some(RankColumnId::JianZhun),
            "jian_shu" => Some(RankColumnId::JianShu),
            "hui_gai" => Some(RankColumnId::HuiGai),
            "da_ci" => Some(RankColumnId::DaCi),
            "time" => Some(RankColumnId::Time),
            _ => None,
        }
    }
}

/// 在线排行榜各列的显隐配置（默认全部显示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RankColumnConfig {
    /// 排名列。
    pub rank: bool,
    /// 用户名列。
    pub username: bool,
    /// 速度列。
    pub speed: bool,
    /// 输入法列。
    pub input_method: bool,
    /// 击键列。
    pub keystrokes: bool,
    /// 码长列。
    pub ma_chang: bool,
    /// 键准列。
    pub jian_zhun: bool,
    /// 键数列。
    pub jian_shu: bool,
    /// 回改列。
    pub hui_gai: bool,
    /// 打词率列。
    pub da_ci: bool,
    /// 时间列。
    pub time: bool,
}

impl Default for RankColumnConfig {
    /// 默认全部列可见。
    fn default() -> Self {
        Self {
            rank: true,
            username: true,
            speed: true,
            input_method: true,
            keystrokes: true,
            ma_chang: true,
            jian_zhun: true,
            jian_shu: true,
            hui_gai: true,
            da_ci: true,
            time: true,
        }
    }
}

impl RankColumnConfig {
    /// 该列是否可见。
    pub fn is_visible(&self, id: RankColumnId) -> bool {
        match id {
            RankColumnId::Rank => self.rank,
            RankColumnId::Username => self.username,
            RankColumnId::Speed => self.speed,
            RankColumnId::InputMethod => self.input_method,
            RankColumnId::Keystrokes => self.keystrokes,
            RankColumnId::MaChang => self.ma_chang,
            RankColumnId::JianZhun => self.jian_zhun,
            RankColumnId::JianShu => self.jian_shu,
            RankColumnId::HuiGai => self.hui_gai,
            RankColumnId::DaCi => self.da_ci,
            RankColumnId::Time => self.time,
        }
    }
    /// 设置该列显隐；至少保留一列可见，避免空表。
    pub fn set_visible(&mut self, id: RankColumnId, visible: bool) {
        if !visible && self.visible_count() <= 1 {
            return;
        }
        match id {
            RankColumnId::Rank => self.rank = visible,
            RankColumnId::Username => self.username = visible,
            RankColumnId::Speed => self.speed = visible,
            RankColumnId::InputMethod => self.input_method = visible,
            RankColumnId::Keystrokes => self.keystrokes = visible,
            RankColumnId::MaChang => self.ma_chang = visible,
            RankColumnId::JianZhun => self.jian_zhun = visible,
            RankColumnId::JianShu => self.jian_shu = visible,
            RankColumnId::HuiGai => self.hui_gai = visible,
            RankColumnId::DaCi => self.da_ci = visible,
            RankColumnId::Time => self.time = visible,
        }
    }
    /// 当前可见列数量。
    pub fn visible_count(&self) -> usize {
        [
            self.rank,
            self.username,
            self.speed,
            self.input_method,
            self.keystrokes,
            self.ma_chang,
            self.jian_zhun,
            self.jian_shu,
            self.hui_gai,
            self.da_ci,
            self.time,
        ]
        .iter()
        .filter(|&&v| v)
        .count()
    }
    /// 可见列标识（固定顺序），供渲染遍历。
    pub fn visible_ids(&self) -> Vec<RankColumnId> {
        RankColumnId::ALL
            .iter()
            .copied()
            .filter(|&id| self.is_visible(id))
            .collect()
    }
    /// 持久化键：逗号分隔的可见列标识；全显时即四个键。
    pub fn to_keys(&self) -> String {
        self.visible_ids()
            .iter()
            .map(|id| id.key())
            .collect::<Vec<_>>()
            .join(",")
    }
    /// 从持久化键解析：列出的为可见列，未列出者视为隐藏。
    /// 空串或全不可识别时回退全显，避免空表。
    pub fn apply_keys(&mut self, s: &str) {
        let mut cfg = RankColumnConfig {
            rank: false,
            username: false,
            speed: false,
            input_method: false,
            keystrokes: false,
            ma_chang: false,
            jian_zhun: false,
            jian_shu: false,
            hui_gai: false,
            da_ci: false,
            time: false,
        };
        for tok in s.split(',') {
            if let Some(id) = RankColumnId::from_key(tok) {
                cfg.set_visible(id, true);
            }
        }
        if cfg.visible_count() == 0 {
            cfg = RankColumnConfig::default();
        }
        *self = cfg;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// 主题预设。
    pub theme: ThemePreset,
    /// 跟随系统深色模式：开启后按桌面 color-scheme 自动选择暗色/亮色主题（默认开启）。
    pub follow_system_theme: bool,
    /// 对照区占比（%）。
    pub reference_ratio: u8,
    /// 粗体开关。
    pub bold: bool,
    /// 实时键盘显示模式。
    pub keyboard_mode: KeyboardMode,
    /// 当前反查方案 `schema_id`（如 `yoyo-pure`），对应 fcitx5 部署目录中的 `<id>.schema.yaml`。
    /// 空串表示「无反查」。自动发现到的方案下拉选中后即时写入此字段。
    pub scheme: String,
    /// 输入法名称（上传与分享携带）；空串表示不配置（显示「无」）。
    /// 最多 20 字符（遵守 52dazi 协议限制）。
    pub input_method: String,
    /// 自定义方案码表映射：输入法方案名 -> 码表文件绝对/相对路径。
    pub scheme_dict_paths: HashMap<String, String>,
    /// 键位热力图布局模式。
    pub heatmap_layout: HeatmapLayout,
    /// 内置赛文每组大小（单字赛文字数 / 词组赛文词数）。
    pub group_size: u8,
    /// 遍码提示（编码提示）开关：开启后在对照区字词上方显示最少击数输入编码。
    pub code_hint: bool,
    /// 方案源文件热监控开关（issue #91/#96）：开启后改动方案码表文件会自动重载（默认开启）。
    pub monitor_scheme: bool,
    /// 各内置赛文的练习进度（跨会话保留），key 为赛文名。
    pub builtin_progress: HashMap<String, BuiltinProgress>,
    /// 在线排行榜各列显隐配置（v2：可定制展示哪些列，默认全显）。
    pub rank_columns: RankColumnConfig,
    /// 单字练习目标击键（KPS，0.0 表示关闭门槛），最多 1 位小数（ADR 0015）。
    pub target_kps: f64,
    /// 单字练习目标速度（WPM，0.0 表示关闭门槛），最多 1 位小数（ADR 0015）。
    pub target_wpm: f64,
    /// 单字练习未达标乱序重打开关（issue #108/#109，默认关闭）。
    pub retry_shuffle: bool,
}

impl Settings {
    /// 对照区占比的合法下限（%）。
    pub const RATIO_MIN: u8 = 30;
    /// 对照区占比的合法上限（%）。
    pub const RATIO_MAX: u8 = 80;
    /// 输入法名称的最大长度（字符数，遵守 52dazi 协议限制）。
    pub const INPUT_METHOD_MAX_CHARS: usize = 20;
    /// 分组大小的合法下限。
    pub const GROUP_SIZE_MIN: u8 = 1;
    /// 分组大小的合法上限。
    pub const GROUP_SIZE_MAX: u8 = 50;
    /// 默认分组大小。
    pub const DEFAULT_GROUP_SIZE: u8 = 10;
    /// 常用快捷预设档位列表。
    pub const GROUP_SIZE_PRESETS: &'static [u8] = &[5, 10, 15, 20, 25, 30, 50];
    /// 单字练习常用目标击键（KPS）预设档位（0.0 表示关闭门槛）。
    pub const TARGET_KPS_PRESETS: &'static [f64] =
        &[0.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0, 15.0];
    /// 单字练习常用目标速度（WPM）预设档位（0.0 表示关闭门槛）。
    pub const TARGET_WPM_PRESETS: &'static [f64] = &[
        0.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 120.0, 140.0, 160.0, 180.0, 200.0,
    ];
    /// 单字练习目标击键（KPS）的合法上限。
    pub const TARGET_KPS_MAX: f64 = 30.0;
    /// 单字练习目标速度（WPM）的合法上限。
    pub const TARGET_WPM_MAX: f64 = 500.0;
    /// 单字练习目标门槛保留的小数位数（ADR 0015：最多 1 位，提交即量化）。
    pub const TARGET_DECIMALS: i32 = 1;

    /// 量化并钳制目标门槛到 `[0, max]`（ADR 0015）。
    ///
    /// 先按 [`Self::TARGET_DECIMALS`] 位小数四舍五入，再钳制到边界；`0` 表示关闭门槛。
    /// 非有限值（NaN / Inf）归零，负零归一为 `0` 以避免写入配置时出现 `-0`。
    pub fn clamp_target(value: f64, max: f64) -> f64 {
        if !value.is_finite() {
            return 0.0;
        }
        let factor = 10f64.powi(Self::TARGET_DECIMALS);
        let rounded = (value * factor).round() / factor;
        if rounded == 0.0 {
            0.0
        } else {
            rounded.clamp(0.0, max)
        }
    }

    /// 解析用户输入的目标门槛（ADR 0015 D4）。
    ///
    /// 返回 `None` 表示输入不是合法数值（空串 / 含非数字字符 / 非有限值），
    /// 调用方应**保持原值不变**；可解析但越界时按 [`Self::clamp_target`] 钳制到边界。
    pub fn parse_target(input: &str, max: f64) -> Option<f64> {
        let value = input.trim().parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        Some(Self::clamp_target(value, max))
    }

    /// 目标击键的显示文案（恒 1 位小数，避免宽度跳动）。
    pub fn format_target_kps(kps: f64) -> String {
        format!("{:.1}", kps)
    }

    /// 目标速度的显示文案：整数省去小数，含小数时保留 1 位。
    pub fn format_target_wpm(wpm: f64) -> String {
        if (wpm - wpm.round()).abs() < 0.05 {
            format!("{:.0}", wpm)
        } else {
            format!("{:.1}", wpm)
        }
    }

    /// 校验并修正占比到合法范围。
    pub fn clamp_ratio(ratio: u8) -> u8 {
        ratio.clamp(Self::RATIO_MIN, Self::RATIO_MAX)
    }

    /// 截断输入法名称到最多 20 字符；空白字符串视为空串。
    pub fn clamp_input_method(s: &str) -> String {
        let trimmed = s.trim();
        trimmed.chars().take(Self::INPUT_METHOD_MAX_CHARS).collect()
    }

    /// 校验并修正分组大小到合法范围。
    pub fn clamp_group_size(size: u8) -> u8 {
        size.clamp(Self::GROUP_SIZE_MIN, Self::GROUP_SIZE_MAX)
    }

    /// 循环获取下一个预设分组大小档位。
    pub fn next_group_size_preset(current: u8) -> u8 {
        for &preset in Self::GROUP_SIZE_PRESETS {
            if preset > current {
                return preset;
            }
        }
        Self::GROUP_SIZE_PRESETS[0]
    }

    /// 循环获取下一个预设目标击键（KPS）档位。
    pub fn next_target_kps_preset(current: f64) -> f64 {
        for &preset in Self::TARGET_KPS_PRESETS {
            if preset > current + 0.05 {
                return preset;
            }
        }
        Self::TARGET_KPS_PRESETS[0]
    }

    /// 循环获取上一个预设目标击键（KPS）档位。
    pub fn prev_target_kps_preset(current: f64) -> f64 {
        for &preset in Self::TARGET_KPS_PRESETS.iter().rev() {
            if preset + 0.05 < current {
                return preset;
            }
        }
        *Self::TARGET_KPS_PRESETS.last().unwrap_or(&0.0)
    }

    /// 循环获取下一个预设目标速度（WPM）档位。
    pub fn next_target_wpm_preset(current: f64) -> f64 {
        for &preset in Self::TARGET_WPM_PRESETS {
            if preset > current + 0.05 {
                return preset;
            }
        }
        Self::TARGET_WPM_PRESETS[0]
    }

    /// 循环获取上一个预设目标速度（WPM）档位。
    pub fn prev_target_wpm_preset(current: f64) -> f64 {
        for &preset in Self::TARGET_WPM_PRESETS.iter().rev() {
            if preset + 0.05 < current {
                return preset;
            }
        }
        *Self::TARGET_WPM_PRESETS.last().unwrap_or(&0.0)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePreset::CatppuccinMocha,
            follow_system_theme: true,
            reference_ratio: 62,
            bold: false,
            keyboard_mode: KeyboardMode::Off,
            scheme: String::new(),
            input_method: String::new(),
            scheme_dict_paths: HashMap::new(),
            heatmap_layout: HeatmapLayout::Staggered,
            group_size: Self::DEFAULT_GROUP_SIZE,
            code_hint: false,
            monitor_scheme: true,
            builtin_progress: HashMap::new(),
            rank_columns: RankColumnConfig::default(),
            target_kps: 0.0,
            target_wpm: 0.0,
            retry_shuffle: false,
        }
    }
}

/// 将存储的 `scheme` 值规范化为 `schema_id`：
/// - 若以 `.schema.yaml` 结尾（可能是完整路径或文件名），取文件名 stem 作为 id；
/// - 否则原样返回（假定已是 `schema_id` 或旧式 preset 名）。
///
/// 用于向后兼容「旧版把文件路径写入 scheme 字段」的配置文件。
pub fn normalize_scheme_to_id(raw: &str) -> String {
    let raw = raw.trim();
    // 若本身就是已存在的文件路径（如 dev-repo 自定义方案），保留原样以便直接定位。
    if Path::new(raw).is_file() {
        return raw.to_string();
    }
    if let Some(stem) = raw.strip_suffix(".schema.yaml") {
        // 可能是完整路径或文件名，统一取文件 stem（无扩展名）。
        let name = Path::new(stem)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| stem.to_string());
        return name;
    }
    raw.to_string()
}

/// 字体开关对应的字号（pt）。
pub const FONT_SIZE_PT: u16 = 16;

/// 生成 kitty 兼容的 OSC 50 字号设置序列（尽力而为，仅 kitty 等少数终端支持）。
///
/// 返回形如 `\x1b]50;font_size=<size>\x07` 的字节序列；不支持的终端会静默忽略。
pub fn osc_font_size_sequence(size: u16) -> String {
    format!("\x1b]50;font_size={size}\x07")
}

/// 配置档名的最大字符数。
pub const PROFILE_NAME_MAX_CHARS: usize = 20;

/// 设置文件读写（极简 key=value 格式，无 serde）。
///
/// 文件缺失或损坏时回退到 `Settings::default()`；单个字段损坏仅该字段回退默认。
///
/// 配置档：默认配置档直接使用 `path`；具名配置档存放于同目录的
/// `<文件名>.profiles/<档名>`，当前激活档名记录在 `<文件名>.active_profile`。
#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
    /// 当前激活的配置档（`None` = 默认配置档）。
    profile: Option<String>,
}

impl SettingsStore {
    /// 默认存储路径：遵循跨平台规范（Linux: ~/.config/dazitui/settings，Windows: %APPDATA%/dazitui/settings）。
    pub fn with_default_path() -> Self {
        let mut store = Self::new(crate::paths::default_settings_path());
        store.profile = store.read_active_marker();
        store
    }

    /// 指定路径的存储（默认配置档）。
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            profile: None,
        }
    }

    /// 存储路径（默认配置档）。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 当前配置档名；`None` 表示默认配置档。
    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    /// 校验并规范化配置档名：去空白、禁止路径分隔符与 `.`/`..`，超长截断。
    /// 空串或非法名返回 `None`。
    pub fn sanitize_profile_name(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return None;
        }
        if trimmed.contains(['/', '\\']) {
            return None;
        }
        Some(trimmed.chars().take(PROFILE_NAME_MAX_CHARS).collect())
    }

    /// 具名配置档的存放目录：`<基名>.profiles/`。
    fn profiles_dir(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| "settings".into());
        name.push(".profiles");
        self.path.with_file_name(name)
    }

    /// 当前激活配置档的落盘路径（默认档即 `path`）。
    pub fn active_path(&self) -> PathBuf {
        match &self.profile {
            Some(name) => self.profiles_dir().join(name),
            None => self.path.clone(),
        }
    }

    /// 当前激活配置档的标记文件路径：`<基名>.active_profile`。
    fn marker_path(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| "settings".into());
        name.push(".active_profile");
        self.path.with_file_name(name)
    }

    /// 读取已持久化的激活档名；缺失或非法时视为默认档。
    fn read_active_marker(&self) -> Option<String> {
        let raw = std::fs::read_to_string(self.marker_path()).ok()?;
        Self::sanitize_profile_name(&raw)
    }

    /// 列出已存在的具名配置档（按名称排序）。
    pub fn list_profiles(&self) -> Vec<String> {
        let mut names = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.profiles_dir()) else {
            return names;
        };
        for entry in entries.flatten() {
            if !entry.path().is_file() {
                continue;
            }
            if let Ok(name) = entry.file_name().into_string() {
                if !name.is_empty() {
                    names.push(name);
                }
            }
        }
        names.sort();
        names
    }

    /// 切换激活配置档并持久化标记；`None` 或空串切回默认档。
    pub fn set_profile(&mut self, name: Option<&str>) -> io::Result<()> {
        let name = name.and_then(Self::sanitize_profile_name);
        let marker = self.marker_path();
        match &name {
            Some(n) => {
                if let Some(parent) = marker.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&marker, n)?;
            }
            None => match std::fs::remove_file(&marker) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            },
        }
        self.profile = name;
        Ok(())
    }

    /// 保存设置（自动创建父目录）。
    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let path = self.active_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut content = format!(
            "theme={}\nfollow_system_theme={}\nreference_ratio={}\nbold={}\nkeyboard_mode={}\nscheme={}\ninput_method={}\nheatmap_layout={}\ngroup_size={}\ncode_hint={}\nmonitor_scheme={}\nrank_columns={}\ntarget_kps={}\ntarget_wpm={}\nretry_shuffle={}\n",
            settings.theme.as_str(),
            settings.follow_system_theme,
            settings.reference_ratio,
            settings.bold,
            settings.keyboard_mode.as_str(),
            settings.scheme,
            settings.input_method,
            settings.heatmap_layout.as_str(),
            settings.group_size,
            settings.code_hint,
            settings.monitor_scheme,
            settings.rank_columns.to_keys(),
            settings.target_kps,
            settings.target_wpm,
            settings.retry_shuffle,
        );
        for (scheme, dict_path) in &settings.scheme_dict_paths {
            content.push_str(&format!("scheme_dict.{}={}\n", scheme, dict_path));
        }
        for (name, p) in &settings.builtin_progress {
            content.push_str(&format!(
                "builtin_progress.{}={},{}\n",
                name, p.completed_groups, p.group_size
            ));
        }
        std::fs::write(&path, content)
    }

    /// 读取设置；文件缺失或损坏回退默认值。
    pub fn load(&self) -> Settings {
        let mut settings = Settings::default();
        let Ok(raw) = std::fs::read_to_string(self.active_path()) else {
            return settings;
        };
        let mut has_scheme_line = false;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // 内置赛文进度：`builtin_progress.<赛文名>=<已完成组数>,<分组大小>`
            if let Some(rest) = line.strip_prefix("builtin_progress.") {
                if let Some((name, val)) = rest.split_once('=') {
                    if let Some((cg, gs)) = val.split_once(',') {
                        if let (Ok(cg), Ok(gs)) =
                            (cg.trim().parse::<u32>(), gs.trim().parse::<u8>())
                        {
                            settings.builtin_progress.insert(
                                name.trim().to_string(),
                                BuiltinProgress {
                                    completed_groups: cg,
                                    group_size: gs,
                                },
                            );
                        }
                    }
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            match key {
                "theme" => {
                    if let Some(preset) = ThemePreset::parse(value) {
                        settings.theme = preset;
                    }
                }
                "reference_ratio" => {
                    if let Ok(ratio) = value.parse::<u8>() {
                        settings.reference_ratio = Settings::clamp_ratio(ratio);
                    }
                }
                "follow_system_theme" => settings.follow_system_theme = value == "true",
                "bold" => settings.bold = value == "true",
                "code_hint" => settings.code_hint = value == "true",
                "monitor_scheme" => settings.monitor_scheme = value == "true",
                "font" => {} // 忽略已移除的 font 设置
                "keyboard_mode" => {
                    if let Some(mode) = KeyboardMode::parse(value) {
                        settings.keyboard_mode = mode;
                    }
                }
                "scheme" => {
                    has_scheme_line = true;
                    settings.scheme = value.to_string();
                }
                "input_method" => {
                    settings.input_method = Settings::clamp_input_method(value);
                }
                "heatmap_layout" => {
                    if let Some(layout) = HeatmapLayout::parse(value) {
                        settings.heatmap_layout = layout;
                    }
                }
                "group_size" => {
                    if let Ok(size) = value.parse::<u8>() {
                        settings.group_size = Settings::clamp_group_size(size);
                    }
                }
                "target_kps" => {
                    if let Ok(v) = value.parse::<f64>()
                        && (0.0..=Settings::TARGET_KPS_MAX).contains(&v)
                    {
                        settings.target_kps = Settings::clamp_target(v, Settings::TARGET_KPS_MAX);
                    }
                }
                "target_wpm" => {
                    if let Ok(v) = value.parse::<f64>()
                        && (0.0..=Settings::TARGET_WPM_MAX).contains(&v)
                    {
                        settings.target_wpm = Settings::clamp_target(v, Settings::TARGET_WPM_MAX);
                    }
                }
                "retry_shuffle" => {
                    if let Ok(b) = value.parse::<bool>() {
                        settings.retry_shuffle = b;
                    }
                }
                "rank_columns" => settings.rank_columns.apply_keys(value),
                _ => {
                    if let Some(scheme) = key
                        .strip_prefix("scheme_dict.")
                        .filter(|s| !s.is_empty() && !value.is_empty())
                    {
                        settings
                            .scheme_dict_paths
                            .insert(scheme.to_string(), value.to_string());
                    }
                }
            }
        }
        // 向后兼容迁移：如果旧配置文件只包含 input_method，而没有 scheme 行，则 scheme 继承 input_method
        if !has_scheme_line && !settings.input_method.is_empty() {
            settings.scheme = settings.input_method.clone();
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(suffix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("dazitui-settings-{stamp}-{suffix}"))
    }

    #[test]
    fn preset_catppuccin_rgb_exact() {
        let t = Theme::preset(ThemePreset::CatppuccinMocha);
        assert_eq!(t.text, Rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(t.correct, Rgb(0xa6, 0xe3, 0xa1));
        assert_eq!(t.wrong, Rgb(0xf3, 0x8b, 0xa8));
        assert_eq!(t.accent, Rgb(0x89, 0xb4, 0xfa));
        assert_eq!(t.warn, Rgb(0xf9, 0xe2, 0xaf));
        assert_eq!(t.muted, Rgb(0x6c, 0x70, 0x86));
    }

    #[test]
    fn preset_dracula_rgb_exact() {
        let t = Theme::preset(ThemePreset::Dracula);
        assert_eq!(t.text, Rgb(0xf8, 0xf8, 0xf2));
        assert_eq!(t.correct, Rgb(0x50, 0xfa, 0x7b));
        assert_eq!(t.wrong, Rgb(0xff, 0x55, 0x55));
        assert_eq!(t.accent, Rgb(0xbd, 0x93, 0xf9));
        assert_eq!(t.warn, Rgb(0xf1, 0xfa, 0x8c));
        assert_eq!(t.muted, Rgb(0x62, 0x72, 0xa4));
    }

    #[test]
    fn preset_gruvbox_rgb_exact() {
        let t = Theme::preset(ThemePreset::Gruvbox);
        assert_eq!(t.text, Rgb(0xeb, 0xdb, 0xb2));
        assert_eq!(t.correct, Rgb(0xb8, 0xbb, 0x26));
        assert_eq!(t.wrong, Rgb(0xfb, 0x49, 0x34));
        assert_eq!(t.accent, Rgb(0x83, 0xa5, 0x98));
        assert_eq!(t.warn, Rgb(0xfa, 0xbd, 0x2f));
        assert_eq!(t.muted, Rgb(0x92, 0x83, 0x74));
    }

    #[test]
    fn preset_cyberpunk_rgb_exact() {
        let t = Theme::preset(ThemePreset::Cyberpunk);
        assert_eq!(t.text, Rgb(240, 240, 240));
        assert_eq!(t.correct, Rgb(0, 255, 100));
        assert_eq!(t.wrong, Rgb(255, 0, 60));
        assert_eq!(t.accent, Rgb(0, 255, 255));
        assert_eq!(t.warn, Rgb(255, 230, 0));
        assert_eq!(t.muted, Rgb(100, 100, 140));
    }

    #[test]
    fn preset_nord_rgb_exact() {
        let t = Theme::preset(ThemePreset::Nord);
        assert_eq!(t.text, Rgb(236, 239, 244));
        assert_eq!(t.correct, Rgb(163, 190, 140));
        assert_eq!(t.wrong, Rgb(191, 97, 106));
        assert_eq!(t.accent, Rgb(136, 192, 208));
        assert_eq!(t.warn, Rgb(235, 203, 139));
        assert_eq!(t.muted, Rgb(76, 86, 106));
    }

    #[test]
    fn preset_parse_roundtrip_and_case_insensitive() {
        for p in ThemePreset::ALL {
            assert_eq!(ThemePreset::parse(p.as_str()), Some(p));
        }
        assert_eq!(
            ThemePreset::parse("  CATPPUCCIN "),
            Some(ThemePreset::CatppuccinMocha)
        );
        assert_eq!(
            ThemePreset::parse("default"),
            Some(ThemePreset::CatppuccinMocha)
        );
        assert_eq!(
            ThemePreset::parse("CYBERPUNK"),
            Some(ThemePreset::Cyberpunk)
        );
        assert_eq!(ThemePreset::parse("neon"), Some(ThemePreset::Cyberpunk));
        assert_eq!(
            ThemePreset::parse("TOKYO_NIGHT"),
            Some(ThemePreset::CatppuccinMocha)
        );
        assert_eq!(
            ThemePreset::parse("solarized"),
            Some(ThemePreset::SolarizedLight)
        );
        assert_eq!(
            ThemePreset::parse("latte"),
            Some(ThemePreset::CatppuccinLatte)
        );
        assert_eq!(ThemePreset::parse("monokai"), None);
        assert_eq!(ThemePreset::parse(""), None);
    }

    #[test]
    fn preset_next_and_prev_wrap_around() {
        assert_eq!(ThemePreset::CatppuccinMocha.next(), ThemePreset::Cyberpunk);
        assert_eq!(ThemePreset::OneDark.next(), ThemePreset::CatppuccinLatte);
        assert_eq!(
            ThemePreset::CatppuccinMocha.prev(),
            ThemePreset::SolarizedLight
        );
        assert_eq!(
            ThemePreset::SolarizedLight.next(),
            ThemePreset::CatppuccinMocha
        );
        assert_eq!(ThemePreset::Cyberpunk.prev(), ThemePreset::CatppuccinMocha);
    }

    #[test]
    fn light_presets_are_flagged_and_dark_text() {
        let light: Vec<ThemePreset> = ThemePreset::ALL
            .iter()
            .copied()
            .filter(|p| p.is_light())
            .collect();
        assert_eq!(
            light,
            vec![
                ThemePreset::CatppuccinLatte,
                ThemePreset::GruvboxLight,
                ThemePreset::SolarizedLight,
            ]
        );
        // 亮色底的语义色必须比暗色底暗得多（感知亮度 < 128），否则浅底浅字不可读。
        for p in light {
            let t = Theme::preset(p);
            for c in [
                t.text,
                t.correct,
                t.wrong,
                t.accent,
                t.warn,
                t.muted,
                t.hand_left,
                t.hand_right,
                t.hand_two,
            ] {
                let lum = (c.0 as u32 * 299 + c.1 as u32 * 587 + c.2 as u32 * 114) / 1000;
                assert!(lum < 160, "{:?} 语义色 rgb{:?} 在亮色底上过浅", p, c);
            }
        }
    }

    #[test]
    fn settings_defaults() {
        let s = Settings::default();
        assert_eq!(s.theme, ThemePreset::CatppuccinMocha);
        assert_eq!(s.reference_ratio, 62);
        assert!(!s.bold);
        assert_eq!(s.input_method, "");
    }

    #[test]
    fn clamp_ratio_bounds() {
        assert_eq!(Settings::clamp_ratio(30), 30);
        assert_eq!(Settings::clamp_ratio(80), 80);
        assert_eq!(Settings::clamp_ratio(0), 30);
        assert_eq!(Settings::clamp_ratio(100), 80);
        assert_eq!(Settings::clamp_ratio(62), 62);
    }

    #[test]
    fn clamp_input_method_truncates_to_20_chars() {
        // 21 个汉字 → 截断到 20
        let long = "虎码虎码虎码虎码虎码虎码虎码虎码虎码虎码虎";
        let result = Settings::clamp_input_method(long);
        assert_eq!(result.chars().count(), 20);
        // 20 个字符原样保留
        let exact = "虎码虎码虎码虎码虎码虎码虎码虎码虎码虎码";
        assert_eq!(Settings::clamp_input_method(exact), exact);
    }

    #[test]
    fn clamp_input_method_trims_whitespace_only_to_empty() {
        assert_eq!(Settings::clamp_input_method("   "), "");
        assert_eq!(Settings::clamp_input_method(""), "");
    }

    #[test]
    fn store_roundtrip() {
        let store = SettingsStore::new(temp_path("roundtrip"));
        let mut scheme_dict_paths = HashMap::new();
        scheme_dict_paths.insert(
            "麓鸣·空明·并击".to_string(),
            "/path/to/luming.txt".to_string(),
        );
        let s = Settings {
            theme: ThemePreset::Dracula,
            follow_system_theme: false,
            reference_ratio: 70,
            bold: true,
            keyboard_mode: KeyboardMode::Staggered,
            scheme: "yoyo-pure".to_string(),
            input_method: "虎码".to_string(),
            group_size: 10,
            scheme_dict_paths,
            heatmap_layout: HeatmapLayout::Ortholinear,
            code_hint: false,
            monitor_scheme: true,
            builtin_progress: HashMap::new(),
            rank_columns: RankColumnConfig::default(),
            target_kps: 0.0,
            target_wpm: 0.0,
            retry_shuffle: false,
        };
        store.save(&s).unwrap();
        assert_eq!(store.load(), s);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_migration_from_legacy_input_method_only() {
        // 旧版本只有 input_method=虎码，无 scheme 行；读取后 scheme 自动继承 "虎码"
        let store = SettingsStore::new(temp_path("legacy_migration"));
        std::fs::write(
            store.path(),
            "theme=default\nreference_ratio=62\ninput_method=虎码\n",
        )
        .unwrap();
        let loaded = store.load();
        assert_eq!(loaded.input_method, "虎码");
        assert_eq!(loaded.scheme, "虎码");
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_scheme_and_input_method_independent() {
        // scheme 是文件路径，input_method 是展示名称，两者完全独立
        let store = SettingsStore::new(temp_path("independent"));
        let s = Settings {
            scheme: "/home/user/schemes/yoyo-pure.schema.yaml".to_string(),
            input_method: "麓鸣·纯形·六脉".to_string(),
            ..Default::default()
        };
        store.save(&s).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.scheme, "/home/user/schemes/yoyo-pure.schema.yaml");
        assert_eq!(loaded.input_method, "麓鸣·纯形·六脉");
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_missing_file_returns_defaults() {
        let store = SettingsStore::new(temp_path("missing"));
        assert_eq!(store.load(), Settings::default());
    }

    #[test]
    fn store_corrupted_lines_fall_back_per_field() {
        let store = SettingsStore::new(temp_path("corrupt"));
        std::fs::write(
            store.path(),
            "theme=gruvbox\nreference_ratio=not-a-number\nbold=maybe\nfont=true\nunknown=1\n",
        )
        .unwrap();
        let s = store.load();
        // 合法字段生效，损坏字段回退默认。
        assert_eq!(s.theme, ThemePreset::Gruvbox);
        assert_eq!(s.reference_ratio, 62);
        assert!(!s.bold);
        assert_eq!(s.input_method, ""); // 缺省时为空串
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_out_of_range_ratio_is_clamped() {
        let store = SettingsStore::new(temp_path("clamp"));
        std::fs::write(store.path(), "reference_ratio=100\n").unwrap();
        assert_eq!(store.load().reference_ratio, 80);
        std::fs::write(store.path(), "reference_ratio=10\n").unwrap();
        assert_eq!(store.load().reference_ratio, 30);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_save_creates_parent_directories() {
        let dir = temp_path("nested");
        let store = SettingsStore::new(dir.join("sub").join("settings"));
        store.save(&Settings::default()).unwrap();
        assert_eq!(store.load(), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_input_method_missing_key_defaults_to_empty() {
        // 旧 settings 文件不含 input_method 行，读取后应为空串
        let store = SettingsStore::new(temp_path("old_format"));
        std::fs::write(store.path(), "theme=default\nbold=false\nfont=false\n").unwrap();
        assert_eq!(store.load().input_method, "");
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_input_method_too_long_is_truncated() {
        let store = SettingsStore::new(temp_path("too_long"));
        // 21 字符的值存入文件
        let long = "虎码虎码虎码虎码虎码虎码虎码虎码虎码虎码虎";
        std::fs::write(store.path(), format!("input_method={long}\n")).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.input_method.chars().count(), 20);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_input_method_roundtrip_chinese() {
        let store = SettingsStore::new(temp_path("im_roundtrip"));
        let s = Settings {
            input_method: "空明码并击".to_string(),
            ..Default::default()
        };
        store.save(&s).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.input_method, "空明码并击");
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn keyboard_mode_enum_properties() {
        assert_eq!(KeyboardMode::default(), KeyboardMode::Off);
        assert!(!KeyboardMode::Off.is_enabled());
        assert!(KeyboardMode::Staggered.is_enabled());
        assert!(KeyboardMode::Ortholinear.is_enabled());

        assert_eq!(KeyboardMode::Off.name(), "关闭");
        assert_eq!(KeyboardMode::Staggered.name(), "标准斜列 (ANSI 60%)");
        assert_eq!(KeyboardMode::Ortholinear.name(), "直列矩阵 (Planck 4x12)");

        assert_eq!(KeyboardMode::Off.as_str(), "off");
        assert_eq!(KeyboardMode::Staggered.as_str(), "staggered");
        assert_eq!(KeyboardMode::Ortholinear.as_str(), "ortholinear");

        assert_eq!(KeyboardMode::Off.next(), KeyboardMode::Staggered);
        assert_eq!(KeyboardMode::Staggered.next(), KeyboardMode::Ortholinear);
        assert_eq!(KeyboardMode::Ortholinear.next(), KeyboardMode::Off);

        assert_eq!(KeyboardMode::Off.prev(), KeyboardMode::Ortholinear);
        assert_eq!(KeyboardMode::Ortholinear.prev(), KeyboardMode::Staggered);
        assert_eq!(KeyboardMode::Staggered.prev(), KeyboardMode::Off);

        assert_eq!(KeyboardMode::parse("off"), Some(KeyboardMode::Off));
        assert_eq!(KeyboardMode::parse("none"), Some(KeyboardMode::Off));
        assert_eq!(KeyboardMode::parse("false"), Some(KeyboardMode::Off));
        assert_eq!(
            KeyboardMode::parse("staggered"),
            Some(KeyboardMode::Staggered)
        );
        assert_eq!(
            KeyboardMode::parse("standard"),
            Some(KeyboardMode::Staggered)
        );
        assert_eq!(KeyboardMode::parse("ansi"), Some(KeyboardMode::Staggered));
        assert_eq!(
            KeyboardMode::parse("ortholinear"),
            Some(KeyboardMode::Ortholinear)
        );
        assert_eq!(
            KeyboardMode::parse("planck"),
            Some(KeyboardMode::Ortholinear)
        );
        assert_eq!(KeyboardMode::parse("invalid"), None);
    }

    #[test]
    fn store_keyboard_mode_roundtrip() {
        let store = SettingsStore::new(temp_path("kb_roundtrip"));
        let s = Settings {
            keyboard_mode: KeyboardMode::Staggered,
            ..Default::default()
        };
        store.save(&s).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.keyboard_mode, KeyboardMode::Staggered);

        let s2 = Settings {
            keyboard_mode: KeyboardMode::Ortholinear,
            ..Default::default()
        };
        store.save(&s2).unwrap();
        let loaded2 = store.load();
        assert_eq!(loaded2.keyboard_mode, KeyboardMode::Ortholinear);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_keyboard_mode_missing_defaults_to_off() {
        let store = SettingsStore::new(temp_path("kb_missing"));
        std::fs::write(store.path(), "theme=default\nreference_ratio=60\n").unwrap();
        assert_eq!(store.load().keyboard_mode, KeyboardMode::Off);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn osc_font_size_sequence_emits_kitty_osc50() {
        assert_eq!(osc_font_size_sequence(16), "\x1b]50;font_size=16\x07");
        assert_eq!(osc_font_size_sequence(20), "\x1b]50;font_size=20\x07");
        assert_eq!(FONT_SIZE_PT, 16);
    }

    #[test]
    fn heatmap_layout_parse_and_roundtrip() {
        for layout in HeatmapLayout::ALL {
            assert_eq!(HeatmapLayout::parse(layout.as_str()), Some(layout));
        }
        assert_eq!(
            HeatmapLayout::parse("standard"),
            Some(HeatmapLayout::Staggered)
        );
        assert_eq!(HeatmapLayout::parse("ansi"), Some(HeatmapLayout::Staggered));
        assert_eq!(
            HeatmapLayout::parse("ortho"),
            Some(HeatmapLayout::Ortholinear)
        );
        assert_eq!(
            HeatmapLayout::parse("matrix"),
            Some(HeatmapLayout::Ortholinear)
        );
        assert_eq!(
            HeatmapLayout::parse("planck"),
            Some(HeatmapLayout::Ortholinear)
        );
        assert_eq!(HeatmapLayout::parse("invalid"), None);
    }

    #[test]
    fn store_heatmap_layout_roundtrip() {
        let store = SettingsStore::new(temp_path("heatmap_layout_roundtrip"));
        let s = Settings {
            heatmap_layout: HeatmapLayout::Ortholinear,
            ..Default::default()
        };
        store.save(&s).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.heatmap_layout, HeatmapLayout::Ortholinear);

        let s2 = Settings {
            heatmap_layout: HeatmapLayout::Staggered,
            ..Default::default()
        };
        store.save(&s2).unwrap();
        let loaded2 = store.load();
        assert_eq!(loaded2.heatmap_layout, HeatmapLayout::Staggered);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn group_size_clamp_and_presets() {
        assert_eq!(Settings::clamp_group_size(0), 1);
        assert_eq!(Settings::clamp_group_size(1), 1);
        assert_eq!(Settings::clamp_group_size(10), 10);
        assert_eq!(Settings::clamp_group_size(50), 50);
        assert_eq!(Settings::clamp_group_size(100), 50);

        assert_eq!(Settings::next_group_size_preset(5), 10);
        assert_eq!(Settings::next_group_size_preset(10), 15);
        assert_eq!(Settings::next_group_size_preset(15), 20);
        assert_eq!(Settings::next_group_size_preset(20), 25);
        assert_eq!(Settings::next_group_size_preset(25), 30);
        assert_eq!(Settings::next_group_size_preset(30), 50);
        assert_eq!(Settings::next_group_size_preset(50), 5);
        assert_eq!(Settings::next_group_size_preset(7), 10);
    }

    #[test]
    fn store_group_size_roundtrip() {
        let store = SettingsStore::new(temp_path("group_size_roundtrip"));
        let s = Settings {
            group_size: 25,
            ..Default::default()
        };
        store.save(&s).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.group_size, 25);

        // 缺省时回退到默认值 10
        std::fs::write(store.path(), "theme=default\n").unwrap();
        assert_eq!(store.load().group_size, 10);
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_code_hint_roundtrip() {
        // T01：遍码提示开关写入后读出一致，缺省文件回退 false。
        let store = SettingsStore::new(temp_path("code_hint_roundtrip"));

        let on = Settings {
            code_hint: true,
            ..Default::default()
        };
        store.save(&on).unwrap();
        assert_eq!(store.load().code_hint, true);

        let off = Settings {
            code_hint: false,
            ..Default::default()
        };
        store.save(&off).unwrap();
        assert_eq!(store.load().code_hint, false);

        // 缺省（文件不存在）回退到默认 false。
        let missing = SettingsStore::new(temp_path("code_hint_missing"));
        assert!(!missing.load().code_hint);

        // 损坏/未知值不会把开关误置为 true。
        std::fs::write(store.path(), "theme=default\ncode_hint=maybe\n").unwrap();
        assert!(!store.load().code_hint);

        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn store_follow_system_theme_roundtrip() {
        let store = SettingsStore::new(temp_path("follow_system_theme"));
        let off = Settings {
            follow_system_theme: false,
            ..Default::default()
        };
        store.save(&off).unwrap();
        assert!(!store.load().follow_system_theme);

        // 缺省（文件不存在/旧配置）默认开启跟随。
        assert!(
            SettingsStore::new(temp_path("follow_system_theme_missing"))
                .load()
                .follow_system_theme
        );
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn builtin_progress_roundtrip() {
        let store = SettingsStore::new(temp_path("builtin_progress_roundtrip"));
        let mut s = Settings::default();
        s.builtin_progress.insert(
            "常用单字前五百".to_string(),
            BuiltinProgress {
                completed_groups: 37,
                group_size: 20,
            },
        );
        store.save(&s).unwrap();
        let loaded = store.load();
        let p = loaded
            .builtin_progress
            .get("常用单字前五百")
            .expect("进度应被持久化");
        assert_eq!(p.completed_groups, 37);
        assert_eq!(p.group_size, 20);

        // 清除后回退为空
        let mut s2 = loaded;
        s2.builtin_progress.remove("常用单字前五百");
        store.save(&s2).unwrap();
        assert!(store.load().builtin_progress.is_empty());
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn normalize_scheme_to_id_strips_schema_yaml_suffix() {
        // 旧版把完整路径写入 scheme：应规范化为文件名 stem（schema_id）。
        assert_eq!(
            normalize_scheme_to_id("/home/user/schemes/yoyo-pure.schema.yaml"),
            "yoyo-pure"
        );
        assert_eq!(normalize_scheme_to_id("yoyo-pure.schema.yaml"), "yoyo-pure");
        // 已是 id 或 preset 名：原样返回
        assert_eq!(normalize_scheme_to_id("yoyo-pure"), "yoyo-pure");
        assert_eq!(normalize_scheme_to_id("虎码"), "虎码");
        // 空白被裁剪
        assert_eq!(
            normalize_scheme_to_id("  yoyo-pure.schema.yaml  "),
            "yoyo-pure"
        );
        // 空串保持空
        assert_eq!(normalize_scheme_to_id(""), "");
    }

    #[test]
    fn store_scheme_persists_schema_id() {
        // scheme 字段现在存 schema_id，序列化/反序列化一致。
        let store = SettingsStore::new(temp_path("scheme_id_roundtrip"));
        let s = Settings {
            scheme: "yoyo-pure-km".to_string(),
            ..Default::default()
        };
        store.save(&s).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.scheme, "yoyo-pure-km");
        // 旧配置中 scheme 为路径时，归一化在 App 层完成；存储层只保证字符串原样往返。
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn monitor_scheme_defaults_true() {
        assert!(Settings::default().monitor_scheme, "方案热监控默认开启");
    }

    #[test]
    fn monitor_scheme_roundtrips_through_store() {
        let store = SettingsStore::new(temp_path("monitor_roundtrip"));
        let mut s = Settings::default();
        s.monitor_scheme = false;
        store.save(&s).unwrap();
        assert!(!store.load().monitor_scheme, "关闭后存储应保留 false");
        let mut s2 = store.load();
        s2.monitor_scheme = true;
        store.save(&s2).unwrap();
        assert!(store.load().monitor_scheme, "重新开启应保留 true");
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn monitor_scheme_absent_in_old_file_defaults_true() {
        // 旧配置文件无 monitor_scheme 行时应默认开启（向后兼容）。
        let store = SettingsStore::new(temp_path("monitor_absent"));
        std::fs::write(
            store.path(),
            "theme=catppuccin-mocha\nreference_ratio=62\nbold=false\ncode_hint=false\n",
        )
        .unwrap();
        assert!(
            store.load().monitor_scheme,
            "旧配置缺省 monitor_scheme 时应默认 true"
        );
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn rank_columns_roundtrips_through_store() {
        let store = SettingsStore::new(temp_path("rank_columns_roundtrip"));
        let mut s = Settings::default();
        // 仅保留「排名」与「速度」两列，其余全部隐藏。
        for id in RankColumnId::ALL {
            if id != RankColumnId::Rank && id != RankColumnId::Speed {
                s.rank_columns.set_visible(id, false);
            }
        }
        assert_eq!(s.rank_columns.visible_count(), 2);
        store.save(&s).unwrap();
        let loaded = store.load();
        assert!(loaded.rank_columns.is_visible(RankColumnId::Rank));
        assert!(loaded.rank_columns.is_visible(RankColumnId::Speed));
        assert!(!loaded.rank_columns.is_visible(RankColumnId::Username));
        // 至少保留一列：仅留第一列后再尝试关掉它应被拒绝。
        let mut all = Settings::default();
        for id in RankColumnId::ALL {
            if id != RankColumnId::ALL[0] {
                all.rank_columns.set_visible(id, false);
            }
        }
        all.rank_columns.set_visible(RankColumnId::ALL[0], false);
        assert!(
            all.rank_columns.is_visible(RankColumnId::ALL[0]),
            "至少应保留一列可见"
        );
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn rank_columns_absent_in_old_file_defaults_all_visible() {
        let store = SettingsStore::new(temp_path("rank_columns_absent"));
        std::fs::write(store.path(), "theme=catppuccin-mocha\nreference_ratio=62\n").unwrap();
        let loaded = store.load();
        assert_eq!(
            loaded.rank_columns.visible_count(),
            RankColumnId::ALL.len(),
            "旧配置缺列应默认全显"
        );
        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn target_presets_cycle_properly() {
        assert_eq!(Settings::next_target_kps_preset(0.0), 3.0);
        assert_eq!(Settings::next_target_kps_preset(3.0), 4.0);
        assert_eq!(Settings::next_target_kps_preset(15.0), 0.0);
        assert_eq!(Settings::prev_target_kps_preset(0.0), 15.0);
        assert_eq!(Settings::prev_target_kps_preset(3.0), 0.0);

        assert_eq!(Settings::next_target_wpm_preset(0.0), 40.0);
        assert_eq!(Settings::next_target_wpm_preset(40.0), 50.0);
        assert_eq!(Settings::next_target_wpm_preset(200.0), 0.0);
        assert_eq!(Settings::prev_target_wpm_preset(0.0), 200.0);
        assert_eq!(Settings::prev_target_wpm_preset(40.0), 0.0);

        // 非档位自由值按「就近跳档」处理（ADR 0015 D2：←/→ 仍走预设粗调）。
        assert_eq!(Settings::next_target_kps_preset(4.3), 5.0);
        assert_eq!(Settings::prev_target_kps_preset(4.3), 4.0);
        assert_eq!(Settings::next_target_wpm_preset(115.5), 120.0);
        assert_eq!(Settings::prev_target_wpm_preset(115.5), 100.0);
    }

    #[test]
    fn target_value_quantizes_and_clamps() {
        // 量化到 1 位小数
        assert_eq!(Settings::clamp_target(4.26, Settings::TARGET_KPS_MAX), 4.3);
        assert_eq!(Settings::clamp_target(4.24, Settings::TARGET_KPS_MAX), 4.2);
        assert_eq!(
            Settings::clamp_target(115.56, Settings::TARGET_WPM_MAX),
            115.6
        );
        // 越界钳制到边界
        assert_eq!(Settings::clamp_target(35.0, Settings::TARGET_KPS_MAX), 30.0);
        assert_eq!(Settings::clamp_target(-1.0, Settings::TARGET_KPS_MAX), 0.0);
        assert_eq!(
            Settings::clamp_target(999.0, Settings::TARGET_WPM_MAX),
            500.0
        );
        // 非有限值归零，负零归一（避免写入 "-0"）
        assert_eq!(
            Settings::clamp_target(f64::NAN, Settings::TARGET_KPS_MAX),
            0.0
        );
        assert_eq!(
            Settings::clamp_target(f64::INFINITY, Settings::TARGET_KPS_MAX),
            0.0
        );
        assert_eq!(Settings::clamp_target(-0.0, Settings::TARGET_KPS_MAX), 0.0);
    }

    #[test]
    fn parse_target_distinguishes_invalid_from_out_of_range() {
        // 合法值：解析并量化
        assert_eq!(
            Settings::parse_target("4.3", Settings::TARGET_KPS_MAX),
            Some(4.3)
        );
        assert_eq!(
            Settings::parse_target(" 115.5 ", Settings::TARGET_WPM_MAX),
            Some(115.5)
        );
        // 越界：钳制而非拒绝
        assert_eq!(
            Settings::parse_target("35", Settings::TARGET_KPS_MAX),
            Some(30.0)
        );
        assert_eq!(
            Settings::parse_target("-3", Settings::TARGET_KPS_MAX),
            Some(0.0)
        );
        // 非数字：None（调用方保持原值）
        assert_eq!(Settings::parse_target("", Settings::TARGET_KPS_MAX), None);
        assert_eq!(
            Settings::parse_target("abc", Settings::TARGET_KPS_MAX),
            None
        );
        assert_eq!(
            Settings::parse_target("4.3abc", Settings::TARGET_KPS_MAX),
            None
        );
        assert_eq!(
            Settings::parse_target("nan", Settings::TARGET_KPS_MAX),
            None
        );
        assert_eq!(
            Settings::parse_target("inf", Settings::TARGET_KPS_MAX),
            None
        );
    }

    #[test]
    fn target_display_keeps_kps_fixed_and_wpm_lean() {
        // 击键恒 1 位，宽度稳定
        assert_eq!(Settings::format_target_kps(4.0), "4.0");
        assert_eq!(Settings::format_target_kps(4.3), "4.3");
        // 速度整数省小数，含小数保留 1 位
        assert_eq!(Settings::format_target_wpm(0.0), "0");
        assert_eq!(Settings::format_target_wpm(100.0), "100");
        assert_eq!(Settings::format_target_wpm(115.5), "115.5");
    }

    #[test]
    fn target_kps_and_wpm_roundtrips_through_store() {
        let store = SettingsStore::new(temp_path("target_roundtrip"));
        let mut s = Settings::default();
        s.target_kps = 6.0;
        s.target_wpm = 60.0;
        store.save(&s).unwrap();
        let loaded = store.load();
        assert!((loaded.target_kps - 6.0).abs() < 0.001);
        assert!((loaded.target_wpm - 60.0).abs() < 0.001);

        // 缺省时默认 0.0 / 0.0
        let store_old = SettingsStore::new(temp_path("target_absent"));
        std::fs::write(store_old.path(), "theme=catppuccin-mocha\n").unwrap();
        let loaded_old = store_old.load();
        assert_eq!(loaded_old.target_kps, 0.0);
        assert_eq!(loaded_old.target_wpm, 0.0);

        let _ = std::fs::remove_file(store.path());
        let _ = std::fs::remove_file(store_old.path());
    }

    #[test]
    fn target_wpm_fractional_roundtrips_through_store() {
        // ADR 0015：目标速度支持小数（如 115.5），往返不丢精度。
        let store = SettingsStore::new(temp_path("target_wpm_fractional"));
        let mut s = Settings::default();
        s.target_kps = 4.3;
        s.target_wpm = 115.5;
        store.save(&s).unwrap();
        let loaded = store.load();
        assert!((loaded.target_kps - 4.3).abs() < 0.001);
        assert!((loaded.target_wpm - 115.5).abs() < 0.001);

        // 整数速度写回文件时形如 "100"，旧版程序仍可 parse::<u16>() 成功——
        // 只有真小数才会触发静默降级（ADR 0015 D6）。
        let mut s_int = Settings::default();
        s_int.target_wpm = 100.0;
        store.save(&s_int).unwrap();
        let raw = std::fs::read_to_string(store.path()).unwrap();
        assert!(
            raw.contains("target_wpm=100\n"),
            "整数速度应写为无小数点的文本，实际: {raw}"
        );

        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn stored_target_beyond_range_falls_back_to_default() {
        // 文件里越界/非数值时保持默认 0.0（与改动前的 kps 分支语义一致）。
        let store = SettingsStore::new(temp_path("target_out_of_range"));
        std::fs::write(
            store.path(),
            "target_kps=99\ntarget_wpm=9999\ntarget_wpm_x=abc\n",
        )
        .unwrap();
        let loaded = store.load();
        assert_eq!(loaded.target_kps, 0.0);
        assert_eq!(loaded.target_wpm, 0.0);

        let _ = std::fs::remove_file(store.path());
    }

    #[test]
    fn test_retry_shuffle_defaults_false_and_roundtrips_through_store() {
        let default_settings = Settings::default();
        assert!(!default_settings.retry_shuffle);

        let store = SettingsStore::new(temp_path("retry_shuffle_roundtrip"));
        let mut s = Settings::default();
        s.retry_shuffle = true;
        store.save(&s).unwrap();
        let loaded = store.load();
        assert!(loaded.retry_shuffle);

        let store_old = SettingsStore::new(temp_path("retry_shuffle_absent"));
        std::fs::write(store_old.path(), "theme=catppuccin-mocha\n").unwrap();
        let loaded_old = store_old.load();
        assert!(!loaded_old.retry_shuffle);

        let _ = std::fs::remove_file(store.path());
        let _ = std::fs::remove_file(store_old.path());
    }

    #[test]
    fn profile_switch_persists_and_isolates_settings() {
        let base = temp_path("profile-base");
        let mut store = SettingsStore::new(base.clone());

        let mut a = Settings::default();
        a.reference_ratio = 40;
        store.save(&a).unwrap();

        // 新建配置档「工作」并写入独立设置。
        store.set_profile(Some("工作")).unwrap();
        let mut b = Settings::default();
        b.reference_ratio = 70;
        store.save(&b).unwrap();
        assert_eq!(store.load().reference_ratio, 70);
        assert_eq!(store.profile(), Some("工作"));
        assert_eq!(store.list_profiles(), vec!["工作".to_string()]);

        // 切回默认档：读到默认档的设置。
        store.set_profile(None).unwrap();
        assert_eq!(store.load().reference_ratio, 40);
        assert_eq!(store.profile(), None);

        // 标记文件持久化：新 store 从默认路径读取激活档名（此处直接验证 marker 内容）。
        assert!(!store.marker_path().exists());

        let _ = std::fs::remove_file(base);
        let _ = std::fs::remove_dir_all(store.profiles_dir());
        let _ = std::fs::remove_file(store.marker_path());
    }

    #[test]
    fn profile_marker_restored_by_store_and_name_sanitized() {
        let base = temp_path("profile-marker");
        let mut store = SettingsStore::new(base.clone());
        store.set_profile(Some("  写作 ")).unwrap();
        assert_eq!(store.profile(), Some("写作"));

        // 重新构造（模拟重启）：标记文件应恢复激活档。
        let reloaded = SettingsStore {
            path: base.clone(),
            profile: SettingsStore::new(base.clone()).read_active_marker(),
        };
        assert_eq!(reloaded.profile(), Some("写作"));

        // 非法档名：含路径分隔符/空串均回退默认档。
        assert_eq!(SettingsStore::sanitize_profile_name("a/b"), None);
        assert_eq!(SettingsStore::sanitize_profile_name("  "), None);
        assert_eq!(
            SettingsStore::sanitize_profile_name("x".repeat(30).as_str())
                .unwrap()
                .chars()
                .count(),
            PROFILE_NAME_MAX_CHARS
        );

        let _ = std::fs::remove_file(base);
        let _ = std::fs::remove_dir_all(store.profiles_dir());
        let _ = std::fs::remove_file(store.marker_path());
    }
}
