//! 输入法码表与方案反查模块 (Scheme Reverse Mapping & Chording Decomposition)
//!
//! 支持从纯文本码表 (TSV / 空格分隔)、Rime .dict.yaml 文件与 Rime .schema.yaml 指法方案加载形码/并击方案，
//! 支持自动解析 chord_composer.algebra 规则（展开 __include 宏、__patch 补丁、左右手镜像与并击码元映射），
//! 将汉字编码精准逆向还原为物理按键列表（例如麓鸣并击、空明码并击、虎码、五笔、小鹤音形等）。

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

/// 反查索引中的一条记录：共享某编码的词条原文与其词库权重（权重越高越靠前）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexedEntry {
    word: String,
    weight: i64,
}

/// 方案反查与码表映射管理器。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchemeDict {
    /// 方案展示名称（如从 .schema.yaml 中的 schema.name 提取）
    name: Option<String>,
    /// 词/单字 -> 编码列表（可能有重码，保留首选编码）
    word_to_codes: HashMap<String, Vec<String>>,
    /// 编码 -> 共享该编码的词条（含权重），用于判定候选位次与重码（ADR 0013）。
    ///
    /// 仅定长形码方案（`four_auto_commit`）需要；其余方案跳过收集（大型并击词库可省下
    /// 约三分之一加载耗时与该表本身的内存）。
    code_index: HashMap<String, Vec<IndexedEntry>>,
    /// 是否收集 `code_index`。加载前依方案类型预先判定，避免为用不到的方案白建索引。
    collect_index: bool,
    /// 并击代数指法规则逆向引擎（若方案提供了 .schema.yaml 中的 chord_composer.algebra）
    chord_algebra: Option<ChordAlgebra>,
    /// 需要追加 `'` 提交符的编码集合（剥离手区前缀后的逻辑码）。
    /// 规则：某字词同时含「短码 c」与「长码 d」且 d 以 c 为严格前缀（如 文化 `vw`⊂`vwah`），
    /// 则短码 c 需键入 `'` 才能提交该候选，提示区据此补 `'`。
    prefix_commit_codes: HashSet<String>,
    /// 本次加载实际读入的文件路径闭包（均经 canonicalize）：`.schema.yaml` 自身、
    /// 主 `.dict.yaml`、以及经 `import_tables` 递归导入的所有 `.dict.yaml`。
    /// 供热监控器据此配置 watch 集合，无需重新扫目录。
    source_paths: Vec<PathBuf>,
    /// 是否为「纯并击」方案（如空明码）。
    ///
    /// 纯并击方案的特征：其 `chord_composer.algebra` 通过 `xform|^\S{3,}$||` 之类的规则
    /// 将长度 ≥ 3 的编码整体删除，约束所有可达编码均为单次并击（单码元）。在此类方案下，
    /// 每条命中编码对应 **1 击**，而非按字符逐个数（不像 yoyo-pure-km 那样每个逻辑码元计 1 击）。
    /// 该标记由 `load_from_file` 依据 algebra 规则自动判定，默认 false。
    pure_chord: bool,
    /// 是否为定长 4 码自动上屏形码方案（如万象虎、官虎等）。
    ///
    /// 此类方案下：
    /// - 4 码词/单字唯一定长自动上屏，记 4 击（无空格）；
    /// - 1、2、3 码简码独立上屏必须按空格，记 码长 + 1 击（展开追加 Space）；
    /// - 句中简词引导键 `/` 计入击数与按键序列；
    /// - 不追加双拼次选 `'` 提交符。
    four_auto_commit: bool,
    /// 是否为「变长整句」方案（如虎整句 tiger_sentence）。
    ///
    /// 与定长形码的区别（ADR 0014）：
    /// - 编码连续输入、由语言模型分词，字词之间不按上屏键；
    /// - 一码段（单字母码）只在「整段输入只有一码」时合法，故多字连续码中每字
    ///   必须取长度 >= 2 的码（否则解码走错切分，如「个人」拼 `jgj` 出「佝」）；
    /// - 末尾恒定计一次提交键（空格；非首选时为选重键 `;` / `'` / 数字）。
    sentence_mode: bool,
    /// 是否为「虎词整句」方案：词优先提示。
    ///
    /// 与虎整句默认的「击数最少」不同，该方案按使用习惯优先展示词码：
    /// 1) 有 1~3 码简词就用简词；2) 否则有整词码就用整词码；
    /// 3) 同类别内按候选位次（少选重）再按码长择优；4) 都没有才退回单字连续码。
    /// 由 `load_from_file` 依据 schema_id `tigress_lm` / 方案名含「虎词」自动判定。
    word_first_hint: bool,
    /// `speller/alphabet` 含 `;`：第 2 候选以 `;` 选重（虎整句、万象虎均如此）。
    select_semicolon: bool,
    /// `speller/alphabet` 含 `'`：第 3 候选以 `'` 选重（虎整句）。
    select_apostrophe: bool,
    /// 纯并击方案下可用于选重的最大候选位次。
    ///
    /// 并击方案的 `chord_composer.alphabet` 会占用部分数字键为码元（如空明码占用 7/8/9/0），
    /// 这些数字按下时会被并击采集器当作编码，无法用于选重；故可选重位次上限由「未被并击
    /// 字母表占用的最大数字」推导（0 表示未推导，按 9 处理）。
    max_select_rank: u8,
}

/// 规范路径：解析软链到真实文件，失败则回退原路径（与 watcher canonicalize 策略一致）。
fn canonicalize_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// 定长形码下一个候选编码的评估结果（ADR 0013）。
#[derive(Debug, Clone)]
struct CodeCandidate {
    /// 逻辑编码（不含上屏/选号标记）。
    code: String,
    /// 真实按键数：码长 + 上屏键（空格）或选号键。
    strokes: u32,
    /// 打完该码后目标词的候选位次：1 = 首选。
    rank: u8,
}

/// 单个词组单位的编码提示结果（供渲染层逐词对齐）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHint {
    /// 对应的词组单位原文（回显用，便于渲染层逐词对齐）。
    pub word: String,
    /// 最优输入编码（逻辑码元：拼音/形码字母/并击逻辑码元）；未登录留空串。
    pub code: String,
    /// 该编码的击数（并击记 1 击，即每个逻辑码元算 1）；未登录为 0。
    /// 定长形码下为「真实按键数」：含上屏键（空格）与选号键（ADR 0013 D5）。
    pub strokes: u32,
    /// 是否未登录（码表未收录，提示留空）。
    pub is_oov: bool,
    /// 打完该编码后目标词在候选中的位次：1 = 首选。>1 表示需按该数字键选号。
    ///
    /// 仅定长形码方案（`four_auto_commit`）下会被填充，其余方案恒为 1。
    pub rank: u8,
}

/// 空明码纯并击下某词条的最优整词候选（`build_hint_for_word_pure_chord` 的内部分解结果）。
struct PureWordCandidate {
    /// 展示码：非首选时已追加选重数字。
    disp_code: String,
    /// 基础并击数（不含选重键）。
    base_strokes: u32,
    /// 总击数（含非首选的选重键）。
    strokes: u32,
    /// 候选位次：1 = 首选。
    rank: u8,
    /// 词库原始码长度（同分时的稳定择优键）。
    raw_len: usize,
}

impl std::str::FromStr for SchemeDict {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::parse(s))
    }
}

