#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerbId {
    SeekForward,
    SeekBack,
    GapUp,
    GapDown,
    PlayToggle,
    VisualToggle,
    CutSelection,
    Undo,
    Redo,
    SearchPrompt,
    SearchNext,
    SearchPrev,
    CommandPrompt,
    Write,
    Quit,
    WriteQuit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountMode {
    MultiplyGap,
    Steps,
    RepeatMatches,
    RepeatTimes,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Space,
    CtrlR,
    Esc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyContext {
    Normal,
    Visual,
}

pub struct VerbSpec {
    pub id: VerbId,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub normal_keys: &'static [Key],
    pub visual_keys: &'static [Key],
    pub count_mode: CountMode,
    pub colon_enabled: bool,
    #[allow(dead_code)]
    pub summary: &'static str,
}

pub const VERBS: &[VerbSpec] = &[
    VerbSpec {
        id: VerbId::SeekForward,
        name: "seek-forward",
        aliases: &[],
        normal_keys: &[Key::Char('l')],
        visual_keys: &[Key::Char('l')],
        count_mode: CountMode::MultiplyGap,
        colon_enabled: true,
        summary: "Seek forward by count gaps",
    },
    VerbSpec {
        id: VerbId::SeekBack,
        name: "seek-back",
        aliases: &[],
        normal_keys: &[Key::Char('h')],
        visual_keys: &[Key::Char('h')],
        count_mode: CountMode::MultiplyGap,
        colon_enabled: true,
        summary: "Seek backward by count gaps",
    },
    VerbSpec {
        id: VerbId::GapUp,
        name: "gap-up",
        aliases: &[],
        normal_keys: &[Key::Char('k')],
        visual_keys: &[Key::Char('k')],
        count_mode: CountMode::Steps,
        colon_enabled: true,
        summary: "Move gap up the base ladder by count steps",
    },
    VerbSpec {
        id: VerbId::GapDown,
        name: "gap-down",
        aliases: &[],
        normal_keys: &[Key::Char('j')],
        visual_keys: &[Key::Char('j')],
        count_mode: CountMode::Steps,
        colon_enabled: true,
        summary: "Move gap down the base ladder by count steps",
    },
    VerbSpec {
        id: VerbId::PlayToggle,
        name: "play-toggle",
        aliases: &[],
        normal_keys: &[Key::Space],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        summary: "Play or pause",
    },
    VerbSpec {
        id: VerbId::VisualToggle,
        name: "visual-toggle",
        aliases: &[],
        normal_keys: &[Key::Char('v')],
        visual_keys: &[Key::Char('v'), Key::Esc],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        summary: "Enter or leave visual mode",
    },
    VerbSpec {
        id: VerbId::CutSelection,
        name: "cut-selection",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[Key::Char('d')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        summary: "Cut the selected time range",
    },
    VerbSpec {
        id: VerbId::Undo,
        name: "undo",
        aliases: &[],
        normal_keys: &[Key::Char('u')],
        visual_keys: &[],
        count_mode: CountMode::RepeatTimes,
        colon_enabled: true,
        summary: "Undo the last cut count times",
    },
    VerbSpec {
        id: VerbId::Redo,
        name: "redo",
        aliases: &[],
        normal_keys: &[Key::CtrlR],
        visual_keys: &[],
        count_mode: CountMode::RepeatTimes,
        colon_enabled: true,
        summary: "Redo count cuts",
    },
    VerbSpec {
        id: VerbId::SearchPrompt,
        name: "search-prompt",
        aliases: &[],
        normal_keys: &[Key::Char('/')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        summary: "Open the search prompt",
    },
    VerbSpec {
        id: VerbId::SearchNext,
        name: "search-next",
        aliases: &["next"],
        normal_keys: &[Key::Char('n')],
        visual_keys: &[],
        count_mode: CountMode::RepeatMatches,
        colon_enabled: true,
        summary: "Move forward count search hits",
    },
    VerbSpec {
        id: VerbId::SearchPrev,
        name: "search-prev",
        aliases: &["prev"],
        normal_keys: &[Key::Char('N')],
        visual_keys: &[],
        count_mode: CountMode::RepeatMatches,
        colon_enabled: true,
        summary: "Move backward count search hits",
    },
    VerbSpec {
        id: VerbId::CommandPrompt,
        name: "command-prompt",
        aliases: &[],
        normal_keys: &[Key::Char(':')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        summary: "Open the command prompt",
    },
    VerbSpec {
        id: VerbId::Write,
        name: "write",
        aliases: &["w"],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        summary: "Save the current timeline",
    },
    VerbSpec {
        id: VerbId::Quit,
        name: "quit",
        aliases: &["q"],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        summary: "Quit without saving",
    },
    VerbSpec {
        id: VerbId::WriteQuit,
        name: "write-quit",
        aliases: &["wq"],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        summary: "Save and quit",
    },
];

#[allow(dead_code)]
pub fn spec(id: VerbId) -> &'static VerbSpec {
    VERBS
        .iter()
        .find(|spec| spec.id == id)
        .expect("verb id present in registry")
}

pub fn lookup_key(context: KeyContext, key: Key) -> Option<VerbId> {
    VERBS.iter().find_map(|spec| {
        let keys = match context {
            KeyContext::Normal => spec.normal_keys,
            KeyContext::Visual => spec.visual_keys,
        };
        if keys.contains(&key) {
            Some(spec.id)
        } else {
            None
        }
    })
}

pub fn lookup_colon(name: &str) -> Option<&'static VerbSpec> {
    VERBS.iter().find(|spec| {
        spec.colon_enabled && (spec.name == name || spec.aliases.contains(&name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_entries_have_unique_names_ids_aliases_and_keys() {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut aliases = HashSet::new();
        for spec in VERBS {
            assert!(ids.insert(format!("{:?}", spec.id)));
            assert!(names.insert(spec.name));
            assert!(!spec.summary.is_empty());
            for alias in spec.aliases {
                assert!(aliases.insert(*alias), "duplicate alias {}", alias);
                assert!(!names.contains(alias) || *alias == spec.name);
            }
        }

        let mut normal = HashSet::new();
        let mut visual = HashSet::new();
        for spec in VERBS {
            for &key in spec.normal_keys {
                assert!(
                    normal.insert(format!("{:?}", key)),
                    "duplicate normal key {:?}",
                    key
                );
            }
            for &key in spec.visual_keys {
                assert!(
                    visual.insert(format!("{:?}", key)),
                    "duplicate visual key {:?}",
                    key
                );
            }
        }
    }

    #[test]
    fn key_lookup_and_colon_aliases() {
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('l')),
            Some(VerbId::SeekForward)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('d')),
            Some(VerbId::CutSelection)
        );
        assert_eq!(lookup_key(KeyContext::Normal, Key::Char('d')), None);
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('/')),
            None
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('n')),
            None
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Esc),
            Some(VerbId::VisualToggle)
        );

        assert_eq!(lookup_colon("w").unwrap().id, VerbId::Write);
        assert_eq!(lookup_colon("write").unwrap().id, VerbId::Write);
        assert_eq!(lookup_colon("next").unwrap().id, VerbId::SearchNext);
        assert_eq!(lookup_colon("prev").unwrap().id, VerbId::SearchPrev);
        assert!(lookup_colon("play-toggle").is_none());
        assert!(lookup_colon("visual-toggle").is_none());
    }

    #[test]
    fn count_modes_match_contract() {
        let expected = [
            (VerbId::SeekForward, CountMode::MultiplyGap),
            (VerbId::SeekBack, CountMode::MultiplyGap),
            (VerbId::GapUp, CountMode::Steps),
            (VerbId::GapDown, CountMode::Steps),
            (VerbId::PlayToggle, CountMode::Ignore),
            (VerbId::VisualToggle, CountMode::Ignore),
            (VerbId::CutSelection, CountMode::Ignore),
            (VerbId::Undo, CountMode::RepeatTimes),
            (VerbId::Redo, CountMode::RepeatTimes),
            (VerbId::SearchPrompt, CountMode::Ignore),
            (VerbId::SearchNext, CountMode::RepeatMatches),
            (VerbId::SearchPrev, CountMode::RepeatMatches),
            (VerbId::CommandPrompt, CountMode::Ignore),
            (VerbId::Write, CountMode::Ignore),
            (VerbId::Quit, CountMode::Ignore),
            (VerbId::WriteQuit, CountMode::Ignore),
        ];
        for (id, mode) in expected {
            assert_eq!(spec(id).count_mode, mode);
        }
    }
}
