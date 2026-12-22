use crate::config::{self, Config, OptionDefault, OptionKind, OptionSpec};
use crate::render::format_duration;
use crate::verbs::{self, VerbId, VerbSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Verb,
    Option,
    Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub value: String,
    pub canonical: String,
    pub kind: CandidateKind,
    pub usage: String,
    pub summary: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub candidates: Vec<Candidate>,
    pub replace_start: usize,
    pub replace_end: usize,
    pub append_space: bool,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupLine {
    pub text: String,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct CompletionState {
    pub completion: Completion,
    pub selected: usize,
    pub selection_applied: bool,
    pub token_start: usize,
    pub token_end: usize,
}

fn token_bounds(buffer: &str) -> (usize, &str, &str) {
    let end = buffer.len();
    let trailing_ws = buffer
        .chars()
        .last()
        .map(|c| c.is_whitespace())
        .unwrap_or(false);
    if trailing_ws {
        (end, "", buffer)
    } else {
        let start = buffer
            .rfind(char::is_whitespace)
            .map(|i| i + 1)
            .unwrap_or(0);
        (start, &buffer[start..], &buffer[..start])
    }
}

fn verb_candidate(spec: &'static VerbSpec, value: &str, is_alias: bool) -> Candidate {
    let summary = if is_alias {
        format!("{} (alias of {})", spec.summary, spec.name)
    } else {
        spec.summary.to_string()
    };
    let detail = if is_alias {
        format!(
            "{} = {}  {}  {}",
            value, spec.name, spec.usage, spec.summary
        )
    } else {
        format!("{}  {}", spec.usage, spec.summary)
    };
    Candidate {
        value: value.to_string(),
        canonical: spec.name.to_string(),
        kind: CandidateKind::Verb,
        usage: spec.usage.to_string(),
        summary,
        detail,
    }
}

fn option_current_value(config: &Config, spec: &OptionSpec) -> String {
    config::format_option(config, spec.name)
        .and_then(|text| text.split_once(" = ").map(|(_, value)| value.to_string()))
        .unwrap_or_default()
}

fn option_default_value(spec: &OptionSpec) -> String {
    match spec.default {
        OptionDefault::Bool(true) => "on".to_string(),
        OptionDefault::Bool(false) => "off".to_string(),
        OptionDefault::DurationMs(ms) => format_duration(ms),
    }
}

fn option_kind_label(kind: OptionKind) -> &'static str {
    match kind {
        OptionKind::Bool => "bool",
        OptionKind::Duration => "duration",
    }
}

fn option_candidate(config: &Config, spec: &OptionSpec) -> Candidate {
    let current = option_current_value(config, spec);
    let default = option_default_value(spec);
    let kind = option_kind_label(spec.kind);
    Candidate {
        value: spec.name.to_string(),
        canonical: spec.name.to_string(),
        kind: CandidateKind::Option,
        usage: kind.to_string(),
        summary: format!(
            "{} (current {}, default {})",
            spec.summary, current, default
        ),
        detail: format!(
            "{} = {}  ({}, default {})  {}",
            spec.name, current, kind, default, spec.summary
        ),
    }
}

pub fn complete_command(buffer: &str, config: &Config) -> Completion {
    let (token_start, current, before) = token_bounds(buffer);
    let tokens: Vec<&str> = before.split_whitespace().collect();
    let mut candidates = Vec::new();
    let mut hint = None;
    let mut append_space = false;

    if tokens.is_empty() {
        // 第一词:colon-enabled verb 规范名与别名,按注册表顺序
        for spec in verbs::VERBS.iter().filter(|spec| spec.colon_enabled) {
            if spec.name.starts_with(current) {
                candidates.push(verb_candidate(spec, spec.name, false));
            }
            for alias in spec.aliases {
                if alias.starts_with(current) {
                    candidates.push(verb_candidate(spec, alias, true));
                }
            }
        }
        append_space = true;
        if !current.is_empty() {
            if let Some(spec) = verbs::lookup_colon(current) {
                hint = Some(if spec.name == current {
                    format!("{}  {}", spec.usage, spec.summary)
                } else {
                    format!(
                        "{} = {}  {}  {}",
                        current, spec.name, spec.usage, spec.summary
                    )
                });
            }
        }
    } else if tokens[0] == "set" {
        match tokens.len() {
            1 => {
                // 第二词:option 名
                for spec in config::OPTION_SPECS {
                    if spec.name.starts_with(current) {
                        candidates.push(option_candidate(config, spec));
                    }
                }
                append_space = true;
                if let Some(spec) = config::option_spec(current) {
                    hint = Some(option_candidate(config, spec).detail);
                }
            }
            _ => {
                let option = tokens[1];
                if let Some(spec) = config::option_spec(option) {
                    let current_value = option_current_value(config, spec);
                    let default = option_default_value(spec);
                    match spec.kind {
                        OptionKind::Bool => {
                            hint = Some(format!(
                                "{} = on | off  (bool, current {}, default {})",
                                option, current_value, default
                            ));
                            if tokens.len() == 2 {
                                append_space = false;
                                for (value, summary) in [
                                    ("on", "enable (same as true)"),
                                    ("off", "disable (same as false)"),
                                ] {
                                    if value.starts_with(current) {
                                        candidates.push(Candidate {
                                            value: value.to_string(),
                                            canonical: value.to_string(),
                                            kind: CandidateKind::Value,
                                            usage: "bool".to_string(),
                                            summary: summary.to_string(),
                                            detail: format!(
                                                "{} = {}  (bool, current {}, default {})  accepts true/false/on/off",
                                                option, value, current_value, default
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                        OptionKind::Duration => {
                            hint = Some(format!(
                                "{} = {}  (duration, e.g. 0.001s)",
                                option, current_value
                            ));
                        }
                    }
                }
            }
        }
    } else if tokens[0] == "export-video" || tokens[0] == "export-frame" {
        if let Some(spec) = verbs::lookup_colon(tokens[0]) {
            hint = Some(format!("{}  {}", spec.usage, spec.summary));
        }
        if current.starts_with('-') {
            let options: &[(&str, &str)] = if tokens[0] == "export-video" {
                &[
                    ("--speed", "<factor>  Export speed override"),
                    ("--crop", "<col,row,cols,rows>  Export crop override"),
                ]
            } else {
                &[("--crop", "<col,row,cols,rows>  Export crop override")]
            };
            append_space = true;
            for &(flag, detail) in options {
                if !flag.starts_with(current)
                    || tokens.iter().skip(1).any(|token| *token == flag)
                {
                    continue;
                }
                let (usage, summary) = detail.split_once("  ").unwrap_or((detail, ""));
                candidates.push(Candidate {
                    value: flag.to_string(),
                    canonical: flag.to_string(),
                    kind: CandidateKind::Value,
                    usage: usage.to_string(),
                    summary: summary.to_string(),
                    detail: format!("{} {}", flag, detail),
                });
            }
        }
    } else if let Some(spec) = verbs::lookup_colon(tokens[0]) {
        if spec.id != VerbId::Set {
            hint = Some(format!("{}  {}", spec.usage, spec.summary));
        }
    }

    Completion {
        candidates,
        replace_start: token_start,
        replace_end: buffer.len(),
        append_space,
        hint,
    }
}

pub fn longest_common_prefix<'a>(values: impl Iterator<Item = &'a str>) -> String {
    let mut values = values;
    let Some(first) = values.next() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.chars().collect();
    for value in values {
        let chars: Vec<char> = value.chars().collect();
        let mut keep = 0;
        while keep < prefix.len() && keep < chars.len() && prefix[keep] == chars[keep] {
            keep += 1;
        }
        prefix.truncate(keep);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

impl CompletionState {
    pub fn new(completion: Completion) -> CompletionState {
        let token_start = completion.replace_start;
        let token_end = completion.replace_end;
        CompletionState {
            completion,
            selected: 0,
            selection_applied: false,
            token_start,
            token_end,
        }
    }

    #[allow(dead_code)]
    pub fn from_buffer(buffer: &str, config: &Config) -> CompletionState {
        CompletionState::new(complete_command(buffer, config))
    }

    pub fn popup_visible(&self) -> bool {
        !self.completion.candidates.is_empty() || self.completion.hint.is_some()
    }

    pub fn selected_candidate(&self) -> Option<&Candidate> {
        self.completion.candidates.get(self.selected)
    }

    pub fn apply_selected(&mut self, buffer: &mut String) {
        let Some(candidate) = self.completion.candidates.get(self.selected) else {
            return;
        };
        let value = candidate.value.clone();
        let replacement = if self.completion.append_space {
            format!("{} ", value)
        } else {
            value
        };
        let start = self.token_start.min(buffer.len());
        let end = self.token_end.min(buffer.len());
        if start <= end && buffer.is_char_boundary(start) && buffer.is_char_boundary(end) {
            buffer.replace_range(start..end, &replacement);
            self.token_start = start;
            self.token_end = start + replacement.len();
            self.selection_applied = true;
        }
    }

    pub fn apply_lcp(&mut self, buffer: &mut String) {
        if self.completion.candidates.len() <= 1 {
            return;
        }
        let lcp = longest_common_prefix(
            self.completion
                .candidates
                .iter()
                .map(|candidate| candidate.value.as_str()),
        );
        let start = self.token_start.min(buffer.len());
        let end = self.token_end.min(buffer.len());
        if start <= end && buffer.is_char_boundary(start) && buffer.is_char_boundary(end) {
            buffer.replace_range(start..end, &lcp);
            self.token_start = start;
            self.token_end = start + lcp.len();
        }
        self.selected = 0;
        self.selection_applied = false;
    }

    pub fn cycle_and_apply(&mut self, buffer: &mut String, reverse: bool) {
        let len = self.completion.candidates.len();
        if len == 0 {
            return;
        }
        if !self.selection_applied {
            if reverse {
                self.selected = len - 1;
            }
        } else if reverse {
            self.selected = (self.selected + len - 1) % len;
        } else {
            self.selected = (self.selected + 1) % len;
        }
        self.apply_selected(buffer);
    }

    pub fn should_transition(&self) -> bool {
        self.selection_applied
            && self
                .selected_candidate()
                .map(|candidate| {
                    candidate.kind == CandidateKind::Option
                        || (candidate.kind == CandidateKind::Verb && candidate.canonical == "set")
                })
                .unwrap_or(false)
    }

    pub fn refresh(&mut self, buffer: &str, config: &Config) {
        let previous_value = self
            .selected_candidate()
            .map(|candidate| candidate.value.clone());
        let replacement = complete_command(buffer, config);
        self.selected = previous_value
            .and_then(|value| {
                replacement
                    .candidates
                    .iter()
                    .position(|candidate| candidate.value == value)
            })
            .unwrap_or(0);
        self.token_start = replacement.replace_start;
        self.token_end = replacement.replace_end;
        self.completion = replacement;
        self.selection_applied = false;
    }

    pub fn popup_lines(&self, max_lines: usize) -> Vec<PopupLine> {
        if max_lines == 0 {
            return Vec::new();
        }
        let limit = max_lines.min(8);
        let detail = self
            .selected_candidate()
            .map(|candidate| candidate.detail.clone())
            .or_else(|| self.completion.hint.clone());

        if self.completion.candidates.is_empty() {
            return detail
                .into_iter()
                .map(|text| PopupLine {
                    text,
                    selected: false,
                })
                .take(limit)
                .collect();
        }

        let reserve_detail = usize::from(detail.is_some() && limit >= 2);
        let window = limit - reserve_detail;
        let len = self.completion.candidates.len();
        let mut start = if self.selected < window {
            0
        } else {
            self.selected + 1 - window
        };
        if start + window > len {
            start = len.saturating_sub(window);
        }
        let end = (start + window).min(len);
        let mut lines: Vec<PopupLine> = (start..end)
            .map(|index| {
                let candidate = &self.completion.candidates[index];
                PopupLine {
                    text: format!("{}    {}", candidate.value, candidate.summary),
                    selected: index == self.selected,
                }
            })
            .collect();
        if reserve_detail == 1 {
            if let Some(text) = detail {
                lines.push(PopupLine {
                    text,
                    selected: false,
                });
            }
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(completion: &Completion) -> Vec<&str> {
        completion
            .candidates
            .iter()
            .map(|c| c.value.as_str())
            .collect()
    }

    #[test]
    fn first_token_lists_colon_verbs_and_aliases_in_order() {
        let config = Config::default();
        let all = complete_command("", &config);
        let names = values(&all);
        assert_eq!(names[0], "seek-forward");
        assert_eq!(names[1], "seek-back");
        assert!(names.contains(&"w"));
        assert!(names.contains(&"q"));
        assert!(names.contains(&"wq"));
        assert!(names.contains(&"next"));
        assert!(names.contains(&"prev"));
        assert_eq!(names.last(), Some(&"speed"));
        assert!(!names.contains(&"play-toggle"));

        let filtered = complete_command("se", &config);
        assert_eq!(
            values(&filtered),
            vec![
                "seek-forward",
                "seek-back",
                "search-next",
                "search-prev",
                "seek",
                "set"
            ]
        );
        assert_eq!(filtered.replace_start, 0);
        assert_eq!(filtered.replace_end, 2);
        assert!(filtered.append_space);
        let speed = complete_command("sp", &config);
        assert_eq!(values(&speed), vec!["speed"]);
    }

    #[test]
    fn new_colon_commands_and_export_options_have_candidates_and_hints() {
        let config = Config::default();
        let all_completion = complete_command("", &config);
        let all = values(&all_completion);
        for name in [
            "crop",
            "seek",
            "delete",
            "cut",
            "export-video",
            "export-frame",
            "export-cancel",
        ] {
            assert!(all.contains(&name), "missing {}", name);
        }
        assert_eq!(values(&complete_command("cr", &config)), vec!["crop"]);
        assert_eq!(values(&complete_command("de", &config)), vec!["delete"]);
        assert_eq!(values(&complete_command("cu", &config)), vec!["cut"]);
        assert_eq!(
            values(&complete_command("export-", &config)),
            vec!["export-video", "export-frame", "export-cancel"]
        );
        for buffer in [
            "crop ",
            "crop 1,2,3,4",
            "seek ",
            "delete ",
            "cut ",
            "export-frame ",
            "export-video ",
        ] {
            let completion = complete_command(buffer, &config);
            assert!(
                completion.hint.is_some(),
                "missing hint for {}",
                buffer
            );
        }
        let video_opts = complete_command("export-video --", &config);
        assert_eq!(values(&video_opts), vec!["--speed", "--crop"]);
        assert!(video_opts.hint.as_deref().unwrap().contains("--crop"));
        assert!(video_opts.hint.as_deref().unwrap().contains("--speed"));
        assert!(complete_command("export-video --cr", &config)
            .hint
            .as_deref()
            .unwrap()
            .contains("--crop"));
        assert_eq!(
            values(&complete_command("export-frame --", &config)),
            vec!["--crop"]
        );
        assert_eq!(
            values(&complete_command("export-video --speed 2 --", &config)),
            vec!["--crop"]
        );
    }

    #[test]
    fn set_options_and_values() {
        let config = Config::default();
        let opts = complete_command("set ", &config);
        assert!(opts.candidates.is_empty());
        assert!(opts.hint.is_none());

        let filtered = complete_command("set smart_", &config);
        assert!(filtered.candidates.is_empty());
        assert!(filtered.hint.is_none());

        let unknown = complete_command("set smart_seek ", &config);
        assert!(unknown.candidates.is_empty());
        assert!(unknown.hint.is_none());

        let verb = complete_command("seek-forward ", &config);
        assert!(verb.candidates.is_empty());
        assert_eq!(
            verb.hint.as_deref(),
            Some("seek-forward [count]  Seek forward by count gaps")
        );

        let frame = complete_command("frame-next ", &config);
        assert!(frame.candidates.is_empty());
        assert_eq!(
            frame.hint.as_deref(),
            Some("frame-next [count]  Move forward count frames")
        );

        let zzz = complete_command("zzz", &config);
        assert!(zzz.candidates.is_empty());
        assert!(zzz.hint.is_none());
    }

    #[test]
    fn tab_state_unique_lcp_cycle_and_refresh() {
        let config = Config::default();

        // 唯一候选:w + 空格
        let completion = complete_command("w", &config);
        assert_eq!(values(&completion), vec!["write", "w", "write-quit", "wq"]);
        // 更具体前缀得到别名唯一候选
        let unique = complete_command("qu", &config);
        assert_eq!(values(&unique), vec!["quit"]);
        let mut state = CompletionState::new(unique);
        let mut buffer = "qu".to_string();
        state.apply_selected(&mut buffer);
        assert_eq!(buffer, "quit ");

        // 多候选取 LCP,下一次 Tab 应用第一个,之后循环
        let multi = complete_command("gap-", &config);
        assert_eq!(values(&multi), vec!["gap-up", "gap-down"]);
        let lcp = longest_common_prefix(multi.candidates.iter().map(|c| c.value.as_str()));
        assert_eq!(lcp, "gap-");
        let mut state = CompletionState::new(multi);
        let mut buffer = "gap-".to_string();
        assert!(!state.selection_applied);
        state.apply_selected(&mut buffer);
        assert_eq!(buffer, "gap-up ");
        assert_eq!(state.selected, 0);
        state.selected = (state.selected + 1) % state.completion.candidates.len();
        state.apply_selected(&mut buffer);
        assert_eq!(buffer, "gap-down ");
        state.selected = (state.selected + 1) % state.completion.candidates.len();
        state.apply_selected(&mut buffer);
        assert_eq!(buffer, "gap-up ");

        // 刷新保留仍匹配的选中项
        let verbs = complete_command("se", &config);
        let mut state = CompletionState::new(verbs);
        state.selected = 1;
        state.refresh("se", &config);
        assert_eq!(state.selected, 1);

        // 编辑后候选失去匹配时选中项回到第一个
        state.refresh("search-", &config);
        assert_eq!(state.selected, 0);
        state.refresh("zzz", &config);
        assert!(state.completion.candidates.is_empty());
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn popup_lines_window_and_detail() {
        let config = Config::default();
        let completion = complete_command("", &config);
        let mut state = CompletionState::new(completion);
        state.selected = 0;
        let lines = state.popup_lines(8);
        assert_eq!(lines.len(), 8);
        assert!(lines[0].selected);
        assert!(!lines[1].selected);
        assert!(lines.last().unwrap().text.contains("Seek forward"));

        state.selected = 5;
        let lines = state.popup_lines(4);
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().any(|line| line.selected));
        assert!(lines[2].selected);
        assert!(lines[2].text.contains("gap-up"));

        // 候选列表空时只显示 hint 一行
        let hint_only = CompletionState::from_buffer("seek-forward ", &config);
        let lines = hint_only.popup_lines(8);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.contains("count gaps"));
        assert!(hint_only.popup_lines(0).is_empty());
    }

    #[test]
    fn candidate_metadata_uses_registries() {
        let config = Config::default();
        let write = complete_command("write", &config);
        let candidate = &write.candidates[0];
        assert_eq!(candidate.canonical, "write");
        assert_eq!(candidate.kind, CandidateKind::Verb);
        assert!(candidate.usage.contains("write"));

        let alias = complete_command("wq", &config);
        let candidate = &alias.candidates[0];
        assert_eq!(candidate.value, "wq");
        assert_eq!(candidate.canonical, "write-quit");
        assert!(candidate.detail.contains("write-quit"));

        let opt = complete_command("set smart_seek_margin", &config);
        assert!(opt.candidates.is_empty());
        assert!(opt.hint.is_none());
    }
}