impl SchemeDict {
    /// 获取方案显示名称。
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// 设置方案显示名称。
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = Some(name.into());
    }

    /// 从指定 .schema.yaml 文件中提取方案名称 (schema.name)。
    pub fn extract_schema_name(path: &Path) -> Option<String> {
        let content = std::fs::read_to_string(path).ok()?;
        let doc = parse_rime_yaml(&content);
        doc.get("schema/name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }

    /// 清理内部编码标记（如万象词典内部使用的非键盘宏字符 '￣'）。
    fn clean_raw_code(code: &str) -> std::borrow::Cow<'_, str> {
        if code.contains('\u{FFE3}') {
            std::borrow::Cow::Owned(code.replace('\u{FFE3}', ""))
        } else {
            std::borrow::Cow::Borrowed(code)
        }
    }

    /// 从字符串内容解析码表（支持纯文本与 Rime .dict.yaml 格式）。
    pub fn parse(content: &str) -> Self {
        Self::parse_with(content, true)
    }

    /// 同 `parse`，但可关闭编码反查索引的收集（`collect_index`）。
    fn parse_with(content: &str, collect_index: bool) -> Self {
        let mut dict = Self::default();
        dict.collect_index = collect_index;

        let columns = Self::extract_columns(content);
        if let Some(ref cols) = columns {
            if !cols.iter().any(|c| c == "code") {
                // 方案词典明确声明无编码列（如 columns: [text, weight]），纯词频表，无反查编码
                return dict;
            }
        }

        let (text_col, code_col) = if let Some(ref cols) = columns {
            let t_idx = cols.iter().position(|c| c == "text").unwrap_or(0);
            let c_idx = cols.iter().position(|c| c == "code");
            (Some(t_idx), c_idx)
        } else {
            (None, None)
        };

        // 权重列：显式声明时取 `weight` 的位置；未声明 columns 时按 Rime 默认 [text, code, weight]。
        // 权重用于判定「同一编码下谁排第一」（ADR 0013 D2），缺省记 0（等价于原始文件顺序）。
        let weight_col = match columns.as_ref() {
            Some(cols) => cols.iter().position(|c| c == "weight"),
            None => Some(2),
        };

        let has_initial_dashes = content
            .lines()
            .take(10)
            .any(|l| l.trim() == "---");
        let has_early_dots = content
            .lines()
            .take(100)
            .any(|l| l.trim() == "...");

        // 若无起始 `---` 但有 `...`，则从首行起即为头部
        let mut in_yaml_header = !has_initial_dashes && has_early_dots;

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            // 处理 Rime .dict.yaml 的 frontmatter: `---` ... `...`
            if trimmed == "---" {
                in_yaml_header = !in_yaml_header;
                continue;
            }
            if in_yaml_header {
                if trimmed == "..." {
                    in_yaml_header = false;
                }
                continue;
            }

            if let (Some(t_idx), Some(c_idx)) = (text_col, code_col) {
                let parts: Vec<&str> = trimmed.split('\t').collect();
                if parts.len() > t_idx && parts.len() > c_idx {
                    let word = parts[t_idx].trim();
                    let code = parts[c_idx].trim();
                    if !word.is_empty() && !code.is_empty() {
                        let w = Self::parse_weight(&parts, weight_col);
                        dict.add_entry_weighted(word, &Self::clean_raw_code(code), w);
                    }
                } else {
                    let space_parts: Vec<&str> = trimmed.split_whitespace().collect();
                    if space_parts.len() > t_idx && space_parts.len() > c_idx {
                        let word = space_parts[t_idx];
                        let code = space_parts[c_idx];
                        if !word.is_empty() && !code.is_empty() {
                            let w = Self::parse_weight(&space_parts, weight_col);
                            dict.add_entry_weighted(word, &Self::clean_raw_code(code), w);
                        }
                    }
                }
            } else {
                let parts: Vec<&str> = trimmed.split('\t').collect();
                if parts.len() >= 3 {
                    // Rime 默认列结构：[text, code, weight, stem]
                    let word = parts[0].trim();
                    let code = parts[1].trim();
                    if !word.is_empty() && !code.is_empty() {
                        let w = Self::parse_weight(&parts, weight_col);
                        dict.add_entry_weighted(word, &Self::clean_raw_code(code), w);
                    }
                } else if parts.len() == 2 {
                    let first = parts[0].trim();
                    let second = parts[1].trim();

                    let (word, code) = if is_likely_code(second) && !is_likely_code(first) {
                        (first, second)
                    } else if is_likely_code(first) && !is_likely_code(second) {
                        (second, first)
                    } else {
                        (first, second)
                    };

                    if !word.is_empty() && !code.is_empty() {
                        dict.add_entry(word, &Self::clean_raw_code(code));
                    }
                } else {
                    let space_parts: Vec<&str> = trimmed.split_whitespace().collect();
                    if space_parts.len() >= 3 {
                        let word = space_parts[0];
                        let code = space_parts[1];
                        if !word.is_empty() && !code.is_empty() {
                            let w = Self::parse_weight(&space_parts, weight_col);
                            dict.add_entry_weighted(word, &Self::clean_raw_code(code), w);
                        }
                    } else if space_parts.len() == 2 {
                        let first = space_parts[0];
                        let second = space_parts[1];
                        let (word, code) = if is_likely_code(second) && !is_likely_code(first) {
                            (first, second)
                        } else if is_likely_code(first) && !is_likely_code(second) {
                            (second, first)
                        } else {
                            (first, second)
                        };
                        if !word.is_empty() && !code.is_empty() {
                            dict.add_entry(word, &Self::clean_raw_code(code));
                        }
                    }
                }
            }
        }

        dict.rebuild_prefix_commit_codes();
        dict
    }

    /// 提取 Rime 词典 frontmatter（`---` … `---`/`...` 之间，或无起始 `---` 直接以 `...` 结尾的前置元数据）文本，
    /// 用于解析 `import_tables`、`columns` 等元信息。
    fn extract_dict_frontmatter(content: &str) -> String {
        let mut buf = String::new();
        let mut in_header = false;
        let mut opened = false;
        for line in content.lines() {
            let t = line.trim();
            if t == "---" {
                if !opened {
                    opened = true;
                    in_header = true;
                    continue;
                }
                break;
            }
            if in_header {
                if t == "..." {
                    break;
                }
                buf.push_str(line);
                buf.push('\n');
            }
        }
        if buf.is_empty() {
            // 兼容无起始 `---`、直接以 `...` 结尾的前置元信息（如 tigress_ci.dict.yaml）
            let has_dots = content.lines().take(100).any(|l| l.trim() == "...");
            if has_dots {
                for line in content.lines() {
                    let t = line.trim();
                    if t == "..." {
                        break;
                    }
                    buf.push_str(line);
                    buf.push('\n');
                }
            }
        }
        buf
    }

    /// 解析 Rime 词典的 `columns` 列表。
    fn extract_columns(content: &str) -> Option<Vec<String>> {
        let fm = Self::extract_dict_frontmatter(content);
        if fm.trim().is_empty() {
            return None;
        }
        let doc = parse_rime_yaml(&fm);
        if let Some(YamlValue::List(items)) = doc.get("columns") {
            let cols: Vec<String> = items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
            if !cols.is_empty() {
                return Some(cols);
            }
        }
        None
    }

    /// 解析 Rime 词典的 `import_tables` 列表，返回被导入词典的逻辑名（如 `yoyo_kf`）。
    fn extract_import_tables(content: &str) -> Vec<String> {
        let fm = Self::extract_dict_frontmatter(content);
        if fm.trim().is_empty() {
            return Vec::new();
        }
        let doc = parse_rime_yaml(&fm);
        let mut out = Vec::new();
        if let Some(YamlValue::List(items)) = doc.get("import_tables") {
            for it in items {
                if let Some(s) = it.as_str() {
                    out.push(s.to_string());
                }
            }
        }
        out
    }

    /// 递归加载词典及其 `import_tables` 引用的兄弟词典，合并词条。
    ///
    /// `visited` 用规范路径去重，避免循环导入导致无限递归。导入文件缺失时静默跳过
    /// （与 Rime 宽松语义一致），不影响主词典已收录的词条。
    fn load_dict_with_imports(
        path: &Path,
        visited: &mut HashSet<PathBuf>,
        collect_index: bool,
    ) -> io::Result<Self> {
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if visited.contains(&canon) {
            return Ok(Self::default());
        }
        visited.insert(canon.clone());

        let content = std::fs::read_to_string(path)?;
        let mut dict = Self::parse_with(&content, collect_index);
        dict.source_paths.push(canon);
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        for name in Self::extract_import_tables(&content) {
            let import_path = parent.join(format!("{name}.dict.yaml"));
            if import_path.exists() {
                if let Ok(child) = Self::load_dict_with_imports(&import_path, visited, collect_index)
                {
                    dict.merge(&child);
                }
            }
        }
        Ok(dict)
    }

    /// 将 `other` 的词条合并进自身：相同词的编码列表追加尚未存在的编码（去重）。
    fn merge(&mut self, other: &Self) {
        for (word, codes) in &other.word_to_codes {
            let entry = self.word_to_codes.entry(word.clone()).or_default();
            for c in codes {
                if !entry.contains(c) {
                    entry.push(c.clone());
                }
            }
        }
        // 反查索引随词条一并合并，保证跨词典的重码/首选判定完整。
        for (code, group) in &other.code_index {
            let target = self.code_index.entry(code.clone()).or_default();
            for e in group {
                match target.iter_mut().find(|x| x.word == e.word) {
                    Some(x) => {
                        if e.weight > x.weight {
                            x.weight = e.weight;
                        }
                    }
                    None => target.push(e.clone()),
                }
            }
        }
        for p in &other.source_paths {
            if !self.source_paths.contains(p) {
                self.source_paths.push(p.clone());
            }
        }
        self.rebuild_prefix_commit_codes();
    }

    /// 依据当前 `word_to_codes` 重建「需追加 `'` 提交符」的短码集合：
    /// 仅针对「无手区前缀」的纯双拼码；若同一字词同时含短码 c 与更长码 d（均为无前缀码）、
    /// 且 d 以 c 为严格前缀（如 文化 `vw`⊂`vwah`），则 c 需键入 `'` 提交候选（次选）。
    /// 单手简码（`_`/`+` 前缀）与双手并击全码分属不同输入方式，不补 `'`。
    fn rebuild_prefix_commit_codes(&mut self) {
        if self.four_auto_commit {
            self.prefix_commit_codes.clear();
            return;
        }
        let mut set = HashSet::new();
        for codes in self.word_to_codes.values() {
            let unprefixed: Vec<&str> = codes
                .iter()
                .filter(|c| !c.starts_with('_') && !c.starts_with('+') && !c.starts_with('-'))
                .map(|c| c.as_str())
                .collect();
            for &ci in &unprefixed {
                for &cj in &unprefixed {
                    if ci.len() < cj.len() && cj.starts_with(ci) {
                        set.insert(ci.to_string());
                    }
                }
            }
        }
        self.prefix_commit_codes = set;
    }

    /// 获取关联的并击代数指法规则引擎。
    pub fn chord_algebra(&self) -> Option<&ChordAlgebra> {
        self.chord_algebra.as_ref()
    }

    /// 是否为纯并击方案（空明码式）：每条命中编码对应一次并击（1 击）。
    ///
    /// 由 `load_from_file` 依据 `chord_composer.algebra` 中是否存在「删除长码」规则自动判定。
    pub fn is_pure_chord(&self) -> bool {
        self.pure_chord
    }

    /// 是否为定长 4 码自动上屏形码方案（如万象虎、官虎等）。
    pub fn is_four_auto_commit(&self) -> bool {
        self.four_auto_commit
    }

    /// 提示区对编码前导 `_` / `+` / `-` 的解读方式（见 [`HandPrefixStyle`]）。
    ///
    /// 判据为 `pure_chord`（纯并击方案），依据是两类方案对这三个字符做了**相反**的事：
    ///
    /// - 空明码类（`pure_chord`）：chord algebra 直接把它们当作码元产出，
    ///   如 `xform/(w-d-f-|j-k-o-)/_/`（`_` = 左手 wdf 或右手 jko 并击）、`xform/(90-)/_/`。
    ///   它们是必须打出的码元，提示区若剥掉，用户照码就会漏键。
    /// - yoyo-pure 类（非 `pure_chord`）：algebra 用 `xform|^(单手键序列)$|_$1|` 派生出手区前缀，
    ///   并在 `chord_composer.prompt_format` 里主动 `xform/[-=_+]//g` 抹掉——方案作者本就不把它
    ///   当按键展示，提示区应同样剥除。
    pub fn hand_prefix_style(&self) -> crate::code_hint::HandPrefixStyle {
        if self.pure_chord {
            crate::code_hint::HandPrefixStyle::Literal
        } else {
            crate::code_hint::HandPrefixStyle::Modifier
        }
    }

    /// 是否为变长整句方案（虎整句）：连续码输入、每字段长 >= 2、末尾恒定计一次提交键。
    pub fn is_sentence_mode(&self) -> bool {
        self.sentence_mode
    }

    /// 设置定长 4 码自动上屏标记。
    pub fn set_four_auto_commit(&mut self, val: bool) {
        self.four_auto_commit = val;
        if val {
            self.prefix_commit_codes.clear();
        }
    }

    /// 设置并击代数指法规则引擎。
    pub fn set_chord_algebra(&mut self, algebra: ChordAlgebra) {
        self.chord_algebra = Some(algebra);
    }

    /// 自动检测是否为 4 码自动上屏形码方案（万象虎、虎码、五笔等）。
    fn detect_four_auto_commit(
        schema_doc: Option<&YamlValue>,
        schema_name: Option<&str>,
        schema_stem: &str,
        has_chord_algebra: bool,
    ) -> bool {
        if has_chord_algebra {
            return false;
        }
        if let Some(doc) = schema_doc {
            let has_fac = doc.get("char_word/four_auto_commit").and_then(|v| v.as_str()) == Some("true")
                || doc.get("translator/four_auto_commit").and_then(|v| v.as_str()) == Some("true")
                || doc.get("four_auto_commit").and_then(|v| v.as_str()) == Some("true");
            if has_fac {
                return true;
            }
            let is_max_4 = doc.get("speller/max_code_length").and_then(|v| v.as_str()) == Some("4");
            if is_max_4 {
                return true;
            }
            let schema_id = doc.get("schema/schema_id").and_then(|v| v.as_str()).unwrap_or("");
            if schema_id == "tiger" || schema_id == "tigress" || schema_id.contains("wubi") {
                return true;
            }
        }
        let stem_lower = schema_stem.to_ascii_lowercase();
        if stem_lower == "tiger"
            || stem_lower == "tigress"
            || stem_lower.starts_with("tiger")
            || stem_lower.contains("wubi")
        {
            return true;
        }
        if let Some(name) = schema_name {
            if name.contains('虎') || name.contains("五笔") {
                return true;
            }
        }
        false
    }

    /// 判定是否为「变长整句」方案（ADR 0014）。
    ///
    /// 判据（命中任一即可）：`schema_id`/文件名含 `sentence`，或方案名含「整句」。
    /// 整句方案没有 `speller/max_code_length`，编码连续输入后由语言模型分词；
    /// 这类方案即使文件名以 `tiger` 开头（虎整句）也不应走定长形码分支。
    fn detect_sentence_mode(
        schema_doc: Option<&YamlValue>,
        schema_name: Option<&str>,
        schema_stem: &str,
    ) -> bool {
        if let Some(doc) = schema_doc {
            let schema_id = doc
                .get("schema/schema_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if schema_id.to_ascii_lowercase().contains("sentence") {
                return true;
            }
        }
        if schema_stem.to_ascii_lowercase().contains("sentence") {
            return true;
        }
        schema_name.is_some_and(|n| n.contains("整句"))
    }

    /// 判定是否为「虎词整句」方案：命中 `schema_id: tigress_lm` 或方案名含「虎词」。
    ///
    /// 该方案沿用整句的连续码模型，但词提改为「词优先」：简词 > 词语 > 少选重 > 单字。
    fn detect_word_first_hint(
        schema_doc: Option<&YamlValue>,
        schema_name: Option<&str>,
        schema_stem: &str,
    ) -> bool {
        if let Some(doc) = schema_doc {
            let schema_id = doc
                .get("schema/schema_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if schema_id == "tigress_lm" {
                return true;
            }
        }
        if schema_stem == "tigress_lm" {
            return true;
        }
        schema_name.is_some_and(|n| n.contains("虎词"))
    }

    /// 读取 `speller/alphabet`，判断 `;` 与 `'` 是否可作为选重键（ADR 0014 D2）。
    ///
    /// 虎整句 alphabet 为 `zyxwvutsrqponmlkjihgfedcba;';0123456789~` → 两者皆可；
    /// 定长形码（万象虎）的 `'` 是**一简字定字后缀**（`u'` 锁定「的」），不是选重键，
    /// 即便它出现在 alphabet 里也不能按第 3 候选处理——此时以 `key_binder` 的真实绑定为准；
    /// 取不到该配置时退化为数字选号。
    fn read_select_keys(doc: Option<&YamlValue>, four_auto_commit: bool) -> (bool, bool) {
        let Some(alphabet) = doc
            .and_then(|d| d.get("speller/alphabet"))
            .and_then(|v| v.as_str())
        else {
            return (false, false);
        };
        let apo = if four_auto_commit {
            Self::key_binder_selects(doc, &["apostrophe", "'"], "3")
        } else {
            alphabet.contains('\'')
        };
        (alphabet.contains(';'), apo)
    }

    /// `key_binder/bindings` 中是否存在把 `accept` 映射到指定候选数字的绑定。
    fn key_binder_selects(doc: Option<&YamlValue>, accepts: &[&str], send: &str) -> bool {
        let Some(YamlValue::List(bindings)) = doc.and_then(|d| d.get("key_binder/bindings")) else {
            return false;
        };
        bindings.iter().any(|b| {
            b.get("accept")
                .and_then(|v| v.as_str())
                .is_some_and(|a| accepts.contains(&a))
                && b.get("send").and_then(|v| v.as_str()) == Some(send)
        })
    }

    /// 纯并击方案下可用的最大选重位次：取未被 `chord_composer.alphabet` 占用的最大数字。
    ///
    /// 空明码等并击方案的字母表包含 `7`/`8`/`9`/`0`，这些数字会先被并击采集器当作编码，
    /// 无法用于选重；`1`–`6` 则可正常选重。无并击字母表时按 9 处理。
    fn read_max_select_rank(doc: Option<&YamlValue>) -> u8 {
        let Some(alphabet) = doc
            .and_then(|d| d.get("chord_composer/alphabet"))
            .and_then(|v| v.as_str())
        else {
            return 9;
        };
        ('2'..='9')
            .rev()
            .find(|c| !alphabet.contains(*c))
            .and_then(|c| c.to_digit(10))
            .map(|d| d as u8)
            .unwrap_or(1)
    }

    /// 从 .schema.yaml 文档中提取所有声明的词典名称，按优先级（`initial_quality` 降序）返回。
    fn extract_schema_dictionary_candidates(
        doc: Option<&YamlValue>,
        schema_stem: &str,
    ) -> Vec<String> {
        let mut candidates: Vec<(f64, usize, String)> = Vec::new();
        let mut order = 0;

        if let Some(YamlValue::Mapping(entries)) = doc {
            for (sec_name, sec_val) in entries {
                if sec_name == "reverse_lookup" {
                    continue;
                }
                if let YamlValue::Mapping(sub_entries) = sec_val {
                    let dict_opt = sub_entries
                        .iter()
                        .find(|(k, _)| k == "dictionary")
                        .and_then(|(_, v)| v.as_str());
                    if let Some(dict) = dict_opt {
                        let trimmed = dict.trim();
                        if !trimmed.is_empty() {
                            let quality = sub_entries
                                .iter()
                                .find(|(k, _)| k == "initial_quality")
                                .and_then(|(_, v)| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                                .unwrap_or(0.0);
                            let q = if sec_name == "translator" && quality == 0.0 {
                                0.1
                            } else {
                                quality
                            };
                            candidates.push((q, order, trimmed.to_string()));
                            order += 1;
                        }
                    }
                }
            }
        }

        if let Some(doc) = doc {
            if let Some(td) = doc
                .get("translator/dictionary")
                .or_else(|| doc.get("__patch/translator/dictionary"))
                .and_then(|v| v.as_str())
            {
                let trimmed = td.trim();
                if !trimmed.is_empty() && !candidates.iter().any(|(_, _, d)| d == trimmed) {
                    candidates.push((0.1, order, trimmed.to_string()));
                }
            }
        }

        candidates.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });

        let mut out = Vec::new();
        for (_, _, d) in candidates {
            if !out.contains(&d) {
                out.push(d);
            }
        }
        if !out.iter().any(|d| d == schema_stem) {
            out.push(schema_stem.to_string());
        }
        out
    }

    /// 从文件加载码表与指法方案。
    ///
    /// 智能识别文件类型与同名伴随文件：
    /// - 若输入为 `.schema.yaml`：解析其 `chord_composer.algebra`，提取 `schema.name`，并查找同目录下关联词典加载词条。
    /// - 若输入为 `.dict.yaml` 或 `.txt`：加载词条，并尝试加载同目录下同名 `.schema.yaml` 提取指法映射与方案名。
    pub fn load_from_file(path: &Path) -> io::Result<Self> {
        let file_name = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
        let parent_dir = path.parent().unwrap_or(Path::new("."));

        if file_name.ends_with(".schema.yaml") {
            // 1. 从 schema 解析指法规则与方案名
            let mut resolver = RimeSchemaResolver::new();
            let rules = resolver.resolve_chord_algebra(path);
            let algebra = if !rules.is_empty() {
                Some(ChordAlgebra::from_rules(&rules))
            } else {
                None
            };
            let schema_name = Self::extract_schema_name(path);

            // 2. 查找伴随词典（按 initial_quality 降序优先选取主输入词典，如万象虎中 initial_quality: 9999 的 tigress）
            let schema_doc = resolver.load_doc(path).ok().cloned();
            let schema_stem = file_name.strip_suffix(".schema.yaml").unwrap_or(file_name);
            // 定长形码判定不依赖词典内容，先行算出：据此决定是否收集编码反查索引，
            let is_pure_chord = algebra.is_some() && rules_have_long_code_cap(&rules);
            // 定长形码与纯并击方案均需要反查索引判定首选与选重（ADR 0013 / ADR 0018）。
            let four_auto_commit = Self::detect_four_auto_commit(
                schema_doc.as_ref(),
                schema_name.as_deref(),
                schema_stem,
                algebra.is_some(),
            );
            let word_first_hint = Self::detect_word_first_hint(
                schema_doc.as_ref(),
                schema_name.as_deref(),
                schema_stem,
            );
            let need_index = four_auto_commit || is_pure_chord || word_first_hint;
            let dict_names = Self::extract_schema_dictionary_candidates(schema_doc.as_ref(), schema_stem);

            let mut candidate_dicts = Vec::new();
            for dict_name in &dict_names {
                candidate_dicts.push(parent_dir.join(format!("{dict_name}.dict.yaml")));
                candidate_dicts.push(parent_dir.join(format!("{dict_name}.codes.txt")));
                candidate_dicts.push(parent_dir.join(format!("{dict_name}.txt")));
            }

            let mut dict = if let Some(dict_path) = candidate_dicts.into_iter().find(|p| p.exists())
            {
                let mut visited = HashSet::new();
                Self::load_dict_with_imports(&dict_path, &mut visited, need_index)?
            } else {
                Self::default()
            };

            // 记录 schema 自身路径（热监控闭包的一部分）
            dict.source_paths.push(canonicalize_path(path));

            dict.pure_chord = is_pure_chord;
            dict.four_auto_commit = four_auto_commit;
            // 变长整句方案（虎整句）走 ADR 0014 的连续码模型，优先级高于定长形码。
            dict.sentence_mode = Self::detect_sentence_mode(
                schema_doc.as_ref(),
                schema_name.as_deref(),
                schema_stem,
            );
            dict.word_first_hint = word_first_hint;
            let (semi, apo) =
                Self::read_select_keys(schema_doc.as_ref(), four_auto_commit && !dict.sentence_mode);
            dict.select_semicolon = semi;
            dict.select_apostrophe = apo;
            dict.max_select_rank = Self::read_max_select_rank(schema_doc.as_ref());
            if dict.four_auto_commit {
                dict.prefix_commit_codes.clear();
            } else if !dict.pure_chord && !dict.word_first_hint {
                // 反查索引服务于定长形码、纯并击与虎词整句的首选/选重判定（ADR 0013 / ADR 0018），其余方案释放内存。
                dict.clear_code_index();
            }
            if let Some(alg) = algebra {
                dict.set_chord_algebra(alg);
            }
            if let Some(name) = schema_name {
                dict.set_name(name);
            }
            return Ok(dict);
        }

        // 先按文件名推断词干，并预读同名 schema（只解析 YAML，开销远小于读词典），
        // 使「是否定长形码」在载入词典之前即已知——据此决定是否收集编码反查索引。
        let stem = if file_name.ends_with(".dict.yaml") {
            file_name.strip_suffix(".dict.yaml").unwrap_or(file_name)
        } else if file_name.ends_with(".codes.txt") {
            file_name.strip_suffix(".codes.txt").unwrap_or(file_name)
        } else if let Some(pos) = file_name.rfind('.') {
            &file_name[..pos]
        } else {
            file_name
        };

        let schema_candidate = parent_dir.join(format!("{stem}.schema.yaml"));
        let companion: Option<(Option<YamlValue>, Option<String>, Vec<String>)> =
            if schema_candidate.exists() {
                let mut resolver = RimeSchemaResolver::new();
                let rules = resolver.resolve_chord_algebra(&schema_candidate);
                let doc = resolver.load_doc(&schema_candidate).ok().cloned();
                let name = Self::extract_schema_name(&schema_candidate);
                Some((doc, name, rules))
            } else {
                None
            };
        let guess_four = match &companion {
            Some((doc, name, rules)) => {
                Self::detect_four_auto_commit(doc.as_ref(), name.as_deref(), stem, !rules.is_empty())
            }
            None => Self::detect_four_auto_commit(None, None, stem, false),
        };
        let guess_word_first = match &companion {
            Some((doc, name, _)) => {
                Self::detect_word_first_hint(doc.as_ref(), name.as_deref(), stem)
            }
            None => Self::detect_word_first_hint(None, None, stem),
        };

        // 加载词典文本（含 import_tables 导入的兄弟词典合并）
        let mut visited = HashSet::new();
        let mut dict =
            Self::load_dict_with_imports(path, &mut visited, guess_four || guess_word_first)?;

        // 绑定同目录同名 schema.yaml 的指法规则与方案名
        if let Some((doc, name, rules)) = companion {
            // 记录伴随 schema 路径（热监控闭包的一部分）；与已记录的自身路径去重。
            let sc = canonicalize_path(&schema_candidate);
            if !dict.source_paths.contains(&sc) {
                dict.source_paths.push(sc);
            }
            if !rules.is_empty() {
                dict.set_chord_algebra(ChordAlgebra::from_rules(&rules));
            }
            dict.pure_chord = dict.chord_algebra.is_some() && rules_have_long_code_cap(&rules);
            dict.four_auto_commit = Self::detect_four_auto_commit(
                doc.as_ref(),
                name.as_deref().or(dict.name.as_deref()),
                stem,
                dict.chord_algebra.is_some(),
            );
            dict.sentence_mode = Self::detect_sentence_mode(doc.as_ref(), name.as_deref(), stem);
            dict.word_first_hint =
                Self::detect_word_first_hint(doc.as_ref(), name.as_deref(), stem);
            let (semi, apo) = Self::read_select_keys(
                doc.as_ref(),
                dict.four_auto_commit && !dict.sentence_mode,
            );
            dict.select_semicolon = semi;
            dict.select_apostrophe = apo;
            dict.max_select_rank = Self::read_max_select_rank(doc.as_ref());
            if let Some(name) = name {
                dict.set_name(name);
            }
        } else {
            dict.four_auto_commit = Self::detect_four_auto_commit(
                None,
                dict.name.as_deref(),
                stem,
                dict.chord_algebra.is_some(),
            );
            dict.sentence_mode = Self::detect_sentence_mode(None, dict.name.as_deref(), stem);
            dict.word_first_hint =
                Self::detect_word_first_hint(None, dict.name.as_deref(), stem);
        }
        if dict.four_auto_commit || dict.pure_chord || dict.word_first_hint {
            if dict.four_auto_commit {
                dict.prefix_commit_codes.clear();
            }
            // 预判定未收集索引时补建索引。
            if !dict.collect_index {
                dict.ensure_code_index(path);
            }
        } else {
            dict.clear_code_index();
        }

        Ok(dict)
    }

    /// 补建编码反查索引：预判定未收集、但最终被认定为定长形码时，以带索引的方式重读同一
    /// 词典文件，并保留已解析出的方案名、指法代数、纯并击标记与来源路径闭包。
    fn ensure_code_index(&mut self, path: &Path) {
        if self.collect_index {
            return;
        }
        let mut visited = HashSet::new();
        let Ok(mut reloaded) = Self::load_dict_with_imports(path, &mut visited, true) else {
            return;
        };
        reloaded.source_paths = std::mem::take(&mut self.source_paths);
        reloaded.name = self.name.clone();
        if let Some(alg) = self.chord_algebra.clone() {
            reloaded.set_chord_algebra(alg);
        }
        reloaded.pure_chord = self.pure_chord;
        reloaded.four_auto_commit = self.four_auto_commit;
        reloaded.sentence_mode = self.sentence_mode;
        reloaded.word_first_hint = self.word_first_hint;
        reloaded.select_semicolon = self.select_semicolon;
        reloaded.select_apostrophe = self.select_apostrophe;
        reloaded.max_select_rank = self.max_select_rank;
        *self = reloaded;
    }

    /// 查找系统预设或自定义配置的方案码表文件路径。
    ///
    /// 搜索优先级：
    /// 1. 显式自定义映射表 `custom_mappings`
    /// 2. 绝对路径或相对路径直接存在性检测
    /// 3. 打字推默认方案目录 `~/.config/dazitui/schemes/`
    /// 4. 常见 Rime 用户配置目录 (Fcitx5 / Fcitx / IBus / Squirrel / Rime)
    pub fn resolve_scheme_path(
        scheme: &str,
        custom_mappings: &HashMap<String, String>,
    ) -> Option<PathBuf> {
        if scheme.is_empty() {
            return None;
        }

        // 1. 显式映射
        if let Some(custom_path_str) = custom_mappings.get(scheme) {
            let path = PathBuf::from(custom_path_str);
            if path.exists() {
                return Some(path);
            }
        }

        // 2. 绝对或相对文件路径直接判断
        let direct_path = PathBuf::from(scheme);
        if direct_path.exists() {
            return Some(direct_path);
        }

        // 3. 构建搜索目录列表
        let mut search_dirs = Vec::new();

        let config_home = crate::paths::config_dir();
        let data_home = crate::paths::data_dir();
        let home_dir = crate::paths::user_home_dir();

        // XSIME 当前激活方案包：正在生效的方案与词库，优先于 `dazitui/schemes`
        // （后者常是指向旧 fcitx5-rime 目录的软链，词库可能落后于 XSIME 部署版本）。
        if let Some(pkg) = xsime_active_package_dir(&xsime_data_dir()) {
            search_dirs.push(pkg);
        }

        // dazitui 自带目录
        search_dirs.push(crate::paths::dazitui_config_dir().join("schemes"));

        // Windows 小狼毫 (Weasel)
        if let Some(appdata) = std::env::var_os("APPDATA") {
            search_dirs.push(PathBuf::from(appdata).join("Rime"));
        }
        search_dirs.push(home_dir.join("AppData").join("Roaming").join("Rime"));

        // fcitx5 rime
        search_dirs.push(data_home.join("fcitx5").join("rime"));
        // fcitx rime
        search_dirs.push(config_home.join("fcitx").join("rime"));
        // ibus rime
        search_dirs.push(config_home.join("ibus").join("rime"));
        // macOS Squirrel
        search_dirs.push(home_dir.join("Library").join("Rime"));
        // 传统 .rime
        search_dirs.push(home_dir.join(".rime"));

        for dir in search_dirs {
            let candidates = [
                dir.join(format!("{scheme}.schema.yaml")),
                dir.join(format!("{scheme}.dict.yaml")),
                dir.join(format!("{scheme}.txt")),
                dir.join(scheme),
            ];

            if let Some(found) = candidates.into_iter().find(|c| c.exists()) {
                return Some(found);
            }
        }

        None
    }

    /// 添加一条词条编码。
    /// 从已切分的词条字段中取权重；缺失或非数字记 0（等价于保留文件原始顺序）。
    fn parse_weight(parts: &[&str], weight_col: Option<usize>) -> i64 {
        match weight_col {
            Some(i) => parts
                .get(i)
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(0),
            None => 0,
        }
    }

    /// 添加一个词条（权重记 0，供手工构造与测试使用）。
    pub fn add_entry(&mut self, word: &str, code: &str) {
        self.add_entry_weighted(word, code, 0);
    }

    /// 添加一个词条并记录其词库权重，同时登记到「编码 → 词条」反查索引。
    ///
    /// 权重用于判定同一编码下谁排第一（ADR 0013 D2）；同一 (编码, 词条) 重复出现时取较大权重。
    pub fn add_entry_weighted(&mut self, word: &str, code: &str, weight: i64) {
        let codes = self.word_to_codes.entry(word.to_string()).or_default();
        if !codes.contains(&code.to_string()) {
            codes.push(code.to_string());
        }
        if !self.collect_index {
            return;
        }
        let group = self.code_index.entry(code.to_string()).or_default();
        match group.iter_mut().find(|e| e.word == word) {
            Some(e) => {
                if weight > e.weight {
                    e.weight = weight;
                }
            }
            None => group.push(IndexedEntry {
                word: word.to_string(),
                weight,
            }),
        }
    }

    /// 获取字典总词条数。
    pub fn entry_count(&self) -> usize {
        self.word_to_codes.len()
    }

    /// 获取本次加载实际读入的文件路径闭包（均经 canonicalize）：
    /// `.schema.yaml` 自身、主 `.dict.yaml`、以及经 `import_tables` 递归导入的所有 `.dict.yaml`。
    /// 供热监控器据此配置 watch 集合。
    pub fn source_paths(&self) -> &[PathBuf] {
        &self.source_paths
    }

    /// 反查指定汉字或词组的首选击键序列（或并击组合）。
    pub fn get_primary_code(&self, word: &str) -> Option<&str> {
        self.word_to_codes
            .get(word)
            .and_then(|c| c.first())
            .map(|s| s.as_str())
    }

    /// 计算指定编码的实际物理击数（Stroke Count）。
    ///
    /// 核心规则（并击算一击）：
    /// - 过滤手区修饰符（'_', '+', '-', '\'', '/'）与空白符；
    /// - 每个独立逻辑码元（无论单键还是并击码元，如 '.' 对应 xv，'W' 对应 vw，'Q' 对应 esf）严格计为 1 击。
    pub fn calculate_code_strokes(code: &str) -> u32 {
        if code.is_empty() {
            return 0;
        }
        // 空格并击简词（% 前缀）一击上屏：无论码元数一律记 1 击。
        if code.starts_with('%') {
            return 1;
        }
        code.chars()
            .filter(|&c| {
                c != '_'
                    && c != '+'
                    && c != '-'
                    && c != '\''
                    && c != '/'
                    && c != '='
                    && !c.is_whitespace()
            })
            .count() as u32
    }

    /// 计算指定编码在当前方案下的实际击数（结合 `pure_chord` 与 `four_auto_commit` 标记）。
    ///
    /// - 纯并击方案（如空明码等声韵并击方案）：
    ///   - 空格并击简词（`%` 开头）计 1 击；
    ///   - 单字并击（如 `a=`、`Ab`、`y'` 等长 1~2 编码）对应 1 次并击，计 1 击；
    ///   - 双字词全码/双击词（如 `YJyY`、`bGCw`、`AB*=` 等长 3~4 编码）对应 2 次并击，计 2 击；
    ///   - 多字长词按声韵并击模型 `clean_len.div_ceil(2)` 折算实际击数（过滤 `_`、`+`、`-` 与空白符）；
    /// - 定长形码方案（如万象虎、官虎等 4 码自动上屏形码）：
    ///   - 引导键结尾（如 `fjjr/`）计码长（保留 `/` 击数，无需空格）；
    ///   - 4 码定长唯一定位上屏，计 4 击（无需空格）；
    ///   - 1、2、3 码简码/短码独立出字必须敲空格上屏，计 `码长 + 1` 击；
    /// - 其他方案（如 yoyo-pure-km）：沿用「每个独立逻辑码元计 1 击」模型
    ///   （见 [`SchemeDict::calculate_code_strokes`]）。
    pub fn code_strokes(&self, code: &str) -> u32 {
        if code.is_empty() {
            return 0;
        }
        if self.pure_chord {
            if code.starts_with('%') {
                return 1;
            }
            // 空格分隔的多段一击字词提（如 "h r"、"h␣ r"）
            if code.contains(' ') {
                let parts: Vec<&str> = code.split_whitespace().collect();
                return parts.len() as u32;
            }
            // 检查末尾是否带有非首选选重键（如 oc2、bGCw2）
            let (base_code, has_select_digit) = if let Some(last) = code.chars().last() {
                if last.is_ascii_digit() && last != '0' && last != '1' {
                    (&code[..code.len() - last.len_utf8()], true)
                } else {
                    (code, false)
                }
            } else {
                (code, false)
            };
            let clean_len = base_code
                .chars()
                .filter(|&c| c != '_' && c != '+' && c != '-' && !c.is_whitespace())
                .count();
            let base_strokes = (clean_len as u32).div_ceil(2).max(1);
            return if has_select_digit {
                base_strokes + 1
            } else {
                base_strokes
            };
        }
        if self.four_auto_commit {
            let clean_len = code
                .chars()
                .filter(|&c| c.is_ascii_alphanumeric() || c == '/' || c == ';' || c == '*' || c == '[' || c == ']')
                .count() as u32;
            if clean_len == 0 {
                return 1;
            }
            if code.ends_with('/') {
                return clean_len;
            }
            if clean_len == 4 {
                return 4;
            }
            if clean_len < 4 {
                return clean_len + 1;
            }
            return clean_len;
        }
        Self::calculate_code_strokes(code)
    }

    /// 解析指定文本对应的物理击数与展开的按键列表。
    ///
    /// - 若在方案码表中直接命中词条（单字或多字词组，如 "怎么"、"为什么"）：通过编码码元计算真实击数（并击算 1 击），并展开物理按键；
    /// - 若整段未直接命中（复合词句）：采用最大正向匹配 (Greedy Longest Matching) 分段反查码表，累加物理击数与按键序列；
    /// - 未匹配字符（ASCII、标点或码表未收录字）：按字符数计算击数（每个字符 1 击）。
    pub fn resolve_strokes_and_keys(&self, text: &str) -> (u32, Vec<String>) {
        if text.is_empty() {
            return (0, Vec::new());
        }
        if let Some((code, strokes)) = self.primary_or_best(text) {
            let strokes = strokes.max(1);
            let keys = self.decompose_code(&code);
            return (strokes, keys);
        }

        let chars: Vec<char> = text.chars().collect();
        let mut total_strokes = 0;
        let mut all_keys = Vec::new();
        let mut start = 0;

        while start < chars.len() {
            let mut matched = false;
            // 尝试最长前缀匹配（从当前剩余最大长度到 1）
            for len in (1..=(chars.len() - start)).rev() {
                let sub: String = chars[start..start + len].iter().collect();
                if let Some((code, strokes)) = self.primary_or_best(&sub) {
                    let strokes = strokes.max(1);
                    let keys = self.decompose_code(&code);
                    total_strokes += strokes;
                    all_keys.extend(keys);
                    start += len;
                    matched = true;
                    break;
                }
            }

            if !matched {
                let ch = chars[start];
                total_strokes += 1;
                if ch.is_ascii_graphic() {
                    all_keys.push(ch.to_ascii_lowercase().to_string());
                } else if ch == ' ' {
                    all_keys.push("Space".to_string());
                } else {
                    all_keys.push(ch.to_string());
                }
                start += 1;
            }
        }

        (total_strokes.max(1), all_keys)
    }

    /// 为已分词的文本逐词组单位计算「最少击数」最优输入编码提示。
    ///
    /// 规则（与 ADR 0008 决策一致）：
    /// - 整词已登录：取击数最小编码；若其击数 ≤ 逐字击数之和则取整词码，否则逐字拼接；
    ///   逐字分解采用各字「无手区前缀的双手形式」，避免单手简码拼进词组产生不可键入的混合码；
    /// - 整词未登录但各字均登录：逐字拼接各字最优编码；
    /// - 任意字未登录（含整词未登录且含未登录字）：提示留空并标记 `is_oov`。
    ///
    /// 结果为可缓存结构，渲染层只需在载文/`reload_scheme_dict` 时调用一次，不在每帧重算。
    pub fn build_code_hints(&self, words: &[String]) -> Vec<CodeHint> {
        words.iter().map(|w| self.build_hint_for_word(w)).collect()
    }

    /// 计算单个词组单位的最优编码提示。
    fn build_hint_for_word(&self, word: &str) -> CodeHint {
        // 变长整句方案（虎整句）走 ADR 0014 的连续码模型，优先级高于定长形码。
        if self.sentence_mode {
            if self.word_first_hint {
                return self.build_hint_for_word_word_first(word);
            }
            return self.build_hint_for_word_sentence(word);
        }
        // 定长形码（万象虎等）走 ADR 0013 的「确定性优先」择优，与其他方案的击数模型不同。
        if self.four_auto_commit {
            return self.build_hint_for_word_four(word);
        }
        // 空明码纯并击方案走 ADR 0018 的「一击词优先与一击字转译」模型
        if self.pure_chord {
            return self.build_hint_for_word_pure_chord(word);
        }
        let word_best = self.best_code(word);
        // 逐字分解使用各字「词组语境」的最优编码（无手区前缀的双手形式），
        // 避免把单字独立输入用的单手简码拼进词组产生不可直接键入的混合码。
        let char_parts: Vec<Option<(String, u32)>> = word
            .chars()
            .map(|c| self.best_composition_code(&c.to_string()))
            .collect();
        let any_oov = char_parts.iter().any(|p| p.is_none());

        if let Some((wc, ws)) = word_best {
            // 整词已登录：优先整词，除非逐字明显更省且都能查到
            if any_oov {
                return CodeHint {
                    word: word.to_string(),
                    code: self.apply_commit_terminator(wc),
                    strokes: ws,
                    is_oov: false,
                    rank: 1,
                };
            }
            let char_sum: u32 = char_parts
                .iter()
                .map(|p| p.as_ref().map(|(_, s)| *s).unwrap_or(0))
                .sum();
            if ws <= char_sum {
                return CodeHint {
                    word: word.to_string(),
                    code: self.apply_commit_terminator(wc),
                    strokes: ws,
                    is_oov: false,
                    rank: 1,
                };
            }
            let code: String = char_parts
                .iter()
                .map(|p| p.as_ref().map(|(c, _)| c.as_str()).unwrap_or(""))
                .collect();
            return CodeHint {
                word: word.to_string(),
                code: self.apply_commit_terminator(code),
                strokes: char_sum,
                is_oov: false,
                rank: 1,
            };
        }

        // 整词未登录：各字均登录则逐字拼接，否则留空
        if any_oov {
            return CodeHint {
                word: word.to_string(),
                code: String::new(),
                strokes: 0,
                is_oov: true,
                rank: 1,
            };
        }
        let code: String = char_parts
            .iter()
            .map(|p| p.as_ref().map(|(c, _)| c.as_str()).unwrap_or(""))
            .collect();
        let strokes: u32 = char_parts
            .iter()
            .map(|p| p.as_ref().map(|(_, s)| *s).unwrap_or(0))
            .sum();
        CodeHint {
            word: word.to_string(),
            code: self.apply_commit_terminator(code),
            strokes,
            is_oov: false,
            rank: 1,
        }
    }

    /// 单手前缀形式（`_` 左手 / `+` 右手 / `-` 其它）：并击方案下由单手逐键输入，
    /// 字典中永远以带前缀的派生形式出现；无前缀者即双手并击的规范形式。
    fn has_hand_prefix(code: &str) -> bool {
        code.starts_with('_') || code.starts_with('+') || code.starts_with('-')
    }

    /// 若编码（剥离手区前缀后）属于「需追加 `'` 提交符」集合，则在码尾追加 `'`。
    /// 用于 yoyo 双拼中短码为长码严格前缀的字词（如 文化 `vw`⊂`vwah`），
    /// 提示用户键入 `'` 提交该候选（次选）。
    fn apply_commit_terminator(&self, code: String) -> String {
        // 空格并击简词（% 前缀）一击上屏，定长形码方案（four_auto_commit）无需 ' 提交符，也不应被追加。
        if self.four_auto_commit || self.pure_chord || code.starts_with('%') {
            return code;
        }
        let stripped = code.strip_prefix(['_', '+', '-']).unwrap_or(&code);
        if self.prefix_commit_codes.contains(stripped) {
            format!("{code}'")
        } else {
            code
        }
    }

    /// 取某文本用于击键统计的编码与击数。
    ///
    /// 定长形码（万象虎等）走 ADR 0013 的确定性择优，使统计口径与词提一致（含上屏/选号键）；
    /// 其余方案沿用「码表首条编码」（历史行为，不改动既有基准）。
    fn primary_or_best(&self, text: &str) -> Option<(String, u32)> {
        // 整句方案：与词提同源（连续码 + 一次提交键），口径不再分裂（ADR 0014）。
        if self.sentence_mode {
            let hint = self.build_hint_for_word_sentence(text);
            return if hint.is_oov {
                None
            } else {
                Some((hint.code, hint.strokes))
            };
        }
        if self.four_auto_commit {
            self.best_four_code(text)
                .map(|c| (c.code, c.strokes))
                .or_else(|| {
                    self.get_primary_code(text)
                        .map(|c| (c.to_string(), self.code_strokes(c)))
                })
        } else if self.pure_chord {
            let hint = self.build_hint_for_word_pure_chord(text);
            if hint.is_oov {
                None
            } else {
                Some((hint.code, hint.strokes))
            }
        } else {
            self.get_primary_code(text)
                .map(|c| (c.to_string(), self.code_strokes(c)))
        }
    }

    /// 取某字在「多字词组逐字拼接」语境下的最优编码：优先无手区前缀的形式
    /// （双手并击/双拼全码），因为词组输入时各字以双手形式并击；单手简码（`_/+` 前缀）
    /// 仅适用于单字独立输入，若拼进词组会产生不可直接键入的混合码（如 方 的 `+<` 剥前缀后丢 `f`）。
    /// 若某字仅提供带前缀的简码（无无前缀形式），则退回其最优简码。未登录返回 `None`。
    fn best_composition_code(&self, ch: &str) -> Option<(String, u32)> {
        let codes = self.word_to_codes.get(ch)?;
        let unprefixed: Vec<&String> = codes.iter().filter(|c| !Self::has_hand_prefix(c)).collect();
        let pool: &[&String] = if unprefixed.is_empty() {
            &codes.iter().collect::<Vec<_>>()
        } else {
            &unprefixed
        };
        let best = pool
            .iter()
            .min_by_key(|c| (self.code_strokes(c), c.len()))?;
        Some(((*best).clone(), self.code_strokes(best)))
    }

    /// 取某词条「优先简码（击数最少）、其次并击/全码」的编码及其击数；未登录返回 `None`。
    ///
    /// 并击方案（`chord_algebra` 已载入）下，同一字词的字典常同时含无前缀的双手并击规范形式
    /// 与带 `_`/`+` 前缀的单手派生简码。择优键：
    ///   (击数, 是否单手前缀, 码长) —— 优先击数最少的简码；击数相同时保留无前缀的双手并击形式
    ///   （避免展示带手区修饰符的派生串）。非并击方案退化为「最少击数」择优（与旧行为一致）。
    /// 返回的 `strokes` 仍用 `calculate_code_strokes`（与练习统计一致）。
    fn best_code(&self, word: &str) -> Option<(String, u32)> {
        let codes = self.word_to_codes.get(word)?;
        let is_chord = self.chord_algebra.is_some();
        let best = codes.iter().min_by_key(|c| {
            let pref = if is_chord {
                if c.starts_with('%') {
                    0 // 空格并击简词：最优先（一击上屏）
                } else if Self::has_hand_prefix(c) {
                    2 // 单手简码：最不优先（避免展示带手区修饰符的派生串）
                } else {
                    1 // 双手并击/全码
                }
            } else {
                0
            };
            (self.code_strokes(c), pref, c.len())
        })?;
        Some((best.clone(), self.code_strokes(best)))
    }

    // ---- ADR 0013：定长形码的「确定性优先」择优 ----

    /// 定长形码下编码的有效码长：仅计入实际会按下的字符（字母数字与引导键）。
    fn four_code_len(code: &str) -> u32 {
        code.chars()
            .filter(|&c| {
                c.is_ascii_alphanumeric()
                    || c == '/'
                    || c == ';'
                    || c == '\''
                    || c == '*'
                    || c == '['
                    || c == ']'
            })
            .count() as u32
    }

    /// 查询某编码下指定词条的候选位次与同码候选总数（按权重降序、同权重按词序稳定）。
    ///
    /// 返回 `None` 表示该编码在反查索引中不存在（无法判定，按「唯一且首选」处理）。
    fn code_rank(&self, code: &str, word: &str) -> Option<(u8, usize)> {
        let group = self.code_index.get(code)?;
        if group.is_empty() {
            return None;
        }
        let mut sorted: Vec<&IndexedEntry> = group.iter().collect();
        // 权重降序；权重相同（如虎整句 `.codes.txt` 无权重列）时**保持码表录入顺序**。
        // Rust 的 `sort_by` 是稳定排序，不再按词条字符串二次排序——那会让「的」被「工作」
        // 之类排在前面（按码点 工 < 的），与 RIME 实际候选顺序相反。
        // 用 `Reverse` 而非 `b.weight.cmp(&a.weight)`，避免 clippy 的 sort_by_key 告警。
        sorted.sort_by_key(|e| std::cmp::Reverse(e.weight));
        let pos = sorted.iter().position(|e| e.word == word)?;
        Some(((pos + 1).min(u8::MAX as usize) as u8, sorted.len()))
    }

    /// 评估某词条的一个候选编码：算出真实按键数、位次与是否唯一。
    ///
    /// 定长形码的整句流上屏规则（ADR 0013 D5 修订）：
    /// - 4 码段：字母数已达上限，后一字母**必然**属于下一段，右边界无歧义 →
    ///   首选无需空格即可继续打下一词；仅非首选才需一次选重键；
    /// - `/` 结尾的引导键简词自带提交，同样无需空格；
    /// - 1~3 码短码右边界有歧义，首选仍需一次空格终止（`;`/数字选重不算空格）。
    ///
    /// 故 `strokes` 只对「首选的 2/3 码短码」额外 +1（空格）。
    fn eval_candidate(&self, word: &str, code: &str) -> CodeCandidate {
        let (rank, _group_len) = self.code_rank(code, word).unwrap_or((1, 1));
        let len = Self::four_code_len(code);
        // 4 码段与 `/` 引导键的右边界确定，首选可免空格。
        let boundary_free = len == 4 || code.ends_with('/');
        let auto_commit = boundary_free && rank <= 1;
        let strokes = if auto_commit { len } else { len + 1 };
        CodeCandidate {
            code: code.to_string(),
            strokes,
            rank,
        }
    }

    /// 定长形码整句流下某段需按的空格数：只有「首选的 2/3 码短码」需要空格终止。
    ///
    /// 4 码段右边界确定、1 码可用 `'` 定字、`;`/数字选重以及 `/` 引导键都不占空格。
    fn four_segment_spaces(&self, code: &str, rank: u8) -> u32 {
        let len = Self::four_code_len(code);
        if rank > 1 || len == 4 || len == 1 || code.ends_with('/') {
            0
        } else {
            1
        }
    }

    /// 定长形码整句流下的逐段渲染：把「是否需要按空格/选重键」写成提示串。
    ///
    /// - 4 码首选 → 原样（后续可直接续打下一词，不按空格）；
    /// - 1 码首选 → 追加 `'` 定字（一简字固定，免空格且右边界确定）；
    /// - 2/3 码首选 → 追加 `␣`（短码必须空格终止）；
    /// - 非首选 → 追加 `;`（第 2 位）或位次数字。
    fn render_four_segment(&self, code: &str, rank: u8) -> String {
        if code.ends_with('/') {
            return code.to_string();
        }
        if rank > 1 {
            return match rank {
                2 if self.select_semicolon => format!("{code};"),
                3 if self.select_apostrophe => format!("{code}'"),
                n => format!("{code}{n}"),
            };
        }
        let len = Self::four_code_len(code);
        if len == 4 {
            code.to_string()
        } else if len == 1 {
            format!("{code}'")
        } else {
            format!("{code}\u{2423}")
        }
    }

    /// 按 ADR 0013 选最优编码：先过「确定性」门槛，门槛内取击数最少。
    ///
    /// 「确定性」= 打完码后能用**一次确定按键**取到目标词：
    /// - 第 1 位：空格；
    /// - 第 2 位：`;`，仅当方案把 `;` 绑定为选重键（万象虎、虎整句均如此）。
    ///
    /// 第 3 位及以后需要数字键或组合键，代价更高且未必可用，不算确定。
    /// 反例驱动：万象虎「不是」的一码简词 `c;` 仅 2 击，全码 `cbot` 需 4 击——
    /// 若只认「首选」为确定，`tigress_simp_ci` 里 3200+ 条简词会被全码全部压掉。
    ///
    /// 若全部候选都不确定，退而取击数最少者，并由调用方标注选号位次。
    fn best_four_code(&self, word: &str) -> Option<CodeCandidate> {
        let codes = self.word_to_codes.get(word)?;
        let mut candidates: Vec<CodeCandidate> =
            codes.iter().map(|c| self.eval_candidate(word, c)).collect();
        if candidates.is_empty() {
            return None;
        }
        // 击数（含上屏键/选号键）为第一排序键，位次仅作同击数时的决胜项。
        let certain = candidates
            .iter()
            .filter(|c| c.rank == 1 || (c.rank == 2 && self.select_semicolon))
            .min_by_key(|c| (c.strokes, c.rank, c.code.len()));
        match certain {
            Some(c) => Some(c.clone()),
            None => candidates
                .iter_mut()
                .min_by_key(|c| (c.strokes, c.rank, c.code.len()))
                .cloned(),
        }
    }

    /// 定长形码下单个词组单位的编码提示（ADR 0013 D1/D2/D5/D6）。
    ///
    /// 在词组单位内做动态规划：切分点可以落在任意子词上，择优键为
    /// **(总击数, 空格数)** 字典序——先保证总击数最少，再在此前提下尽量少按空格。
    /// 整句方案（万象虎）下 4 码段与 `x'` 定字段无需空格即可续打，故即便击数相同
    /// 也优先采用这类右边界确定的切分。
    /// - 整词已登录且最短：自然退化为整词码；
    /// - 整词未登录或整词码偏长：继续按词库里存在的更短子词切分（如「麻烦事」→「麻烦」+「事」），
    ///   而不是一律退到逐字；
    /// - 任一字未登录：提示留空并标记 `is_oov`。
    ///
    /// 同击数、同空格数时优先段数少（更接近整词）、其次末段更长，保证结果稳定可复现。
    fn build_hint_for_word_four(&self, word: &str) -> CodeHint {
        let chars: Vec<char> = word.chars().collect();
        let oov = CodeHint {
            word: word.to_string(),
            code: String::new(),
            strokes: 0,
            is_oov: true,
            rank: 1,
        };
        if chars.is_empty() {
            return oov;
        }

        // dp[i] = 前 i 个字的最优切分：(总击数, 空格数, 段数, 末段起点, 末段候选)
        let mut dp: Vec<Option<(u32, u32, usize, usize, CodeCandidate)>> =
            vec![None; chars.len() + 1];
        dp[0] = Some((
            0,
            0,
            0,
            0,
            CodeCandidate {
                code: String::new(),
                strokes: 0,
                rank: 1,
            },
        ));
        for i in 1..=chars.len() {
            for j in 0..i {
                let Some((cost, spaces, segs, _, _)) = dp[j].clone() else {
                    continue;
                };
                let seg: String = chars[j..i].iter().collect();
                let Some(cand) = self.best_four_code(&seg) else {
                    continue;
                };
                let total = cost + cand.strokes;
                let total_spaces = spaces + self.four_segment_spaces(&cand.code, cand.rank);
                let count = segs + 1;
                let key = (total, total_spaces, count, j);
                let better = match &dp[i] {
                    None => true,
                    Some((c, sp, s, prev_j, _)) => key < (*c, *sp, *s, *prev_j),
                };
                if better {
                    dp[i] = Some((total, total_spaces, count, j, cand));
                }
            }
        }
        let Some((strokes, _, _, _, _)) = dp[chars.len()].clone() else {
            return oov;
        };

        // 回溯切分
        let mut parts: Vec<CodeCandidate> = Vec::new();
        let mut i = chars.len();
        while i > 0 {
            let Some((_, _, _, j, cand)) = dp[i].take() else {
                return oov;
            };
            parts.push(cand);
            i = j;
        }
        parts.reverse();

        let code: String = parts
            .iter()
            .map(|c| self.render_four_segment(&c.code, c.rank))
            .collect();
        // 切分打法整体取各段中的最差位次（渲染层据此标注最需要选号的那一段）。
        let rank = parts.iter().map(|c| c.rank).max().unwrap_or(1);
        CodeHint {
            word: word.to_string(),
            code,
            strokes,
            is_oov: false,
            rank,
        }
    }

    /// 变长整句方案下单个词组单位的编码提示（ADR 0014）。
    ///
    /// - 整词已登录（虎整句的 102 个简词）：取击数最少的整词码，击数 = 码长 + 1；
    /// - 整词未登录：各字取「长度 >= 2 的最短码」拼成**连续码**，击数 = 连续码长 + 1。
    ///   一码段只在整段输入只有一码时合法，故多字词不能用单字母码组句（否则解码走错切分）；
    /// - 二者都取不到：提示留空并标记 `is_oov`。
    fn build_hint_for_word_sentence(&self, word: &str) -> CodeHint {
        // 1. 整词条（简词）
        let mut whole: Option<(String, u32, u8)> = None;
        if let Some(codes) = self.word_to_codes.get(word) {
            for c in codes {
                let (rank, _) = self.code_rank(c, word).unwrap_or((1, 1));
                let strokes = Self::four_code_len(c) + 1;
                let better = match &whole {
                    None => true,
                    Some((_, ws, wr)) => (strokes, rank) < (*ws, *wr),
                };
                if better {
                    whole = Some((c.clone(), strokes, rank));
                }
            }
        }

        // 2. 连续码
        let continuous = self.sentence_continuous_code(word);

        let (code, strokes, rank) = match (whole, continuous) {
            (Some((wc, ws, wr)), Some(cc)) => {
                let cs = Self::four_code_len(&cc) + 1;
                if cs < ws { (cc, cs, 1u8) } else { (wc, ws, wr) }
            }
            (Some((wc, ws, wr)), None) => (wc, ws, wr),
            (None, Some(cc)) => {
                let cs = Self::four_code_len(&cc) + 1;
                (cc, cs, 1u8)
            }
            (None, None) => {
                return CodeHint {
                    word: word.to_string(),
                    code: String::new(),
                    strokes: 0,
                    is_oov: true,
                    rank: 1,
                };
            }
        };

        CodeHint {
            word: word.to_string(),
            code: self.mark_commit_key(&code, strokes, rank),
            strokes,
            is_oov: false,
            rank,
        }
    }

    /// 「虎词整句」的词优先提示。
    ///
    /// 优先级：简词（1~3 码）> 整词码（4 码）> 少选重 > 单字连续码。
    /// 同类内先比候选位次、再比码长；整词码即使需要选重也优先于单字，
    /// 这是与默认「击数最少」模型（ADR 0014）的关键差异。
    fn build_hint_for_word_word_first(&self, word: &str) -> CodeHint {
        // 1. 整词码择优：(类别, 位次, 码长, 码)。类别 0 = 简词，1 = 普通词语。
        let mut best: Option<(u8, u8, u32, String)> = None;
        if let Some(codes) = self.word_to_codes.get(word) {
            for c in codes {
                let len = Self::four_code_len(c);
                let category = u8::from(len > 3);
                let (rank, _) = self.code_rank(c, word).unwrap_or((1, 1));
                let better = match &best {
                    None => true,
                    Some(b) => (category, rank, len) < (b.0, b.1, b.2),
                };
                if better {
                    best = Some((category, rank, len, c.clone()));
                }
            }
        }

        if let Some((_, rank, len, code)) = best {
            let strokes = len + 1;
            return CodeHint {
                word: word.to_string(),
                code: self.mark_commit_key(&code, strokes, rank),
                strokes,
                is_oov: false,
                rank,
            };
        }

        // 2. 没有整词条：退回单字连续码（保持 ADR 0014 的一码段约束）。
        if let Some(code) = self.sentence_continuous_code(word) {
            let strokes = Self::four_code_len(&code) + 1;
            return CodeHint {
                word: word.to_string(),
                code: self.mark_commit_key(&code, strokes, 1),
                strokes,
                is_oov: false,
                rank: 1,
            };
        }

        CodeHint {
            word: word.to_string(),
            code: String::new(),
            strokes: 0,
            is_oov: true,
            rank: 1,
        }
    }

    /// 整句连续码：各字取「长度 >= 2 的最短码」依次相连（ADR 0014）。
    ///
    /// 单字词整段只有一码，不受「一码段」限制，直接取其最短码。
    fn sentence_continuous_code(&self, word: &str) -> Option<String> {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let min_len = if chars.len() <= 1 { 1 } else { 2 };
        let mut out = String::new();
        for c in &chars {
            let s = c.to_string();
            let codes = self.word_to_codes.get(&s)?;
            let pick = codes
                .iter()
                .filter(|c| Self::four_code_len(c) >= min_len)
                .min_by_key(|c| (Self::four_code_len(c), c.as_str()))
                .or_else(|| {
                    codes
                        .iter()
                        .min_by_key(|c| (Self::four_code_len(c), c.as_str()))
                })?;
            out.push_str(pick);
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    /// 原始词库码的基础击数（不含附加的选重键）。
    ///
    /// 与 `code_strokes` 不同：本函数只接收**词库原始码**（如 `S7`、`Y0`、`f=`），
    /// 不会把末尾数字误判为选重键；空明码的码元本身可含 `7/8/9/0`。
    fn raw_pure_strokes(&self, code: &str) -> u32 {
        if code.is_empty() {
            return 0;
        }
        if code.starts_with('%') {
            return 1;
        }
        let clean_len = code
            .chars()
            .filter(|&c| c != '_' && c != '+' && c != '-' && !c.is_whitespace())
            .count();
        (clean_len as u32).div_ceil(2).max(1)
    }

    /// 某候选位次是否需要按数字键选重（并击字母表占用的数字键不可用）。
    fn pure_rank_selectable(&self, rank: u8) -> bool {
        if rank <= 1 {
            return true;
        }
        let max = if self.max_select_rank == 0 {
            9
        } else {
            self.max_select_rank
        };
        rank <= max
    }

    /// 单字一击码的「实际按键」展示形式（`f=` / `=d` / `a_=` / `=_a` → `f` / `d` / `a␣` / `a␣`）。
    ///
    /// 词库保存的是并击代数展开后的逻辑码，`=` 只是手区标记而非按键；提示区按静态一击字表的
    /// 记法展示，用户只需按实际键。
    fn pure_single_chord_display(code: &str) -> Option<String> {
        let mark = crate::code_hint::SPACE_CHORD_MARK;
        Some(match code.chars().collect::<Vec<_>>().as_slice() {
            [c] if c.is_ascii_alphabetic() => c.to_string(),
            [c, '='] if c.is_ascii_alphabetic() => c.to_string(),
            ['=', c] if c.is_ascii_alphabetic() => c.to_string(),
            [c, '_', '='] if c.is_ascii_alphabetic() => format!("{c}{mark}"),
            ['=', '_', c] if c.is_ascii_alphabetic() => format!("{c}{mark}"),
            _ => return None,
        })
    }

    /// 静态一击字表的指法 → 词库逻辑码（用于查选重位次）。
    ///
    /// 单手码沿用简洁记法（`f`/`a␣`），按手区还原 `f=`/`a_=`；
    /// 双手码（如 `ID`）在表中已是方案逻辑码，原样返回。
    fn table_chord_logical_code(chord: &str, hand: crate::code_hint::HintHand) -> Option<String> {
        use crate::code_hint::HintHand;
        if hand == HintHand::TwoHand {
            return (!chord.is_empty()).then(|| chord.to_string());
        }
        let base: Vec<char> = chord
            .chars()
            .filter(|&c| c != crate::code_hint::SPACE_CHORD_MARK)
            .collect();
        let [c] = base.as_slice() else {
            return None;
        };
        let space = chord.contains(crate::code_hint::SPACE_CHORD_MARK);
        Some(match (hand, space) {
            (HintHand::Left, false) => format!("{c}="),
            (HintHand::Left, true) => format!("{c}_="),
            (HintHand::Right, false) => format!("={c}"),
            (HintHand::Right, true) => format!("=_{c}"),
            _ => return None,
        })
    }

    /// 纯并击下某单字的最优「一击」指法（静态一击字表为主，词库 1 击码补足并按击数择优）。
    fn pure_char_hint(&self, ch: char) -> Option<(String, u32, u8)> {
        // 排序键：(选重位次, 总击数, 展示宽度, 原始码长)。完全持平时保留静态表记法（原始码长记为 0）。
        let mut best: Option<(String, u32, u8, (u8, u32, usize, usize))> = None;

        // 1. 静态一击字表：沿用其简洁记法（如 `f`、`a␣`），位次以当前词库为准。
        if let Some((chord, hand)) = crate::code_hint::kongming_1hit_hint(ch) {
            let key = ch.to_string();
            let (rank, _) = Self::table_chord_logical_code(chord, hand)
                .and_then(|logical| self.code_rank(&logical, &key))
                .unwrap_or((1, 1));
            if self.pure_rank_selectable(rank) {
                let disp = if rank > 1 {
                    format!("{chord}{rank}")
                } else {
                    chord.to_string()
                };
                let strokes = 1 + u32::from(rank > 1);
                best = Some((disp, strokes, rank, (rank, strokes, chord.chars().count(), 0)));
            }
        }

        // 2. 词库补充一击字：静态表之外或表内记法之外，词库确有一击码且更省击/更短时采用。
        let key = ch.to_string();
        if let Some(codes) = self.word_to_codes.get(&key) {
            for c in codes {
                let (rank, _) = self.code_rank(c, &key).unwrap_or((1, 1));
                if !self.pure_rank_selectable(rank) || self.raw_pure_strokes(c) != 1 {
                    continue;
                }
                let disp = Self::pure_single_chord_display(c).unwrap_or_else(|| c.clone());
                let strokes = 1 + u32::from(rank > 1);
                let cand_key = (rank, strokes, disp.chars().count(), c.chars().count());
                let better = match &best {
                    None => true,
                    Some((_, _, _, cur_key)) => cand_key < *cur_key,
                };
                if better {
                    best = Some((disp, strokes, rank, cand_key));
                }
            }
        }
        best.map(|(disp, strokes, rank, _)| (disp, strokes, rank))
    }

    /// 空明码纯并击方案下单个词组单位的编码提示（ADR 0018）。
    ///
    /// 总原则：**按键最少**。2026-11-17 第四次修订起改为**子词动态规划切分**：把词单元切成若干段，
    /// 每段取「词库整词码（含一击词）」或「单字一击指法」，使总击数最少；击数持平时优先
    /// 「段数更少、靠前段更长」的切分（先整词、再长词、末单字）。
    ///
    /// 段候选：
    /// 1. 静态一击词表兜底（多字段）：词库未收录时启用，且该码必须确属此词，避免过时条目串码；
    /// 2. 词库整词码：简码优先、击数最少；非首选时追加选重数字，击数 +1（受并击字母表选重上限约束）；
    /// 3. 单字一击指法：静态一击字表为主，表外用词库 1 击码补齐。
    ///
    /// 由此历史三版规则被统一：一击词（1 击）必然最优；整词码不劣于逐字时因「同分少段」优先整词；
    /// 逐字一击严格更省时才拆成单字段。新增能力是「部分可打词」——词单元只有前缀可打词时按最少击数切开，
    /// 如「注意力是」→ `ZCyl s`（注意力 2 击 + 是 1 击 = 3 击），而非四字逐字一击的 4 击。
    ///
    /// 若存在字符既无整词码覆盖、又无一击指法（生僻字或 ASCII 混排），回退逐字全码拼接。
    fn build_hint_for_word_pure_chord(&self, word: &str) -> CodeHint {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            return CodeHint {
                word: word.to_string(),
                code: String::new(),
                strokes: 0,
                is_oov: true,
                rank: 1,
            };
        }
        let n = chars.len();
        // 单字一击指法预计算：DP 内循环与切分重建共用，避免重复查表。
        let char_hints: Vec<Option<(String, u32, u8)>> =
            chars.iter().map(|&c| self.pure_char_hint(c)).collect();

        // dp[i] = (从 i 到词尾的最少总击数, 段数, 本段终点下标)；不可达记为 u32::MAX。
        let mut dp: Vec<(u32, u32, usize)> = vec![(u32::MAX, u32::MAX, n); n + 1];
        dp[n] = (0, 0, n);
        for i in (0..n).rev() {
            let mut best: Option<(u32, u32, usize)> = None;
            // 段长由长到短枚举：同分时先命中者（更长、更靠前的段）胜出，即「持平优先整词」。
            for j in (i + 1..=n).rev() {
                if dp[j].0 == u32::MAX {
                    continue;
                }
                let seg: String = chars[i..j].iter().collect();
                let single = if j == i + 1 {
                    char_hints[i].as_ref()
                } else {
                    None
                };
                let Some((_, seg_strokes, _)) = self.pure_segment_hint(&seg, single) else {
                    continue;
                };
                let cand = (seg_strokes + dp[j].0, 1 + dp[j].1, j);
                let better = match best {
                    None => true,
                    Some(cur) => (cand.0, cand.1) < (cur.0, cur.1),
                };
                if better {
                    best = Some(cand);
                }
            }
            if let Some(best) = best {
                dp[i] = best;
            }
        }

        if dp[0].0 != u32::MAX {
            let mut parts: Vec<String> = Vec::new();
            let mut rank = 1u8;
            let mut i = 0;
            while i < n {
                let j = dp[i].2.max(i + 1).min(n);
                let seg: String = chars[i..j].iter().collect();
                let single = if j == i + 1 {
                    char_hints[i].as_ref()
                } else {
                    None
                };
                let Some((code, _, seg_rank)) = self.pure_segment_hint(&seg, single) else {
                    break;
                };
                rank = rank.max(seg_rank);
                parts.push(code);
                i = j;
            }
            // 段间以单空格分隔：与逐字一击词提（如 `h r`）记法一致，空格仅作视觉分隔、无需键入。
            if i == n && !parts.is_empty() {
                return CodeHint {
                    word: word.to_string(),
                    code: parts.join(" "),
                    strokes: dp[0].0,
                    is_oov: false,
                    rank,
                };
            }
        }

        // 回退：逐字全码拼接（生僻字 / ASCII 混排等无法以一击覆盖的单元）。
        let char_parts: Vec<Option<(String, u32)>> = word
            .chars()
            .map(|c| self.best_composition_code(&c.to_string()))
            .collect();
        if char_parts.iter().any(|p| p.is_none()) {
            return CodeHint {
                word: word.to_string(),
                code: String::new(),
                strokes: 0,
                is_oov: true,
                rank: 1,
            };
        }
        let code: String = char_parts
            .iter()
            .map(|p| p.as_ref().map(|(c, _)| c.as_str()).unwrap_or(""))
            .collect();
        let strokes: u32 = char_parts
            .iter()
            .map(|p| p.as_ref().map(|(_, s)| *s).unwrap_or(0))
            .sum();
        CodeHint {
            word: word.to_string(),
            code,
            strokes,
            is_oov: false,
            rank: 1,
        }
    }

    /// 词库中该词条的最优整词候选：简码优先、击数最少，跳过无法用数字键选重的位次。
    fn pure_word_candidate(&self, word: &str) -> Option<PureWordCandidate> {
        let codes = self.word_to_codes.get(word)?;
        let mut best: Option<PureWordCandidate> = None;
        for c in codes {
            let (rank, _) = self.code_rank(c, word).unwrap_or((1, 1));
            if !self.pure_rank_selectable(rank) {
                continue;
            }
            let base_strokes = self.raw_pure_strokes(c);
            let strokes = base_strokes + u32::from(rank > 1);
            let disp_code = if rank > 1 {
                format!("{c}{rank}")
            } else {
                c.clone()
            };
            let cand = PureWordCandidate {
                disp_code,
                base_strokes,
                strokes,
                rank,
                raw_len: c.chars().count(),
            };
            // 择优键：总击数 → 基础并击数（简码优先）→ 选重位次 → 码面长度。
            let better = match &best {
                None => true,
                Some(cur) => {
                    (cand.strokes, cand.base_strokes, cand.rank, cand.raw_len)
                        < (cur.strokes, cur.base_strokes, cur.rank, cur.raw_len)
                }
            };
            if better {
                best = Some(cand);
            }
        }
        best
    }

    /// 单段最优提示：单字用预计算的一击指法；多字取词库整词码，词库未收录时用静态一击词表兜底。
    fn pure_segment_hint(
        &self,
        seg: &str,
        single: Option<&(String, u32, u8)>,
    ) -> Option<(String, u32, u8)> {
        if let Some(hint) = single {
            return Some(hint.clone());
        }
        if let Some(cand) = self.pure_word_candidate(seg) {
            return Some((cand.disp_code, cand.strokes, cand.rank));
        }
        // 小词库兜底：静态一击词表条目必须经词库确认该码确属此词，
        // 避免过时条目把重码错记到别的词（如旧表「看到 ;K」已被「之后 ;K」取代）。
        let (chord, _) = crate::code_hint::kongming_1hit_word_hint(seg)?;
        let confirmed = self.code_index.is_empty() || self.code_rank(chord, seg).is_some();
        if !confirmed {
            return None;
        }
        let (rank, _) = self.code_rank(chord, seg).unwrap_or((1, 1));
        if !self.pure_rank_selectable(rank) {
            return None;
        }
        let code = if rank > 1 {
            format!("{chord}{rank}")
        } else {
            chord.to_string()
        };
        Some((code, 1 + u32::from(rank > 1), rank))
    }

    /// 在提示串尾部补出**实际要按的那个键**（ADR 0014 D2）。
    ///
    /// - 首选且需提交 → `␣`（空格）；
    /// - 第 2 位 → `;`（方案字母表含 `;`）否则 `2`；
    /// - 第 3 位 → `'`（字母表含 `'`）否则 `3`；
    /// - 更靠后 → 位次数字。
    fn mark_commit_key(&self, code: &str, strokes: u32, rank: u8) -> String {
        let len = Self::four_code_len(code);
        if strokes <= len {
            return code.to_string();
        }
        if rank <= 1 {
            return format!("{code}\u{2423}");
        }
        match rank {
            2 if self.select_semicolon => format!("{code};"),
            3 if self.select_apostrophe => format!("{code}'"),
            n => format!("{code}{n}"),
        }
    }

    /// 清空编码反查索引（仅定长形码需要判定首选，其余方案释放该内存）。
    pub fn clear_code_index(&mut self) {
        self.code_index.clear();
        self.code_index.shrink_to_fit();
    }

    /// 分解编码为物理按键序列。
    /// 若方案附带 `chord_composer.algebra` 指法规则，则由指法代数引擎完成逆向映射；
    /// 否则按单字符过滤展开。
    pub fn decompose_code(&self, code: &str) -> Vec<String> {
        if let Some(ref algebra) = self.chord_algebra {
            algebra.decompose_code(code)
        } else if self.sentence_mode {
            // 整句方案：连续码逐键展开，末尾补一次提交键；
            // 若末位已是选重键（`/;` 之类）则不再补空格（ADR 0014）。
            let mut keys: Vec<String> = code
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == ';' || *c == '\'')
                .map(|c| c.to_ascii_lowercase().to_string())
                .collect();
            let selected = code.ends_with(';') || code.ends_with('\'');
            if !keys.is_empty() && !selected {
                keys.push("Space".to_string());
            }
            keys
        } else if self.four_auto_commit {
            let mut keys = Vec::new();
            for c in code.chars() {
                if c.is_ascii_alphanumeric() || c == '/' || c == ';' || c == '*' || c == '[' || c == ']' {
                    keys.push(c.to_ascii_lowercase().to_string());
                }
            }
            if !keys.is_empty() && !code.ends_with('/') && keys.len() < 4 {
                keys.push("Space".to_string());
            }
            keys
        } else {
            Self::decompose_code_to_keys(code)
        }
    }

    /// 向前兼容的静态单字符分解方法。
    pub fn decompose_code_to_keys(code: &str) -> Vec<String> {
        let mut keys = Vec::new();
        for c in code.chars() {
            if c == '+' || c == '/' || c == '-' || c == '_' || c == '\'' || c.is_whitespace() {
                continue;
            }
            if c.is_ascii_alphanumeric() || c.is_ascii_punctuation() {
                keys.push(c.to_ascii_lowercase().to_string());
            } else {
                keys.push(c.to_string());
            }
        }
        keys
    }

    /// 将一段文本根据码表反查投射为按键总计 HashMap<Key, Count>。
    pub fn project_text_to_keys(&self, text: &str) -> HashMap<String, u32> {
        let mut key_counts = HashMap::new();
        for ch in text.chars() {
            let s = ch.to_string();
            if let Some(code) = self.get_primary_code(&s) {
                let keys = self.decompose_code(code);
                for k in keys {
                    *key_counts.entry(k).or_insert(0) += 1;
                }
            } else if ch.is_ascii_alphanumeric() || ch.is_ascii_punctuation() {
                let k = ch.to_ascii_lowercase().to_string();
                *key_counts.entry(k).or_insert(0) += 1;
            } else if ch == ' ' {
                *key_counts.entry("Space".to_string()).or_insert(0) += 1;
            }
        }
        key_counts
    }
}

/// 并击代数指法规则逆向引擎。
///
/// 负责将 Rime 中的 `chord_composer.algebra` 规则（如 `xform|xv|.|`, `xform|y|t|` 等）
/// 逆向分类为：
/// 1. 左右手按键镜像映射表（Left <-> Right Mirror Map）
/// 2. 逻辑码元到物理并击按键映射表（Symbol -> Physical Keys Map）
#[derive(Debug, Clone, PartialEq)]
pub struct ChordAlgebra {
    /// 码元 -> 物理按键列表（如 '.' -> ["x", "v"], 'W' -> ["v", "w"], 'Q' -> ["e", "s", "f"]）
    symbol_to_keys: HashMap<char, Vec<String>>,
    /// 右手单键 -> 左手镜像单键（如 'y' -> 't', 'u' -> 'r', 'j' -> 'f' 等）
    mirror_right_to_left: HashMap<char, char>,
    /// 左手单键 -> 右手镜像单键（如 't' -> 'y', 'r' -> 'u', 'f' -> 'j' 等）
    mirror_left_to_right: HashMap<char, char>,
}

impl Default for ChordAlgebra {
    fn default() -> Self {
        let mut algebra = Self {
            symbol_to_keys: HashMap::new(),
            mirror_right_to_left: HashMap::new(),
            mirror_left_to_right: HashMap::new(),
        };
        algebra.init_default_mirrors();
        algebra
    }
}

impl ChordAlgebra {
    /// 初始化标准 QWERTY 左右手对称镜像映射默认基线。
    fn init_default_mirrors(&mut self) {
        let pairs = [
            ('6', '5'),
            ('7', '4'),
            ('8', '3'),
            ('9', '2'),
            ('0', '1'),
            ('y', 't'),
            ('u', 'r'),
            ('i', 'e'),
            ('o', 'w'),
            ('p', 'q'),
            ('h', 'g'),
            ('j', 'f'),
            ('k', 'd'),
            ('l', 's'),
            (';', 'a'),
            ('n', 'b'),
            ('m', 'v'),
            (',', 'c'),
            ('.', 'x'),
            ('/', 'z'),
        ];
        for (r, l) in pairs {
            self.mirror_right_to_left.insert(r, l);
            self.mirror_left_to_right.insert(l, r);
        }
    }

    /// 从 Rime `chord_composer.algebra` 规则列表构造逆向代数引擎。
    pub fn from_rules(rules: &[String]) -> Self {
        let mut algebra = Self::default();

        for rule in rules {
            if let Some((pattern, replacement)) = parse_xform_rule(rule) {
                let pat_chars: Vec<char> = pattern.chars().collect();
                let rep_chars: Vec<char> = replacement.chars().collect();

                // 1. 镜像单键规则：例如 `xform|y|t|` (右手 y 映射到左手 t)
                if pat_chars.len() == 1 && rep_chars.len() == 1 {
                    let r = pat_chars[0];
                    let l = rep_chars[0];
                    if is_right_hand_key(r) && is_left_hand_key(l) {
                        algebra.mirror_right_to_left.insert(r, l);
                        algebra.mirror_left_to_right.insert(l, r);
                    }
                }
                // 2. 码元并击规则：例如 `xform|xv|.|` 或 `xform|esf|Q|`
                else if rep_chars.len() == 1 && pat_chars.len() >= 2 {
                    let symbol = rep_chars[0];
                    let mut keys: Vec<String> = pat_chars
                        .iter()
                        .map(|c| c.to_ascii_lowercase().to_string())
                        .collect();
                    keys.sort();
                    algebra.symbol_to_keys.entry(symbol).or_insert(keys);
                }
            }
        }

        algebra
    }

    /// 将单个码元字符根据手区展开为物理按键列表。
    /// - 若 `is_right_hand` 为 true：先展开码元基础键，再将每个基础键通过镜像表映射为右手物理按键；
    /// - 若 `is_right_hand` 为 false：展开码元基础键（左手物理按键）。
    pub fn expand_symbol_with_hand(&self, c: char, is_right_hand: bool) -> Vec<String> {
        let mut keys = Vec::new();
        if let Some(chord_keys) = self.symbol_to_keys.get(&c) {
            if is_right_hand {
                for k in chord_keys {
                    let ch = k.chars().next().unwrap_or(' ');
                    let mirrored = self.mirror_left_to_right.get(&ch).copied().unwrap_or(ch);
                    keys.push(mirrored.to_string());
                }
                keys.sort();
            } else {
                keys.extend(chord_keys.clone());
            }
        } else if c.is_ascii_alphanumeric() || c.is_ascii_punctuation() {
            let base_c = c.to_ascii_lowercase();
            if is_right_hand {
                let mirrored = self
                    .mirror_left_to_right
                    .get(&base_c)
                    .copied()
                    .unwrap_or(base_c);
                keys.push(mirrored.to_string());
            } else {
                keys.push(base_c.to_string());
            }
        } else {
            keys.push(c.to_string());
        }
        keys
    }

    /// 将逻辑编码根据指法规则展开为实际物理按键列表。
    pub fn decompose_code(&self, code: &str) -> Vec<String> {
        if code.is_empty() {
            return Vec::new();
        }

        // 1. 左手单手前缀 `_`：如 `_.` 或 `_v`（整段全为左手）
        if let Some(rest) = code.strip_prefix('_') {
            let mut keys = Vec::new();
            for c in rest.chars() {
                if c == '-' || c == '\'' || c.is_whitespace() {
                    continue;
                }
                keys.extend(self.expand_symbol_with_hand(c, false));
            }
            return keys;
        }

        // 2. 右手单手前缀 `+`：如 `+e` 或 `+H` 或 `+.`（整段全为右手镜像）
        if let Some(rest) = code.strip_prefix('+') {
            let mut keys = Vec::new();
            for c in rest.chars() {
                if c == '-' || c == '\'' || c.is_whitespace() {
                    continue;
                }
                keys.extend(self.expand_symbol_with_hand(c, true));
            }
            return keys;
        }

        // 3. 无单手前缀（双手并击 / 双手交替序列击键，如 "aI" (们), "az" (他们), "xkhr" (可以), "sl" (了), ".Wd", "wCs"）
        // 在并击方案中，双手并击由偶数位左手码元与奇数位右手码元交替构成：
        //   - 2 码 (c1 c2): c1 为左手，c2 为右手镜像
        //   - 4 码 (c1 c2 c3 c4): c1/c3 为左手，c2/c4 为右手镜像
        //   - 3 码 (c1 c2 c3): c1 为左手，c2 为右手镜像，c3 为第3码
        let raw_chars: Vec<char> = code
            .chars()
            .filter(|&c| c != '+' && c != '_' && c != '-' && c != '\'' && !c.is_whitespace())
            .collect();

        let mut keys = Vec::new();
        for (idx, &c) in raw_chars.iter().enumerate() {
            // 双手并击交替：第 2 码 (idx=1) 与 第 4 码 (idx=3) 为右手镜像
            let is_right_hand = (idx % 2 == 1) && (raw_chars.len() >= 2);
            keys.extend(self.expand_symbol_with_hand(c, is_right_hand));
        }
        keys
    }

    /// 获取码元对应的物理按键映射。
    pub fn get_symbol_keys(&self, symbol: char) -> Option<&[String]> {
        self.symbol_to_keys.get(&symbol).map(|v| v.as_slice())
    }
}

fn is_left_hand_key(c: char) -> bool {
    let lower = c.to_ascii_lowercase();
    "12345qwertasdfgzxcvb".contains(lower)
}

fn is_right_hand_key(c: char) -> bool {
    let lower = c.to_ascii_lowercase();
    "67890yuiophjkl;nm,./".contains(lower) || c == ';' || c == ',' || c == '.' || c == '/'
}

fn rules_have_long_code_cap(rules: &[String]) -> bool {
    rules.iter().any(|r| {
        if let Some((pat, rep)) = parse_xform_rule(r) {
            // parse_xform_rule 会剥除反斜杠：`^\S{3,}$` → `^S{3,}$`。
            // 长码删除规则形如 `xform|^\S{3,}$||`（replacement 为空，pattern 以 ^S{ 起、}$ 止）。
            rep.is_empty() && pat.starts_with("^S{") && pat.ends_with("}$")
        } else {
            false
        }
    })
}

/// 解析 `xform` 规则：`xform|pattern|replacement|` 或 `xform/pattern/replacement/`。
fn parse_xform_rule(rule: &str) -> Option<(String, String)> {
    let trimmed = rule.trim();
    if !trimmed.starts_with("xform") {
        return None;
    }
    let after = trimmed.strip_prefix("xform")?.trim();
    if after.is_empty() {
        return None;
    }
    let delimiter = after.chars().next()?;
    let parts: Vec<&str> = after.split(delimiter).collect();
    if parts.len() >= 3 {
        let pattern = parts[1].replace('\\', "");
        let replacement = parts[2].replace('\\', "");
        Some((pattern, replacement))
    } else {
        None
    }
}

/// Rime YAML 轻量节点表示。
#[derive(Debug, Clone, PartialEq)]
pub enum YamlValue {
    String(String),
    List(Vec<YamlValue>),
    Mapping(Vec<(String, YamlValue)>),
}

impl YamlValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            YamlValue::String(s) => Some(s),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_list(&self) -> Option<&[YamlValue]> {
        match self {
            YamlValue::List(l) => Some(l),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_mapping(&self) -> Option<&[(String, YamlValue)]> {
        match self {
            YamlValue::Mapping(m) => Some(m),
            _ => None,
        }
    }

    pub fn get(&self, path: &str) -> Option<&YamlValue> {
        let trimmed_path = path.trim_matches(['/', '.']);
        if trimmed_path.is_empty() {
            return Some(self);
        }

        match self {
            YamlValue::Mapping(map) => {
                // 1. 直接匹配全路径（处理含斜杠的展平 key，例如 "translator/dictionary"）
                for (k, v) in map {
                    if k == trimmed_path {
                        return Some(v);
                    }
                }

                // 2. 尝试逐级分段匹配（例如 "__patch" -> "translator/dictionary" 或 "schema" -> "name"）
                for (k, v) in map {
                    if trimmed_path.starts_with(k) {
                        let rest = &trimmed_path[k.len()..];
                        if rest.starts_with('/') || rest.starts_with('.') {
                            let rest_trimmed = rest.trim_start_matches(['/', '.']);
                            if let Some(found) = v.get(rest_trimmed) {
                                return Some(found);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }
}

/// 轻量级 Rime YAML 解析器。
pub fn parse_rime_yaml(content: &str) -> YamlValue {
    let mut lines = Vec::new();
    for raw_line in content.lines() {
        let stripped = strip_yaml_comment(raw_line);
        if stripped.trim().is_empty() {
            continue;
        }
        let indent = stripped.chars().take_while(|c| *c == ' ').count();
        lines.push((indent, stripped.trim()));
    }

    let mut parser = YamlParser { lines, pos: 0 };
    if parser.lines.is_empty() {
        return YamlValue::Mapping(Vec::new());
    }
    if parser.lines[0].1.starts_with("- ") || parser.lines[0].1 == "-" {
        YamlValue::List(parser.parse_list(0))
    } else {
        YamlValue::Mapping(parser.parse_mapping(0))
    }
}

struct YamlParser<'a> {
    lines: Vec<(usize, &'a str)>,
    pos: usize,
}

impl<'a> YamlParser<'a> {
    fn parse_mapping(&mut self, min_indent: usize) -> Vec<(String, YamlValue)> {
        let mut entries = Vec::new();
        while self.pos < self.lines.len() {
            let (indent, line) = self.lines[self.pos];
            if indent < min_indent {
                break;
            }
            if line.starts_with("- ") || line == "-" {
                break;
            }

            if let Some(colon) = line.find(':') {
                let key = line[..colon].trim().trim_matches(['"', '\'']).to_string();
                let val_part = line[colon + 1..].trim();
                self.pos += 1;

                if val_part.is_empty() {
                    let next_indent = self.peek_indent();
                    if next_indent > indent {
                        let is_list = self.lines[self.pos].1.starts_with("- ")
                            || self.lines[self.pos].1 == "-";
                        let val = if is_list {
                            YamlValue::List(self.parse_list(next_indent))
                        } else {
                            YamlValue::Mapping(self.parse_mapping(next_indent))
                        };
                        entries.push((key, val));
                    } else {
                        entries.push((key, YamlValue::String(String::new())));
                    }
                } else if val_part == "|" || val_part == ">" {
                    // 多行文本块
                    let next_indent = self.peek_indent();
                    let mut block = String::new();
                    while self.pos < self.lines.len() && self.lines[self.pos].0 >= next_indent {
                        if !block.is_empty() {
                            block.push('\n');
                        }
                        block.push_str(self.lines[self.pos].1);
                        self.pos += 1;
                    }
                    entries.push((key, YamlValue::String(block)));
                } else {
                    entries.push((key, YamlValue::String(clean_scalar(val_part))));
                }
            } else {
                self.pos += 1;
            }
        }
        entries
    }

    fn parse_list(&mut self, min_indent: usize) -> Vec<YamlValue> {
        let mut items = Vec::new();
        while self.pos < self.lines.len() {
            let (indent, line) = self.lines[self.pos];
            if indent < min_indent {
                break;
            }
            if !line.starts_with("- ") && line != "-" {
                break;
            }

            let item_str = line.strip_prefix('-').unwrap().trim();
            self.pos += 1;

            if item_str.is_empty() {
                let next_indent = self.peek_indent();
                if next_indent > indent {
                    let is_list =
                        self.lines[self.pos].1.starts_with("- ") || self.lines[self.pos].1 == "-";
                    let val = if is_list {
                        YamlValue::List(self.parse_list(next_indent))
                    } else {
                        YamlValue::Mapping(self.parse_mapping(next_indent))
                    };
                    items.push(val);
                }
            } else if item_str.contains(':')
                && !item_str.starts_with("xform")
                && !item_str.starts_with("derive")
                && !item_str.starts_with("erase")
            {
                let colon = item_str.find(':').unwrap();
                let k = item_str[..colon].trim().to_string();
                let v = clean_scalar(item_str[colon + 1..].trim());
                let mut map = vec![(k, YamlValue::String(v))];

                let item_sub_indent = indent + 1;
                while self.pos < self.lines.len() {
                    let (sub_indent, sub_line) = self.lines[self.pos];
                    if sub_indent < item_sub_indent || sub_line.starts_with("- ") || sub_line == "-"
                    {
                        break;
                    }
                    if let Some(sub_colon) = sub_line.find(':') {
                        let sub_k = sub_line[..sub_colon].trim().to_string();
                        let sub_v = clean_scalar(sub_line[sub_colon + 1..].trim());
                        map.push((sub_k, YamlValue::String(sub_v)));
                    }
                    self.pos += 1;
                }
                items.push(YamlValue::Mapping(map));
            } else {
                items.push(YamlValue::String(clean_scalar(item_str)));
            }
        }
        items
    }

    fn peek_indent(&self) -> usize {
        if self.pos < self.lines.len() {
            self.lines[self.pos].0
        } else {
            0
        }
    }
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_quote = false;
    let mut quote_char = ' ';
    for (idx, c) in line.char_indices() {
        if (c == '"' || c == '\'') && quote_char == ' ' {
            in_quote = true;
            quote_char = c;
        } else if in_quote && c == quote_char {
            in_quote = false;
            quote_char = ' ';
        } else if !in_quote
            && c == '#'
            && (idx == 0 || line[..idx].ends_with(|ws: char| ws.is_whitespace()))
        {
            return &line[..idx];
        }
    }
    line
}

fn clean_scalar(s: &str) -> String {
    let trimmed = s.trim();
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

/// Rime Schema 宏展开与指法代数提取器。
#[derive(Debug, Default)]
pub struct RimeSchemaResolver {
    docs: HashMap<PathBuf, YamlValue>,
}

impl RimeSchemaResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_doc(&mut self, path: &Path) -> io::Result<&YamlValue> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !self.docs.contains_key(&canonical) {
            let content = std::fs::read_to_string(path)?;
            let parsed = parse_rime_yaml(&content);
            self.docs.insert(canonical.clone(), parsed);
        }
        Ok(self.docs.get(&canonical).unwrap())
    }

    /// 解析指定 schema 文件中定义的 chord_composer.algebra 完整展开规则列表。
    pub fn resolve_chord_algebra(&mut self, schema_path: &Path) -> Vec<String> {
        let base_dir = schema_path.parent().unwrap_or(Path::new(".")).to_path_buf();
        if self.load_doc(schema_path).is_err() {
            return Vec::new();
        }

        let canonical = schema_path
            .canonicalize()
            .unwrap_or_else(|_| schema_path.to_path_buf());
        let doc = self
            .docs
            .get(&canonical)
            .cloned()
            .unwrap_or_else(|| YamlValue::Mapping(Vec::new()));

        let mut rules = Vec::new();
        let mut visited = Vec::new();

        // 查找 chord_composer/algebra 或 __patch 下的 chord_composer/algebra
        if let Some(algebra_node) = doc
            .get("chord_composer/algebra")
            .or_else(|| doc.get("__patch/chord_composer/algebra"))
        {
            self.resolve_node_rules(&doc, algebra_node, &base_dir, &mut rules, &mut visited);
        } else if let Some(alg) = doc
            .get("__patch")
            .and_then(|p| p.get("chord_composer"))
            .and_then(|cc| cc.get("algebra"))
        {
            self.resolve_node_rules(&doc, alg, &base_dir, &mut rules, &mut visited);
        }

        rules
    }

    fn resolve_node_rules(
        &mut self,
        current_doc: &YamlValue,
        node: &YamlValue,
        base_dir: &Path,
        rules: &mut Vec<String>,
        visited: &mut Vec<String>,
    ) {
        match node {
            YamlValue::String(s) => {
                let trimmed = s.trim();
                if trimmed.starts_with("xform")
                    || trimmed.starts_with("derive")
                    || trimmed.starts_with("erase")
                {
                    rules.push(trimmed.to_string());
                } else if !trimmed.is_empty() {
                    self.resolve_target_reference(current_doc, trimmed, base_dir, rules, visited);
                }
            }
            YamlValue::List(list) => {
                for item in list {
                    self.resolve_node_rules(current_doc, item, base_dir, rules, visited);
                }
            }
            YamlValue::Mapping(map) => {
                for (k, v) in map {
                    if k == "__patch" || k == "__append" {
                        self.resolve_node_rules(current_doc, v, base_dir, rules, visited);
                    } else if k == "__include" {
                        if let Some(target) = v.as_str() {
                            self.resolve_target_reference(
                                current_doc,
                                target,
                                base_dir,
                                rules,
                                visited,
                            );
                        } else {
                            self.resolve_node_rules(current_doc, v, base_dir, rules, visited);
                        }
                    } else if k.starts_with("xform") {
                        rules.push(k.to_string());
                    }
                }
            }
        }
    }

    fn resolve_target_reference(
        &mut self,
        current_doc: &YamlValue,
        target: &str,
        base_dir: &Path,
        rules: &mut Vec<String>,
        visited: &mut Vec<String>,
    ) {
        let target = target.trim();
        if target.is_empty() || visited.iter().any(|v| v == target) {
            return;
        }
        visited.push(target.to_string());

        if target.contains(":/") {
            // 跨文件引用：例如 "yoyo:/六脉神剑"
            let parts: Vec<&str> = target.split(":/").collect();
            let file_prefix = parts[0].trim();
            let section_path = parts.get(1).map(|s| s.trim()).unwrap_or("");

            let candidate_files = [
                base_dir.join(format!("{file_prefix}.yaml")),
                base_dir.join(format!("{file_prefix}.schema.yaml")),
            ];
            if let Some(target_file) = candidate_files.into_iter().find(|p| p.exists())
                && self.load_doc(&target_file).is_ok()
            {
                let canonical = target_file.canonicalize().unwrap_or(target_file);
                if let Some(ext_doc) = self.docs.get(&canonical).cloned() {
                    if section_path.is_empty() {
                        self.resolve_node_rules(&ext_doc, &ext_doc, base_dir, rules, visited);
                    } else if let Some(sec_node) = ext_doc.get(section_path) {
                        self.resolve_node_rules(&ext_doc, sec_node, base_dir, rules, visited);
                    }
                }
            }
        } else {
            // 本地文件节引用：例如 "纯形统一心法" 或 "心法"
            if let Some(sec_node) = current_doc.get(target) {
                self.resolve_node_rules(current_doc, sec_node, base_dir, rules, visited);
            }
        }
    }
}

fn is_likely_code(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '+' | '/'
                        | '-'
                        | '_'
                        | ';'
                        | ':'
                        | '<'
                        | '>'
                        | '?'
                        | '.'
                        | ','
                        | '\''
                        | '='
                        | '%'
                        | '\u{FFE3}'
                )
        })
}

/// 自动发现到的输入方案元信息（用于设置下拉与首启默认）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemeInfo {
    /// schema_id：`.schema.yaml` 文件名去掉后缀后的标识（如 `yoyo-pure`）。
    pub id: String,
    /// 展示名称：取自 `schema/name`（如 `麓鸣纯形·六脉`）。
    pub display_name: String,
    /// `.schema.yaml` 文件路径（随附词典 `id.dict.yaml` 同目录）。
    pub path: PathBuf,
}

impl SchemeInfo {
    /// 下拉列表显示标签：`display_name (id)`，例如 `麓鸣纯形·六脉 (yoyo-pure)`。
    pub fn display_label(&self) -> String {
        format!("{} ({})", self.display_name, self.id)
    }
}

/// 扫描 `data_dir` 下所有 `*.schema.yaml`，仅返回含顶层 `schema/name` 的真·输入方案。
///
/// 排除规则：
/// - Rime 配置文件（`default/weasel/symbols/punctuation/user/installation/key_bindings/yoyo` 等）
///   本身以 `.yaml` 结尾而非 `.schema.yaml`，被后缀过滤排除；
/// - 无 `schema/name` 的 patch/片段 `.schema.yaml` 文件（如仅含 `__patch` 的片段）被 `extract_schema_name` 排除。
///
/// 返回按 `id` 升序排列，便于下拉展示与稳定测试断言。目录不可读时返回空向量（不抛错）。
pub fn discover_schemes(data_dir: &Path) -> Vec<SchemeInfo> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = match path.file_name().and_then(|f| f.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if !file_name.ends_with(".schema.yaml") {
            continue;
        }
        // 必须含顶层 schema/name 才视为真方案（patch/片段无此字段则跳过）。
        let name = match SchemeDict::extract_schema_name(&path) {
            Some(n) => n,
            None => continue,
        };
        let id = file_name
            .strip_suffix(".schema.yaml")
            .unwrap_or(file_name)
            .to_string();
        out.push(SchemeInfo {
            id,
            display_name: name,
            path,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// XSIME（犀术 IME）用户数据根目录：`RIMES_USER_DIR` 优先，否则 `$XDG_DATA_HOME/rimes`。
pub fn xsime_data_dir() -> PathBuf {
    match std::env::var_os("RIMES_USER_DIR") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => crate::paths::data_dir().join("rimes"),
    }
}

/// XSIME 当前激活方案包目录：解析 `schemes/active.yaml` 的 `package:` 字段。
fn xsime_active_package_dir(root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(root.join("schemes").join("active.yaml")).ok()?;
    let package = text.lines().find_map(|line| line.strip_prefix("package:"))?;
    let package = package.trim().trim_matches(['"', '\'']);
    if package.is_empty() {
        return None;
    }
    let dir = root.join("schemes").join("packages").join(package);
    dir.is_dir().then_some(dir)
}

/// 默认方案搜索目录（按优先级）：
/// 1. XSIME 当前激活方案包（正在生效的方案与词库）；
/// 2. `schemes/packages/*` 其余已安装方案包；
/// 3. 传统 `fcitx5-rime` 目录。
pub fn default_scheme_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let root = xsime_data_dir();
    if let Some(pkg) = xsime_active_package_dir(&root) {
        dirs.push(pkg);
    }
    let packages = root.join("schemes").join("packages");
    if let Ok(entries) = std::fs::read_dir(&packages) {
        let mut rest: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        rest.sort();
        for p in rest {
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    let legacy = default_rime_data_dir();
    if !dirs.contains(&legacy) {
        dirs.push(legacy);
    }
    dirs
}

/// 跨多个目录发现方案：同 `id` 以先出现的目录为准（XSIME 激活包优先于旧 fcitx5 目录）。
pub fn discover_schemes_multi(dirs: &[PathBuf]) -> Vec<SchemeInfo> {
    let mut out: Vec<SchemeInfo> = Vec::new();
    for dir in dirs {
        for info in discover_schemes(dir) {
            if !out.iter().any(|x| x.id == info.id) {
                out.push(info);
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 按默认搜索目录（XSIME 优先）发现方案。
pub fn discover_schemes_default() -> Vec<SchemeInfo> {
    discover_schemes_multi(&default_scheme_dirs())
}

/// 默认 Rime 用户数据目录：
/// - Windows / 小狼毫 (Weasel)：优先 `%APPDATA%\Rime`；
/// - macOS / 鼠须管 (Squirrel)：`~/Library/Rime`；
/// - Linux / 中州韵 (fcitx5)：`$XDG_DATA_HOME/fcitx5/rime` 或 `~/.local/share/fcitx5/rime`。
pub fn default_rime_data_dir() -> PathBuf {
    default_rime_data_dir_from(
        |k| std::env::var_os(k),
        cfg!(windows),
        cfg!(target_os = "macos"),
    )
}

pub(crate) fn default_rime_data_dir_from(
    get_env: impl Fn(&str) -> Option<std::ffi::OsString>,
    is_windows: bool,
    is_macos: bool,
) -> PathBuf {
    if is_windows {
        if let Some(appdata) = get_env("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("Rime");
            }
        }
        let user_home = crate::paths::user_home_dir_from(&get_env);
        return user_home.join("AppData").join("Roaming").join("Rime");
    }

    if is_macos {
        let user_home = crate::paths::user_home_dir_from(&get_env);
        return user_home.join("Library").join("Rime");
    }

    // 跨平台兜底：若设置了 APPDATA 且未设置 HOME / XDG，亦可尝试 APPDATA/Rime
    if get_env("HOME").is_none() && get_env("XDG_DATA_HOME").is_none() {
        if let Some(appdata) = get_env("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("Rime");
            }
        }
    }

    let data_home = crate::paths::data_dir_from(&get_env, false);
    data_home.join("fcitx5").join("rime")
}

/// 依据 `schema_id` 定位输入方案 `.schema.yaml` 路径，优先级：
/// 1. 自动发现结果中 `id` 精确匹配；
/// 2. 自定义映射 `custom_paths[id]`（存在性校验）；
/// 3. 旧式多目录解析（向后兼容 preset 名 / 文件路径，见 `resolve_scheme_path`）。
///
/// 返回 `None` 表示找不到任何匹配（含空 id）。该函数为纯函数，可在无 TUI 环境下单测。
pub fn resolve_scheme_path_via_discovery(
    id: &str,
    discovered: &[SchemeInfo],
    custom_paths: &HashMap<String, String>,
) -> Option<PathBuf> {
    if id.is_empty() {
        return None;
    }
    // 1. 自动发现结果精确匹配
    if let Some(info) = discovered.iter().find(|s| s.id == id) {
        return Some(info.path.clone());
    }
    // 2. 自定义映射
    if let Some(p) = custom_paths.get(id) {
        let path = PathBuf::from(p);
        if path.exists() {
            return Some(path);
        }
    }
    // 3. 旧式多目录解析（向后兼容）
    SchemeDict::resolve_scheme_path(id, custom_paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use std::time::Duration;

    #[test]
    fn hand_prefix_style_follows_pure_chord() {
        // 提示区对编码前导 `_`/`+` 的解读随方案语义反转，误判会直接导致提示缺键：
        // - yoyo-pure 类：`_d` 由 algebra `xform|^(单手键序列)$|_$1|` 派生，且被
        //   `prompt_format: xform/[-=_+]//g` 抹掉 → `_` 是修饰符，提示区剥除。
        // - 空明码类（pure_chord）：`_` 由 algebra `xform/(w-d-f-|j-k-o-)/_/` 直接产出
        //   → `_` 是码元，提示区必须原样显示。
        let mut dict = SchemeDict::parse("同事\t_E\n的\t_d\n");
        assert_eq!(
            dict.hand_prefix_style(),
            crate::code_hint::HandPrefixStyle::Modifier
        );
        dict.pure_chord = true;
        assert_eq!(
            dict.hand_prefix_style(),
            crate::code_hint::HandPrefixStyle::Literal
        );
    }

    #[test]
    fn test_plain_tsv_dict_parsing() {
        let tsv = "我\tq\n你\twq\n他\tt\n";
        let dict = SchemeDict::parse(tsv);
        assert_eq!(dict.get_primary_code("我"), Some("q"));
        assert_eq!(dict.get_primary_code("你"), Some("wq"));
        assert_eq!(dict.get_primary_code("他"), Some("t"));
    }

    #[test]
    fn test_rime_dict_yaml_parsing_with_punctuation_codes() {
        let yaml = "---\nname: yoyo-pure\nversion: \"1.0\"\n...\n\n到\t_.\t14948468\n是\twCs\t1000\n为\tO<O\t500\n就\tsE:\t200\n";
        let dict = SchemeDict::parse(yaml);
        assert_eq!(dict.get_primary_code("到"), Some("_."));
        assert_eq!(dict.get_primary_code("是"), Some("wCs"));
        assert_eq!(dict.get_primary_code("为"), Some("O<O"));
        assert_eq!(dict.get_primary_code("就"), Some("sE:"));
    }

    #[test]
    fn test_rime_dict_yaml_columns_text_weight_skipped() {
        // 当 columns 为 [text, weight] 时，该词典无编码列，不应把权重数字当作编码提取
        let yaml = "---\nname: jichu\ncolumns:\n  - text\n  - weight\n...\n阿爸\t275\n阿巴\t252\n";
        let dict = SchemeDict::parse(yaml);
        assert_eq!(dict.get_primary_code("阿爸"), None);
        assert_eq!(dict.get_primary_code("阿巴"), None);
        assert_eq!(dict.entry_count(), 0);
    }

    #[test]
    fn test_rime_dict_yaml_columns_text_weight_code() {
        // tigress_ci 格式：无 --- 起始，直接以 ... 结尾，columns 为 [text, weight, code]
        let yaml = "# /引导的句中简词\nname: tigress_ci\ncolumns:\n  - text\n  - weight\n  - code\n...\n一个人\t26801\tfjjr/\n不知道\t22278\tcoho/\n";
        let dict = SchemeDict::parse(yaml);
        assert_eq!(dict.get_primary_code("一个人"), Some("fjjr/"));
        assert_eq!(dict.get_primary_code("不知道"), Some("coho/"));
    }

    #[test]
    fn test_clean_raw_code_macron_removal() {
        // 万象 8105 中短码带 '￣'，应被清理去除
        let yaml = "---\nname: 8105\n...\n都\t￣q'\t651479\n的\t￣u'\t10359470\n";
        let dict = SchemeDict::parse(yaml);
        assert_eq!(dict.get_primary_code("都"), Some("q'"));
        assert_eq!(dict.get_primary_code("的"), Some("u'"));
    }

    #[test]
    fn test_import_tables_merges_sibling_dict() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_import_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let main_path = dir.join("main.dict.yaml");
        let sub_path = dir.join("sub.dict.yaml");

        // 主词典引用 sub，且自身不含「文化遗产」词条
        let main = "---\nname: main\nimport_tables:\n  - sub\n...\n\n文\tvw\t100\n化\tah\t100\n";
        // 被导入词典含整词「文化遗产」与单字「遗/产」
        let sub = "遗\tBGp\t100\n产\tCy\t100\n文化遗产\tvaBC\t100\n";
        fs::write(&main_path, main).unwrap();
        fs::write(&sub_path, sub).unwrap();

        let mut visited = std::collections::HashSet::new();
        let dict = SchemeDict::load_dict_with_imports(&main_path, &mut visited, true).unwrap();

        // 主词典词条保留
        assert_eq!(dict.get_primary_code("文"), Some("vw"));
        // 导入词典词条合并进来
        assert_eq!(dict.get_primary_code("遗"), Some("BGp"));
        assert_eq!(dict.get_primary_code("产"), Some("Cy"));
        // 整词「文化遗产」来自被导入词典，不再退化为逐字拼接
        let hints = dict.build_code_hints(&["文化遗产".to_string()]);
        assert_eq!(hints[0].code, "vaBC");
        assert!(!hints[0].is_oov);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scheme_dict_records_source_paths_of_schema_and_imports() {
        // T92（热监控前置）：加载含 import_tables 的方案后，source_paths 应含
        // schema 自身、主 dict、以及被 import 的 dict（即热重载需监控的文件闭包）。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_srcpaths_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let schema = dir.join("demo.schema.yaml");
        let main_dict = dir.join("demo.dict.yaml");
        let sub = dir.join("sub.dict.yaml");

        fs::write(
            &schema,
            "schema:\n  name: 演示\n  schema_id: demo\ntranslator:\n  dictionary: demo\n",
        )
        .unwrap();
        fs::write(&main_dict, "---\nname: demo\nimport_tables:\n  - sub\n...\n\n文\tvw\n").unwrap();
        fs::write(&sub, "化\tah\n").unwrap();

        let dict = SchemeDict::load_from_file(&schema).expect("加载 demo 方案");

        let mut paths: Vec<PathBuf> = dict.source_paths().to_vec();
        paths.sort();
        let mut expected = vec![schema.clone(), main_dict.clone(), sub.clone()];
        expected.sort();
        assert_eq!(
            paths, expected,
            "source_paths 应含 schema + 主 dict + 被 import 的 dict"
        );
        assert_eq!(dict.get_primary_code("文"), Some("vw"));
        assert_eq!(dict.get_primary_code("化"), Some("ah"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_yaml_parser_basic_mapping_and_list() {
        let yaml = r#"
schema:
  name: "测试方案"
  schema_id: test
algebra:
  - xform|y|t|
  - xform|xv|.|
  - xform|esf|Q|
"#;
        let parsed = parse_rime_yaml(yaml);
        assert_eq!(
            parsed.get("schema/name").and_then(|v| v.as_str()),
            Some("测试方案")
        );
        assert_eq!(
            parsed.get("schema/schema_id").and_then(|v| v.as_str()),
            Some("test")
        );
        let alg = parsed.get("algebra").and_then(|v| v.as_list()).unwrap();
        assert_eq!(alg.len(), 3);
        assert_eq!(alg[0].as_str(), Some("xform|y|t|"));
        assert_eq!(alg[1].as_str(), Some("xform|xv|.|"));
        assert_eq!(alg[2].as_str(), Some("xform|esf|Q|"));
    }

    #[test]
    fn test_chord_algebra_parsing_and_decomposition() {
        let rules = vec![
            "xform|6|5|".to_string(),
            "xform|y|t|".to_string(),
            "xform|u|r|".to_string(),
            "xform|i|e|".to_string(),
            "xform|o|w|".to_string(),
            "xform|p|q|".to_string(),
            "xform|h|g|".to_string(),
            "xform|j|f|".to_string(),
            "xform|k|d|".to_string(),
            "xform|l|s|".to_string(),
            "xform|;|a|".to_string(),
            "xform|n|b|".to_string(),
            "xform|m|v|".to_string(),
            "xform|,|c|".to_string(),
            "xform|\\.|x|".to_string(),
            "xform|/|z|".to_string(),
            // 码元映射
            "xform|xv|\\.|".to_string(),
            "xform|vw|W|".to_string(),
            "xform|cf|C|".to_string(),
            "xform|eg|I|".to_string(),
            "xform|esf|Q|".to_string(),
        ];

        let algebra = ChordAlgebra::from_rules(&rules);

        // 1. 左手单手前缀 `_`
        assert_eq!(algebra.decompose_code("_."), vec!["v", "x"]);
        assert_eq!(algebra.decompose_code("_v"), vec!["v"]);

        // 2. 右手单手前缀 `+` (单键映射)
        assert_eq!(algebra.decompose_code("+e"), vec!["i"]);
        assert_eq!(algebra.decompose_code("+r"), vec!["u"]);

        // 3. 右手单手前缀 `+` (并击码元镜像映射)
        // xv 镜像到右手 -> v 对应 m, x 对应 . -> [".", "m"]
        assert_eq!(algebra.decompose_code("+."), vec![".", "m"]);

        // 4. 双手并击 / 混打 (无前缀，双手并击交替左/右镜像)
        // 们 (aI) -> 左手 a + 右手 I (eg 镜像为 h i) -> ["a", "h", "i"]
        assert_eq!(algebra.decompose_code("aI"), vec!["a", "h", "i"]);
        // 是 (wCs) -> 左手 w + 右手 C (cf 镜像为 , j) + 第3码 s -> ["w", ",", "j", "s"]
        assert_eq!(algebra.decompose_code("wCs"), vec!["w", ",", "j", "s"]);
        // 到 (.Wd) -> 左手 . (v x) + 右手 W (vw 镜像为 m o) + 第3码 d -> ["v", "x", "m", "o", "d"]
        assert_eq!(algebra.decompose_code(".Wd"), vec!["v", "x", "m", "o", "d"]);
        assert_eq!(algebra.decompose_code("Q"), vec!["e", "f", "s"]);
    }

    #[test]
    fn test_scheme_dict_with_chord_algebra_integration() {
        let mut dict = SchemeDict::default();
        dict.add_entry("到", "_.");
        dict.add_entry("是", "wCs");
        dict.add_entry("们", "aI");

        let rules = vec![
            "xform|xv|\\.|".to_string(),
            "xform|cf|C|".to_string(),
            "xform|eg|I|".to_string(),
            "xform|j|f|".to_string(),
            "xform|,|c|".to_string(),
            "xform|h|g|".to_string(),
            "xform|i|e|".to_string(),
        ];
        dict.set_chord_algebra(ChordAlgebra::from_rules(&rules));

        assert_eq!(dict.decompose_code("_."), vec!["v", "x"]);
        assert_eq!(dict.decompose_code("aI"), vec!["a", "h", "i"]);
        assert_eq!(dict.decompose_code("wCs"), vec!["w", ",", "j", "s"]);

        let counts = dict.project_text_to_keys("到是");
        assert_eq!(counts.get("x"), Some(&1));
        assert_eq!(counts.get("v"), Some(&1));
        assert_eq!(counts.get("w"), Some(&1));
        assert_eq!(counts.get(","), Some(&1));
        assert_eq!(counts.get("j"), Some(&1));
        assert_eq!(counts.get("s"), Some(&1));
    }

    #[test]
    fn test_yoyo_pure_schema_live_integration() {
        // 候选路径：开发仓库与用户配置目录（~/.config/dazitui/schemes）均可能存放方案。
        let candidates = [
            "/home/jackwy/codes/rime/yoyo/rime/yoyo-pure.schema.yaml",
            "/home/jackwy/codes/rime/yoyo/yoyo-pure.schema.yaml",
            "/home/jackwy/.config/dazitui/schemes/yoyo-pure.schema.yaml",
        ];
        if let Some(path) = candidates.iter().find(|p| Path::new(p).exists()) {
            let schema_path = Path::new(path);
            let mut resolver = RimeSchemaResolver::new();
            let rules = resolver.resolve_chord_algebra(schema_path);
            assert!(!rules.is_empty(), "Rules should not be empty");

            let dict = SchemeDict::load_from_file(schema_path).expect("加载 yoyo-pure 方案");
            assert!(dict.chord_algebra().is_some());
            let algebra = dict.chord_algebra().unwrap();

            // yoyo-pure 使用「六脉神剑」指法：. 为 xz 并击，C 为 cx 并击，I 为 eq 镜像为 ip
            assert_eq!(algebra.decompose_code("_."), vec!["x", "z"]);
            assert_eq!(algebra.decompose_code("aI"), vec!["a", "i", "p"]);
            assert_eq!(algebra.decompose_code("wCs"), vec!["w", ",", ".", "s"]);
            assert!(dict.entry_count() > 1000);
            assert_eq!(dict.get_primary_code("到"), Some("_."));
            assert_eq!(dict.get_primary_code("们"), Some("aI"));
        }

        let km_candidates = [
            "/home/jackwy/codes/rime/yoyo/rime/yoyo-pure-km.schema.yaml",
            "/home/jackwy/codes/rime/yoyo/yoyo-pure-km.schema.yaml",
            "/home/jackwy/.config/dazitui/schemes/yoyo-pure-km.schema.yaml",
        ];
        if let Some(path) = km_candidates.iter().find(|p| Path::new(p).exists()) {
            let km_schema_path = Path::new(path);
            let dict = SchemeDict::load_from_file(km_schema_path).expect("加载 yoyo-pure-km 方案");
            assert!(dict.chord_algebra().is_some());
            let algebra = dict.chord_algebra().unwrap();

            // yoyo-pure-km 使用「空明拳」指法（来自 __include: yoyo:/空明拳 外部引用）：
            // . 为 xv 并击、I 为 eg 镜像为 hi、C 为 cf 并击、wCs 分解为 w,逗号,j,s。
            assert_eq!(algebra.decompose_code("_."), vec!["v", "x"]);
            assert_eq!(algebra.decompose_code("aI"), vec!["a", "h", "i"]);
            assert_eq!(algebra.decompose_code("wCs"), vec!["w", ",", "j", "s"]);
        }
    }

    #[test]
    fn test_resolve_chord_algebra_resolves_external_include() {
        // T08：__include: <prefix>:/<section> 跨文件引用应被解析，外部文件中的规则进入结果。
        // 构造最小复现：main.schema.yaml 的 algebra 通过 __include: inc:/target 引用 inc.schema.yaml。
        let dir = std::env::temp_dir().join(format!("dazitui_t08_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let main_path = dir.join("main.schema.yaml");
        let inc_path = dir.join("inc.schema.yaml");
        std::fs::write(
            &main_path,
            "schema:\n  name: t\nchord_composer:\n  algebra:\n    __patch:\n      - 指法\n指法:\n  __include: inc:/target\n",
        )
        .unwrap();
        std::fs::write(
            &inc_path,
            "target:\n  __append:\n    - xform|a|b|\n    - xform|c|d|\n",
        )
        .unwrap();

        let mut resolver = RimeSchemaResolver::new();
        let rules = resolver.resolve_chord_algebra(&main_path);

        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            rules.iter().any(|r| r == "xform|a|b|"),
            "应解析外部 include 的规则 xform|a|b|，得到: {:?}",
            rules
        );
        assert!(
            rules.iter().any(|r| r == "xform|c|d|"),
            "应解析外部 include 的规则 xform|c|d|，得到: {:?}",
            rules
        );
    }

    #[test]
    fn test_schema_name_extraction_and_resolution() {
        let temp_dir = std::env::temp_dir().join("dazitui_test_scheme");
        let _ = std::fs::create_dir_all(&temp_dir);
        let schema_file = temp_dir.join("demo.schema.yaml");
        let yaml_content = "schema:\n  name: \"演示方案·六脉\"\n  schema_id: demo\n\nchord_composer:\n  algebra:\n    - xform|xv|.|";
        std::fs::write(&schema_file, yaml_content).unwrap();

        assert_eq!(
            SchemeDict::extract_schema_name(&schema_file),
            Some("演示方案·六脉".to_string())
        );

        // 直接路径解析
        let mut custom = HashMap::new();
        let resolved = SchemeDict::resolve_scheme_path(schema_file.to_str().unwrap(), &custom);
        assert_eq!(resolved, Some(schema_file.clone()));

        // 自定义别名映射解析
        custom.insert(
            "my_demo".to_string(),
            schema_file.to_str().unwrap().to_string(),
        );
        let resolved_alias = SchemeDict::resolve_scheme_path("my_demo", &custom);
        assert_eq!(resolved_alias, Some(schema_file));
    }

    #[test]
    fn test_patch_flattened_keys_and_companion_dict_lookup() {
        let yaml = "__patch:\n  translator/dictionary: my-dict\n";
        let doc = parse_rime_yaml(yaml);
        assert_eq!(
            doc.get("__patch/translator/dictionary")
                .and_then(|v| v.as_str()),
            Some("my-dict")
        );
    }

    #[test]
    fn test_calculate_code_strokes_and_resolve() {
        assert_eq!(SchemeDict::calculate_code_strokes("_."), 1);
        assert_eq!(SchemeDict::calculate_code_strokes(".Wd"), 3);
        assert_eq!(SchemeDict::calculate_code_strokes("wCs"), 3);
        assert_eq!(SchemeDict::calculate_code_strokes("ggll"), 4);
        assert_eq!(SchemeDict::calculate_code_strokes("+e"), 1);
        assert_eq!(SchemeDict::calculate_code_strokes("+H"), 1);
        assert_eq!(SchemeDict::calculate_code_strokes("+H'"), 1);
        assert_eq!(SchemeDict::calculate_code_strokes(""), 0);

        let mut dict = SchemeDict::default();
        dict.add_entry("到", "_.");
        dict.add_entry("是", "wCs");
        dict.add_entry("们", "aI");
        dict.add_entry("怎么", "+H");
        dict.add_entry("我们", "+w");
        dict.add_entry("在", "_z");

        let rules = vec![
            "xform|y|t|".to_string(),
            "xform|u|r|".to_string(),
            "xform|i|e|".to_string(),
            "xform|o|w|".to_string(),
            "xform|p|q|".to_string(),
            "xform|h|g|".to_string(),
            "xform|j|f|".to_string(),
            "xform|,|c|".to_string(),
            "xform|;|a|".to_string(),
            "xform|ar|H|".to_string(),
            "xform|xv|\\.|".to_string(),
            "xform|cf|C|".to_string(),
            "xform|eg|I|".to_string(),
        ];
        dict.set_chord_algebra(ChordAlgebra::from_rules(&rules));

        // 1. 单字与词组反查
        let (strokes_zenme, keys_zenme) = dict.resolve_strokes_and_keys("怎么");
        assert_eq!(strokes_zenme, 1);
        assert_eq!(keys_zenme, vec![";", "u"]);

        let (strokes_men, keys_men) = dict.resolve_strokes_and_keys("们");
        assert_eq!(strokes_men, 2);
        assert_eq!(keys_men, vec!["a", "h", "i"]);

        let (strokes_dao, keys_dao) = dict.resolve_strokes_and_keys("到");
        assert_eq!(strokes_dao, 1);
        assert_eq!(keys_dao, vec!["v", "x"]);

        let (strokes_shi, keys_shi) = dict.resolve_strokes_and_keys("是");
        assert_eq!(strokes_shi, 3);
        assert_eq!(keys_shi, vec!["w", ",", "j", "s"]);

        // 2. 复合词句最大正向匹配（"我们" + "在"）
        let (strokes_combo, keys_combo) = dict.resolve_strokes_and_keys("我们在");
        assert_eq!(strokes_combo, 2);
        assert_eq!(keys_combo, vec!["o", "z"]);

        let (strokes_en, keys_en) = dict.resolve_strokes_and_keys("hello");
        assert_eq!(strokes_en, 5);
        assert_eq!(keys_en, vec!["h", "e", "l", "l", "o"]);
    }

    #[test]
    fn test_build_code_hints() {
        // T02：给定分词文本 + SchemeDict，产出每词「最少击数」最优编码提示。
        let tsv = "中国\tlgy\n中\tk\n国\tlgyi\n人民\twvww\n人\tw\n民\tnay\n中国人\tzhongguoren\n好\tvb\n好\tgood\n";
        let dict = SchemeDict::parse(tsv);

        let words: Vec<String> = ["中", "中国", "国民", "中国人", "人民", "好", "囧", "好x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let hints = dict.build_code_hints(&words);
        let get = |w: &str| hints.iter().find(|h| h.word == w).expect("应有该词提示");

        // 单字直接命中
        assert_eq!(get("中").code, "k");
        // 整词优先：中国 lgy(3) <= 中(1)+国(4)=5 → 取整词
        assert_eq!(get("中国").code, "lgy");
        assert_eq!(get("中国").strokes, 3);
        // 整词未登录、各字均登录 → 逐字拼接
        assert_eq!(get("国民").code, "lgyinay");
        // 整词击数更省时逐字：中国人 zhongguoren(12) > 逐字 6 → 拼接 klgyiw
        assert_eq!(get("中国人").code, "klgyiw");
        // 整词与逐字击数相等 → 取整词
        assert_eq!(get("人民").code, "wvww");
        // 多编码取最小击数：好 vb(2) < good(4)
        assert_eq!(get("好").code, "vb");
        // OOV：整词未登录且含未登录字 → 留空并标记 is_oov
        assert_eq!(get("囧").code, "");
        assert!(get("囧").is_oov);
        // 混合：已知字 + 未登录字 → 留空并标记 is_oov
        assert_eq!(get("好x").code, "");
        assert!(get("好x").is_oov);
    }

    #[test]
    fn build_code_hints_appends_commit_apostrophe_for_prefix_code() {
        // yoyo 双拼：某字词同时含「短码 vw」与「长码 vwah」且长码以短码为严格前缀
        // （文化 vw⊂vwah），则短码需键入 ' 提交该候选（次选），提示应显示 "vw'"。
        // 短码本身已是最优（击数最少），不影响择优；仅补 ' 提交符。
        let dict_str = "文化\tvw\t2924455\n文化\tvwah\t0\n遗产\tBGCy\t231136\n中\tk\t100\n";
        let dict = SchemeDict::parse(dict_str);

        let hints =
            dict.build_code_hints(&["文化".to_string(), "遗产".to_string(), "中".to_string()]);
        let get = |w: &str| hints.iter().find(|h| h.word == w).expect("应有该词提示");

        // 文化：短码 vw 是长码 vwah 的前缀 → 补 ' 提交符
        assert_eq!(get("文化").code, "vw'");
        // 遗产：BGCy 无更长前缀码 → 不补 '
        assert_eq!(get("遗产").code, "BGCy");
        // 中：单码 k 无前缀关系 → 不补 '
        assert_eq!(get("中").code, "k");
    }

    #[test]
    fn build_code_hints_prefers_jianma_shortest_over_full_chord() {
        // yoyo-pure 风格字典同时含「单手派生简码」(_/+ 前缀，逐键，击数最少) 与
        // 「双手并击形式」(无前缀、左右手混排，击数较多)。编码提示应优先显示简码
        // （击数最少的那个），无简码（如词语 4 码）才回退到并击/全码。
        let dict_str = "---\nname: yoyo-pure\n...\n\
的\t_d\t92123018\n的\td.O\t0\n\
是\t_w\t60632202\n是\twCs\t0\n\
有\t+e\t33869044\n有\teHy\t0\n\
就\t+s\t26406172\n就\tsE:\t0\n\
可以\txkhr\t0\n";
        // 并击方案：应用层 load_from_file 会载入 chord_algebra；单元夹具以 default 代数模拟。
        let mut dict = SchemeDict::parse(dict_str);
        dict.set_chord_algebra(ChordAlgebra::default());

        let words: Vec<String> = ["是", "有", "就", "可以"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let hints = dict.build_code_hints(&words);
        let get = |w: &str| hints.iter().find(|h| h.word == w).expect("应有该词提示");

        // 单字：简码（单手 1 击）优先于双手并击全码（3 击）
        assert_eq!(get("是").code, "_w", "应优先单手简码 _w 而非双手 wCs");
        // 有：简码 +e（1 击）优先于并击 eHy（3 击）
        assert_eq!(get("有").code, "+e", "应优先单手简码 +e 而非并击 eHy");
        // 就：简码 +s（1 击）优先于并击 sE:（3 击）
        assert_eq!(get("就").code, "+s", "应优先单手简码 +s 而非并击 sE:");
        // 词语 4 码（无更短简码）：直接显示
        assert_eq!(get("可以").code, "xkhr");
    }

    #[test]
    fn build_code_hints_phrase_uses_double_hand_form_not_single_hand_jianma() {
        // yoyo-pure 中 方 同时含单手简码 `+<`(1 击) 与双手形式 `<f`(2 击)；
        // 言 为双手码 `uy`。整词「方言」在词典中登录为 `<fuy`(4 击)。
        // 逐字分解若误用单手简码 `+<` 会得到 `+<uy`，剥前缀后变 `<uy` 且丢 `f`。
        // 正确行为：逐字分解应采用双手形式 `<f`，拼得 `<fuy`，与整词码一致。
        let dict_str = "---\nname: yoyo-pure\n...\n\
方言\t<fuy\t121039\n方\t+<\t2500808\n方\t<f\t0\n言\tuy\t481513\n";
        let mut dict = SchemeDict::parse(dict_str);
        dict.set_chord_algebra(ChordAlgebra::default());

        let hints =
            dict.build_code_hints(&["方言".to_string(), "方".to_string(), "言".to_string()]);
        let get = |w: &str| hints.iter().find(|h| h.word == w).expect("应有该词提示");

        // 整词已登录：直接显示词典整词码 <fuy（而非退化混合码 <uy）
        assert_eq!(get("方言").code, "<fuy", "方言应显示整词码 <fuy");
        // 单字仍优先其单手简码（词组语境之外）
        assert_eq!(get("方").code, "+<", "单字方应优先单手简码 +<");
        assert_eq!(get("言").code, "uy");
    }

    #[test]
    fn build_code_hints_jianma_is_shortest_code_tiebreak_keeps_two_hand() {
        // 当简码与并击形式击数相同（都为 1 击）时，保留无前缀的双手并击形式作为提示，
        // 避免展示带手区修饰符的派生串。
        let dict_str = "---\nname: yoyo-pure\n...\n\
山\t_a\t100\n山\ta\t0\n";
        let mut dict = SchemeDict::parse(dict_str);
        dict.set_chord_algebra(ChordAlgebra::default());
        let hints = dict.build_code_hints(&["山".to_string()]);
        assert_eq!(hints[0].code, "a", "击数相同应保留无前缀双手形式 a");
    }

    #[test]
    fn build_code_hints_prefers_space_chord_brief() {
        // yoyo-pure-km 空格并击简词（% 前缀）一击上屏：应优先于更长并击/全码，
        // 且击数记为 1，显示带 % 前缀的规范码（渲染层去皮并加空格标记）。
        let dict_str = "---\nname: yoyo-pure\n...\n\
这种\t%_v\t273350\n这种\tzkwi\t0\n";
        let mut dict = SchemeDict::parse(dict_str);
        dict.set_chord_algebra(ChordAlgebra::default());
        let hints = dict.build_code_hints(&["这种".to_string()]);
        assert_eq!(hints[0].code, "%_v", "应优先空格并击简词 %_v");
        assert_eq!(hints[0].strokes, 1, "空格并击简词击数应为 1");
    }

    #[test]
    fn build_code_hints_space_chord_brief_wins_over_single_hand_jianma() {
        // 同一字词同时存在单手简码（_/+ 前缀，无空格）与空格并击简词（% 前缀）时，
        // 词提优先展示空格并击简词（% 为最优先 brief）。
        let dict_str = "---\nname: yoyo-pure\n...\n\
可以\t_v\t100\n可以\t%_v\t0\n";
        let mut dict = SchemeDict::parse(dict_str);
        dict.set_chord_algebra(ChordAlgebra::default());
        let hints = dict.build_code_hints(&["可以".to_string()]);
        assert_eq!(
            hints[0].code, "%_v",
            "应优先空格并击简词 %_v 而非单手简码 _v"
        );
    }

    #[test]
    fn calculate_code_strokes_space_chord_is_one() {
        // 空格并击简词（% 前缀）一律记 1 击，不按码元数累加。
        assert_eq!(SchemeDict::calculate_code_strokes("%_v"), 1);
        assert_eq!(SchemeDict::calculate_code_strokes("%+X"), 1);
        assert_eq!(SchemeDict::calculate_code_strokes("%XY"), 1);
    }

    #[test]
    fn calculate_code_strokes_filters_chord_terminator() {
        // 空明码式并击终止符 `=` 应被过滤（与 `-` 一致），不计入击数。
        // 注意：纯并击方案的「整码=1并击」由 code_strokes/pure_chord 负责，
        // 此处仅验证静态方法在回退路径下不会把 `=` 错算成独立一击。
        assert_eq!(SchemeDict::calculate_code_strokes("a="), 1);
        assert_eq!(SchemeDict::calculate_code_strokes("y="), 1);
        // 无 `=` 的多字符码（如非纯并击方案的逐码元计数）仍按字符数计。
        assert_eq!(SchemeDict::calculate_code_strokes("Ab"), 2);
    }

    #[test]
    fn kongming_pure_chord_counts_one_stroke_per_code() {
        // 空明码为纯并击方案：每条命中编码（无论字符长度）对应 1 次并击 = 1 击。
        // schema 通过 `xform|^\S{3,}$||` 删除长码，约束所有可达编码为单次并击。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_pure_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        // 最小复现：含长码删除规则的 chord_composer.algebra + 空明码式编码：
        // 单字（a= / Ab / U-）、双字词（雨夜 YJyY）、四字词/成语（逼宫 bGCw）、长词（长词句 AACGs）。
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(
            &dict,
            "啊\ta=\n艾\tAb\n是\tU-\n雨夜\tYJyY\n逼宫\tbGCw\n长词句\tAACGs\n",
        )
        .unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        assert!(
            loaded.pure_chord,
            "含长码删除规则应判定为纯并击（pure_chord=true）"
        );

        // 单键并击 a= ：a 与 `=` 同按 = 1 并击 = 1 击。
        let (s_ah, _) = loaded.resolve_strokes_and_keys("啊");
        assert_eq!(s_ah, 1, "单键并击 a= 应计 1 击");
        // 双键并击 Ab ：A 与 b 同按 = 1 并击 = 1 击。
        let (s_ai, _) = loaded.resolve_strokes_and_keys("艾");
        assert_eq!(s_ai, 1, "双键并击 Ab 应计 1 击");
        // U- 整码（2 键并击）亦为 1 击。
        let (s_shi, _) = loaded.resolve_strokes_and_keys("是");
        assert_eq!(s_shi, 1, "U- 应计 1 击");

        // 双字词 YJyY ：两声韵并击 = 2 击（此前被误算为 1 击导致高打词率下码长腰斩为 0.5）。
        let (s_yuye, _) = loaded.resolve_strokes_and_keys("雨夜");
        assert_eq!(s_yuye, 2, "两字词 YJyY 应计 2 并击");

        // 四字词/成语 bGCw ：两声韵并击 = 2 击。
        let (s_bigong, _) = loaded.resolve_strokes_and_keys("逼宫");
        assert_eq!(s_bigong, 2, "成语 bGCw 应计 2 并击");

        // 长词 AACGs (5码元) 应计 3 并击。
        let (s_long, _) = loaded.resolve_strokes_and_keys("长词句");
        assert_eq!(s_long, 3, "5码元长词 AACGs 应计 3 并击");

        // 复合文本未命中整词时按贪心最长匹配累加：两字 = 2 击。
        let (s_combo, _) = loaded.resolve_strokes_and_keys("啊艾");
        assert_eq!(s_combo, 2, "两字未命中整词时应计 2 并击");

        // 码长口径校验：单字 + 打词场景综合验证。
        // "啊"(1击) + "艾"(1击) + "雨夜"(2击) = 4 个字，共 4 击，码长 1.0（修复前雨夜被算成 1 击导致码长跌至 0.75 / 0.5）。
        let mut session = Session::new("啊艾雨夜");
        session.type_text_with_strokes_at("啊", s_ah, Duration::from_secs(1));
        session.type_text_with_strokes_at("艾", s_ai, Duration::from_secs(2));
        session.type_text_with_strokes_at("雨夜", s_yuye, Duration::from_secs(3));
        let stats = session.finish(Duration::from_secs(3));
        assert_eq!(stats.total_strokes, 4, "总击数应为 4 击（1+1+2）");
        assert_eq!(stats.key_length, 1.0, "打词场景下空明码码长应稳定在 1.0 左右");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_pure_chord_preserves_rank_and_appends_number() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_rank_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 重码组：测试(首选，权重1000) 与 侧视(次选/2选，权重900)，编码均为 oc (1并击)
        // 佳人(2选，编码 YJyY，2并击)
        fs::write(
            &dict,
            "测试\toc\t1000\n侧视\toc\t900\n雨夜\tYJyY\t1000\n佳人\tYJyY\t800\n",
        )
        .unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        assert!(loaded.pure_chord, "应为纯并击方案");

        // 首选词：rank=1，无后缀数字，strokes=1
        let hints = loaded.build_code_hints(&["测试".to_string(), "侧视".to_string(), "佳人".to_string()]);
        assert_eq!(hints[0].word, "测试");
        assert_eq!(hints[0].code, "oc");
        assert_eq!(hints[0].rank, 1);
        assert_eq!(hints[0].strokes, 1);

        // 次选词（侧视）：rank=2，追加 2，strokes = 1 + 1 = 2 击（物理并击 1 击 + 数字键 1 击）
        assert_eq!(hints[1].word, "侧视");
        assert_eq!(hints[1].code, "oc2");
        assert_eq!(hints[1].rank, 2);
        assert_eq!(hints[1].strokes, 2);

        // 次选词（佳人）：rank=2，追加 2，strokes = 2 + 1 = 3 击（物理并击 2 击 + 数字键 1 击）
        assert_eq!(hints[2].word, "佳人");
        assert_eq!(hints[2].code, "YJyY2");
        assert_eq!(hints[2].rank, 2);
        assert_eq!(hints[2].strokes, 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_1hit_word_preferred_over_1hit_chars() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_1hit_pref_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 词库含「中国」(Uz, 1击) 与单字「中」(f)、「国」(g)。
        // 虽然「中」和「国」各自都是一击字，但「中国」本身是一击词(1击)，绝不能降级为 f g (2击)。
        fs::write(&dict, "中国\tUz\t1000\n中\tf=\t5000\n国\tg=\t4000\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["中国".to_string()]);
        assert_eq!(hints[0].word, "中国");
        assert_eq!(hints[0].code, "Uz", "一击词应绝对优先于逐字一击字提示");
        assert_eq!(hints[0].strokes, 1, "一击词应为 1 击");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_all_1hit_chars_word_uses_spaced_hint() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_all_1hit_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 按键最少原则：完全由一击字组成的多字词，若整词码击数不劣于逐字一击（此处持平 2 击），
        // 优先展示整词码；单字「中」恒展示一击指法 "f"。
        // 「好人」词库码 HRHR (2击) 与逐字 h r (2击) 持平 → 整词码 "HRHR"；
        // 「大地」同理 DNRN (2击) 持平逐字 d a (2击) → "DNRN"；「中」→ "f"。
        fs::write(&dict, "好人\tHRHR\t500\n大地\tDNRN\t500\n中\tf=\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["好人".to_string(), "大地".to_string(), "中".to_string()]);
        assert_eq!(hints[0].word, "好人");
        assert_eq!(hints[0].code, "HRHR", "全一击字多字词整词码击数不劣时优先整词码");
        assert_eq!(hints[0].strokes, 2);

        assert_eq!(hints[1].word, "大地");
        assert_eq!(hints[1].code, "DNRN", "全一击字多字词整词码击数不劣时优先整词码");
        assert_eq!(hints[1].strokes, 2);

        assert_eq!(hints[2].word, "中");
        assert_eq!(hints[2].code, "f", "单字一击字词提应转译为标准一击字指法");
        assert_eq!(hints[2].strokes, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_oov_all_1hit_chars_uses_spaced_hint() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_oov_1hit_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 「好人」未收录整词码，但两字均为一击字，回退为空格分隔的一击字词提。
        fs::write(&dict, "好\tf=\t500\n人\t=r\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["好人".to_string()]);
        assert_eq!(hints[0].code, "h r", "未收录整词码时应回退逐字一击字词提");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_all_1hit_idiom_uses_spaced_hint() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_idiom_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 四字成语「大地上部」在词库中为 4 字符并击码 ddsg (2击)；
        // 「大」(d)、「地」(a)、「上」(s)、「部」(b) 全是一击字，逐字 d a s b 需 4 击，
        // 整词码 ddsg 仅 2 击，更少 → 优先整词码 "ddsg"。
        fs::write(&dict, "大地上部\tddsg\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["大地上部".to_string()]);
        assert_eq!(hints[0].word, "大地上部");
        assert_eq!(hints[0].code, "ddsg", "四字全一击字词整词码更少时应优先整词码");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_per_char_only_when_fewer_than_word_code() {
        // 按键最少原则：逐字一击码仅在「严格少于整词码击数」时才采用；
        // 整词码更少或持平时一律优先整词码（多字词优先打词）。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_minstroke_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 「好人」词库码为超长 6 字符 abcdef（3 击），逐字 h r 仅 2 击 → 逐字更少 → "h r"；
        // 「大地上部」词库码 ddsg（2 击），逐字 d a s b 需 4 击 → 整词码更少 → "ddsg"。
        fs::write(&dict, "好人\tabcdef\t500\n大地上部\tddsg\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["好人".to_string(), "大地上部".to_string()]);
        assert_eq!(hints[0].code, "h r", "整词码比逐字一击更长时应回退逐字一击码");
        assert_eq!(hints[0].strokes, 2);
        assert_eq!(hints[1].code, "ddsg", "整词码比逐字一击更短时优先整词码");
        assert_eq!(hints[1].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_digit_ending_code_counts_one_chord() {
        // 空明码码元本身含 7/8/9/0，不能把码尾数字误判为选重键；报复 S7 应为 1 击而非 2 击。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_digit_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "报复\tS7\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["报复".to_string()]);
        assert_eq!(hints[0].code, "S7");
        assert_eq!(hints[0].strokes, 1, "码尾 7 是码元，S7 应计 1 击");
        assert_eq!(hints[0].rank, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_unselectable_rank_skipped() {
        // 并击字母表占用 7/8/9/0 后，位次 8 无法用数字键选重；应跳过该码改用次优可行码。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_rank7_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  alphabet: \"abcdefghijklmnopqrstuvwxyz7890\"\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 8 个词共用 oc：target 权重最低，位次 8（不可选）；另有 2 击码 YJyY 为首选。
        fs::write(
            &dict,
            "甲一\toc\t1000\n乙二\toc\t900\n丙三\toc\t800\n丁四\toc\t700\n\
             戊五\toc\t600\n己六\toc\t500\n庚七\toc\t400\n测试\toc\t300\n测试\tYJyY\t300\n",
        )
        .unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        assert_eq!(loaded.max_select_rank, 6, "7/8/9/0 被并击占用后最大可选位次为 6");
        let hints = loaded.build_code_hints(&["测试".to_string()]);
        assert_eq!(hints[0].code, "YJyY", "位次 8 不可选时应改用可行的整词码");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_dict_1hit_char_outside_static_table() {
        // 静态表外的字只要词库确有一击码，也应参与一击字转译；逻辑码 f= / =d 应展示为实际按键。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_extra1hit_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        // 「龘」不在静态一击字表，但词库给出一击码 Zg；「好」在表中为 h。
        // 「龘好」未收录整词码时，回退逐字一击字转译，表外字使用词库一击码。
        fs::write(&dict, "龘\tZg\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["龘好".to_string()]);
        assert_eq!(hints[0].code, "Zg h", "表外一击字应使用词库一击码");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_all_1hit_word_prefers_word_code_on_tie() {
        // 完全由一击字组成的多字词「看到」= 看(k) + 到(e)，逐字 k e 为 2 击；
        // 词库整词码 YHDh 同为 2 击，按键最少原则下持平优先整词码 → "YHDh"。
        // 同时旧静态一击词表「看到 ;K」已易主给「之后」，整词码路径天然规避误用。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_stale_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "之后\t;K\t500\n看到\tYHDh\t500\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["看到".to_string()]);
        assert_eq!(hints[0].code, "YHDh", "全一击字多字词整词码击数不劣时优先整词码");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_schemes_multi_prefers_first_dir() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("dazitui_multi_{}", std::process::id()));
        let a = base.join("a");
        let b = base.join("b");
        let _ = fs::create_dir_all(&a);
        let _ = fs::create_dir_all(&b);
        fs::write(a.join("km.schema.yaml"), "schema:\n  name: A\n  schema_id: km\n").unwrap();
        fs::write(b.join("km.schema.yaml"), "schema:\n  name: B\n  schema_id: km\n").unwrap();
        let found = discover_schemes_multi(&[a.clone(), b.clone()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, a.join("km.schema.yaml"), "同 id 应以先出现的目录为准");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_kongming_subword_dp_splits_word_prefix_and_tail() {
        // 「注意力是」整词未收录：按最少按键切分为「注意力」(ZCyl，2 击) + 「是」(1 击) = 3 击，
        // 而非四字逐字一击的 4 击。同时「注意」(!b，1 击) + 「力是」(l,ss，2 击) 亦为 3 击，
        // 同分时应选「靠前段更长、段数更少」的切分，即 注意力 + 是。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_dp_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "注意力\tZCyl\t1000\n注意\t!b\t1000\n力是\tl,ss\t1000\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["注意力是".to_string()]);
        assert_eq!(
            hints[0].code, "ZCyl s",
            "未收录整词时应按最少按键切分为「注意力」+「是」"
        );
        assert_eq!(hints[0].strokes, 3, "2 击（注意力）+ 1 击（是）= 3 击");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_subword_dp_word_plus_char() {
        // 「没有任何的」：整词未收录，但前缀是 1 击词（没有任何 *'），后缀单字「的」为 1 击字
        // → 切分为 `*' d`，共 2 击；逐字全码需 5 击以上。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_dp2_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "没有任何\t*'\t1000\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["没有任何的".to_string()]);
        assert_eq!(hints[0].code, "*' d", "1 击词 + 1 击字应切开提示");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kongming_subword_dp_does_not_break_whole_word_priority() {
        // 回归：整词码与「可切分方案」同击数时仍优先整词（段数更少），不因 DP 反而拆词。
        // 「注意到」整词码 ZCy!（2 击）与「注意」(!b, 1 击) + 「到」(1 击) 同为 2 击 → 保留整词码。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_km_dp3_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("km.schema.yaml");
        let dict = dir.join("km.dict.yaml");
        let schema_content = "schema:\n  name: 空明码测试\n  schema_id: km\ntranslator:\n  dictionary: km\nchord_composer:\n  algebra:\n    - xform|a|b|\n    - xform|^\\S{3,}$||\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "注意到\tZCy!\t1000\n注意\t!b\t1000\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载空明码测试方案");
        let hints = loaded.build_code_hints(&["注意到".to_string()]);
        assert_eq!(hints[0].code, "ZCy!", "同击数时优先整词，不应降级为逐段提示");
        assert_eq!(hints[0].strokes, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn word_first_hint_prefers_simple_word_then_word_then_chars() {
        // 虎词整句：简词 > 词语 > 少选重 > 单字。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_wf_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("tigress_lm.schema.yaml");
        let dict = dir.join("tigress_lm.codes.txt");
        let schema_content = "schema:\n  name: 虎词整句\n  schema_id: tigress_lm\nspeller:\n  alphabet: \"abcdefghijklmnopqrstuvwxyz;'\"\ntranslator:\n  dictionary: tigress_lm\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(
            &dict,
            "我\tt\n我们\tt\n你\tn\n现在\tn\n现在\tneng\n测\tc\n试\ts\n测试\tcshi\n",
        )
        .unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载虎词整句测试方案");
        let hints = loaded.build_code_hints(&[
            "我们".to_string(),
            "现在".to_string(),
            "测试".to_string(),
            "我你".to_string(),
        ]);
        // 我们/现在的简词均为 1 码，但位次是 2 → 用分号选重，仍优先于全码。
        assert_eq!(hints[0].code, "t;");
        assert_eq!(hints[0].rank, 2);
        assert_eq!(hints[1].code, "n;");
        assert_eq!(hints[1].rank, 2);
        // 无简词但有四码整词：整词优先于更短的单字连续码。
        assert_eq!(hints[2].code, "cshi\u{2423}");
        assert_eq!(hints[2].strokes, 5);
        // 没有整词条：退回单字连续码。
        assert_eq!(hints[3].code, "tn\u{2423}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_sentence_hint_keeps_shortest_path() {
        // 回归：非「虎词」的整句方案（原虎整句）仍按最少击数，不因整词存在而强制用词。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_wf_reg_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("tiger_sentence.schema.yaml");
        let dict = dir.join("tiger_sentence.codes.txt");
        let schema_content = "schema:\n  name: 虎整句\n  schema_id: tiger_sentence\nspeller:\n  alphabet: \"abcdefghijklmnopqrstuvwxyz;'\"\ntranslator:\n  dictionary: tiger_sentence\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "测\tc\n试\ts\n测试\tcshi\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载虎整句测试方案");
        let hints = loaded.build_code_hints(&["测试".to_string()]);
        assert_eq!(hints[0].code, "cs\u{2423}", "原虎整句仍取击数最少的连续码");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_pure_chord_scheme_keeps_per_codeunit_counting() {
        // yoyo-pure-km 等非纯并击方案：每个逻辑码元计 1 击，且不会被误判为 pure_chord。
        // 用自带长码规则缺失的 schema 验证回退行为。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_np_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let schema = dir.join("yp.schema.yaml");
        let dict = dir.join("yp.dict.yaml");
        // 无长码删除规则，不应判定为纯并击。
        let schema_content = "schema:\n  name: 非纯并击\n  schema_id: yp\ntranslator:\n  dictionary: yp\nchord_composer:\n  algebra:\n    - xform|abcdef|Z|\n";
        fs::write(&schema, schema_content).unwrap();
        fs::write(&dict, "是\twCs\n").unwrap();

        let loaded = SchemeDict::load_from_file(&schema).expect("加载非纯并击方案");
        assert!(
            !loaded.pure_chord,
            "无长码删除规则不应判定为纯并击"
        );
        // 多码元编码仍按码元数计击（wCs = w + C + s = 3 击）。
        let (s, _) = loaded.resolve_strokes_and_keys("是");
        assert_eq!(s, 3, "非纯并击方案 wCs 应计 3 击");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scheme_info_display_label() {
        let info = SchemeInfo {
            id: "yoyo-pure".to_string(),
            display_name: "麓鸣纯形·六脉".to_string(),
            path: PathBuf::from("/x/yoyo-pure.schema.yaml"),
        };
        assert_eq!(info.display_label(), "麓鸣纯形·六脉 (yoyo-pure)");
    }

    #[test]
    fn discover_schemes_excludes_config_and_patch_files() {
        // T83：临时目录含「真方案 + 配置文件 + patch 文件 + dict 文件」，
        // discover_schemes 只返回含顶层 schema/name 的真·输入方案。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_discover_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 真方案 A（schema/name 缩进形式）
        let a = dir.join("yoyo-pure.schema.yaml");
        fs::write(&a, "schema:\n  name: 麓鸣纯形·六脉\nschema_id: yoyo-pure\n").unwrap();
        // 真方案 B（schema/name 扁平形式）
        let b = dir.join("kongmingma.schema.yaml");
        fs::write(&b, "schema/name: 空明码\n").unwrap();

        // 配置文件：.yaml 非 .schema.yaml —— 即便含 schema/name 也应被后缀过滤排除
        let cfg = dir.join("default.yaml");
        fs::write(&cfg, "schema/name: 默认\n").unwrap();
        let weasel = dir.join("weasel.yaml");
        fs::write(&weasel, "schema:\n  name: 小狼毫\n").unwrap();
        // patch / 片段：.schema.yaml 但无 schema/name
        let patch = dir.join("yoyo.schema.yaml");
        fs::write(&patch, "__patch:\n  translator/dictionary: yoyo\n").unwrap();
        // 普通词典不算 schema
        let dict = dir.join("yoyo-pure.dict.yaml");
        fs::write(&dict, "---\nname: yoyo-pure\n...\n\n我\tq\n").unwrap();

        let schemes = discover_schemes(&dir);
        let ids: Vec<&str> = schemes.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["kongmingma", "yoyo-pure"],
            "只应发现两个真方案，按 id 排序"
        );

        // SchemeInfo 字段正确
        let yoyo = schemes.iter().find(|s| s.id == "yoyo-pure").unwrap();
        assert_eq!(yoyo.display_name, "麓鸣纯形·六脉");
        assert_eq!(yoyo.path, a);
        assert_eq!(yoyo.display_label(), "麓鸣纯形·六脉 (yoyo-pure)");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_schemes_live_real_fcitx5_matches_expected() {
        // T83：对真实 ~/.local/share/fcitx5/rime 实跑核对，避免 yoyo.yaml 等被漏判或误收。
        // 仅当本机存在 fcitx5/rime 目录时实跑，避免无环境时 CI 报错。
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".local")
                    .join("share")
            });
        let rime_dir = data_home.join("fcitx5").join("rime");
        if !rime_dir.exists() {
            return;
        }
        let schemes = discover_schemes(&rime_dir);
        let ids: Vec<&str> = schemes.iter().map(|s| s.id.as_str()).collect();

        // 已知确定性子集：若磁盘上存在对应 schema 文件，则必须被发现
        for expected in ["yoyo-pure", "kongmingma", "english", "yoyo-yx"] {
            if rime_dir.join(format!("{expected}.schema.yaml")).exists() {
                assert!(
                    ids.contains(&expected),
                    "应发现真实方案 {expected}，实际发现: {ids:?}"
                );
            }
        }
        // 绝不应把配置文件误收为方案
        for forbidden in [
            "default",
            "weasel",
            "symbols",
            "punctuation",
            "user",
            "installation",
            "key_bindings",
            "yoyo",
        ] {
            assert!(
                !ids.contains(&forbidden),
                "不应把配置文件 {forbidden} 误收为方案，实际: {ids:?}"
            );
        }
        if rime_dir.join("yoyo-pure.schema.yaml").exists() {
            assert!(
                schemes.len() >= 13,
                "至少应发现 13 个真实方案，实际 {} 个: {ids:?}",
                schemes.len()
            );
        }
        // 每个发现的方案都必须带展示名且路径存在
        for s in &schemes {
            assert!(!s.display_name.is_empty(), "方案 {} 缺少展示名", s.id);
            assert!(s.path.exists(), "方案 {} 的 schema 路径不存在", s.id);
        }
    }

    #[test]
    fn resolve_scheme_path_via_discovery_prefers_discovered_then_custom() {
        // T85：id 解析优先级——发现结果精确匹配 > 自定义映射 > 旧式多目录解析。
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dazitui_resolve_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let schema = dir.join("yoyo-pure.schema.yaml");
        fs::write(&schema, "schema:\n  name: 麓鸣纯形·六脉\n").unwrap();
        let custom_file = dir.join("my-custom.schema.yaml");
        fs::write(&custom_file, "schema:\n  name: 自定义\n").unwrap();

        let discovered = discover_schemes(&dir);
        let mut custom = HashMap::new();
        custom.insert(
            "my-custom".to_string(),
            custom_file.to_string_lossy().into_owned(),
        );

        // 1. 发现结果精确匹配
        assert_eq!(
            resolve_scheme_path_via_discovery("yoyo-pure", &discovered, &custom),
            Some(schema.clone())
        );
        // 2. 自定义映射
        assert_eq!(
            resolve_scheme_path_via_discovery("my-custom", &discovered, &custom),
            Some(custom_file.clone())
        );
        // 3. 空 id 返回 None
        assert_eq!(
            resolve_scheme_path_via_discovery("", &discovered, &custom),
            None
        );
        // 4. 未知 id 回退旧式解析（可能 None，不应 panic）
        let _ = resolve_scheme_path_via_discovery("does-not-exist", &discovered, &custom);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_default_rime_data_dir_cross_platform() {
        use std::ffi::OsString;

        // 1. Windows: 优先 APPDATA/Rime
        let env_win = |k: &str| match k {
            "APPDATA" => Some(OsString::from("C:\\Users\\alice\\AppData\\Roaming")),
            "USERPROFILE" => Some(OsString::from("C:\\Users\\alice")),
            _ => None,
        };
        assert_eq!(
            default_rime_data_dir_from(env_win, true, false).to_string_lossy().replace('/', "\\"),
            "C:\\Users\\alice\\AppData\\Roaming\\Rime"
        );

        // 2. macOS: ~/Library/Rime
        let env_mac = |k: &str| match k {
            "HOME" => Some(OsString::from("/Users/alice")),
            _ => None,
        };
        assert_eq!(
            default_rime_data_dir_from(env_mac, false, true),
            PathBuf::from("/Users/alice/Library/Rime")
        );

        // 3. Linux: XDG_DATA_HOME/fcitx5/rime
        let env_linux = |k: &str| match k {
            "XDG_DATA_HOME" => Some(OsString::from("/home/alice/.local/share")),
            "HOME" => Some(OsString::from("/home/alice")),
            _ => None,
        };
        assert_eq!(
            default_rime_data_dir_from(env_linux, false, false),
            PathBuf::from("/home/alice/.local/share/fcitx5/rime")
        );
    }

    #[test]
    fn test_four_auto_commit_scheme_strokes_and_keys() {
        let mut dict = SchemeDict::default();
        dict.set_four_auto_commit(true);
        dict.add_entry("我", "t");
        dict.add_entry("做", "jc");
        dict.add_entry("完", "wmp");
        dict.add_entry("结果", "igqe");
        dict.add_entry("一个人", "fjjr/");

        // 1码: t + Space -> 2
        assert_eq!(dict.code_strokes("t"), 2);
        assert_eq!(dict.decompose_code("t"), vec!["t", "Space"]);

        // 2码: jc + Space -> 3
        assert_eq!(dict.code_strokes("jc"), 3);
        assert_eq!(dict.decompose_code("jc"), vec!["j", "c", "Space"]);

        // 3码: wmp + Space -> 4
        assert_eq!(dict.code_strokes("wmp"), 4);
        assert_eq!(dict.decompose_code("wmp"), vec!["w", "m", "p", "Space"]);

        // 4码: igqe -> 4 (无空格)
        assert_eq!(dict.code_strokes("igqe"), 4);
        assert_eq!(dict.decompose_code("igqe"), vec!["i", "g", "q", "e"]);

        // 5码引导简词: fjjr/ -> 5 (包含 '/')
        assert_eq!(dict.code_strokes("fjjr/"), 5);
        assert_eq!(dict.decompose_code("fjjr/"), vec!["f", "j", "j", "r", "/"]);

        // resolve_strokes_and_keys 复合匹配
        let (strokes, keys) = dict.resolve_strokes_and_keys("做完结果");
        assert_eq!(strokes, 3 + 4 + 4);
        assert_eq!(keys, vec!["j", "c", "Space", "w", "m", "p", "Space", "i", "g", "q", "e"]);
    }

}
