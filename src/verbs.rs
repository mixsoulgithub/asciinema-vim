#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerbId {
    SeekForward,
    SeekBack,
    FrameNext,
    FramePrev,
    FrameEnd,
    QuickExport,
    CropBox,
    GapUp,
    GapDown,
    PlayToggle,
    InfoToggle,
    SpeedUp,
    SpeedDown,
    Speed,
    VisualToggle,
    DeleteSelection,
    CutSelection,
    YankSelection,
    PasteInsert,
    PasteOverwrite,
    Undo,
    Redo,
    SearchPrompt,
    SearchNext,
    SearchPrev,
    CommandPrompt,
    GotoStart,
    GotoEnd,
    GotoPercent,
    Write,
    Quit,
    WriteQuit,
    Crop,
    Seek,
    DeleteRange,
    CutRange,
    ExportVideo,
    ExportFrame,
    ExportCancel,
    Set,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountMode {
    MultiplyGap,
    Frames,
    Steps,
    RepeatMatches,
    RepeatTimes,
    Percent,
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
    pub usage: &'static str,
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
        usage: "seek-forward [count]",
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
        usage: "seek-back [count]",
        summary: "Seek backward by count gaps",
    },
    VerbSpec {
        id: VerbId::FrameNext,
        name: "frame-next",
        aliases: &[],
        normal_keys: &[Key::Char('w')],
        visual_keys: &[Key::Char('w')],
        count_mode: CountMode::Frames,
        colon_enabled: true,
        usage: "frame-next [count]",
        summary: "Move forward count frames",
    },
    VerbSpec {
        id: VerbId::FramePrev,
        name: "frame-prev",
        aliases: &[],
        normal_keys: &[Key::Char('b')],
        visual_keys: &[Key::Char('b')],
        count_mode: CountMode::Frames,
        colon_enabled: true,
        usage: "frame-prev [count]",
        summary: "Move backward count frames",
    },
    VerbSpec {
        id: VerbId::FrameEnd,
        name: "frame-end",
        aliases: &[],
        normal_keys: &[Key::Char('e')],
        visual_keys: &[Key::Char('e')],
        count_mode: CountMode::Frames,
        colon_enabled: true,
        usage: "frame-end [count]",
        summary: "Move to the end of the frame count frames ahead",
    },
    VerbSpec {
        id: VerbId::QuickExport,
        name: "quick-export",
        aliases: &[],
        normal_keys: &[Key::Char('E')],
        visual_keys: &[Key::Char('E')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "quick-export",
        summary: "Export the current frame or Visual selection next to the cast",
    },
    VerbSpec {
        id: VerbId::CropBox,
        name: "crop-box",
        aliases: &[],
        normal_keys: &[Key::Char('c')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "crop-box",
        summary: "Draw a cell-aligned export crop box",
    },
    VerbSpec {
        id: VerbId::GapUp,
        name: "gap-up",
        aliases: &[],
        normal_keys: &[Key::Char('k')],
        visual_keys: &[Key::Char('k')],
        count_mode: CountMode::Steps,
        colon_enabled: true,
        usage: "gap-up [count]",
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
        usage: "gap-down [count]",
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
        usage: "play-toggle",
        summary: "Play or pause",
    },
    VerbSpec {
        id: VerbId::InfoToggle,
        name: "info-toggle",
        aliases: &[],
        normal_keys: &[Key::Char('i')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "info-toggle",
        summary: "Toggle the frame statistics HUD",
    },
    VerbSpec {
        id: VerbId::SpeedUp,
        name: "speed-up",
        aliases: &[],
        normal_keys: &[Key::Char(']')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "speed-up",
        summary: "Increase playback speed one ladder step",
    },
    VerbSpec {
        id: VerbId::SpeedDown,
        name: "speed-down",
        aliases: &[],
        normal_keys: &[Key::Char('[')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "speed-down",
        summary: "Decrease playback speed one ladder step",
    },
    VerbSpec {
        id: VerbId::VisualToggle,
        name: "visual-toggle",
        aliases: &[],
        normal_keys: &[Key::Char('v')],
        visual_keys: &[Key::Char('v'), Key::Esc],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "visual-toggle",
        summary: "Enter or leave visual mode",
    },
    VerbSpec {
        id: VerbId::DeleteSelection,
        name: "delete-selection",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[Key::Char('d')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "delete-selection",
        summary: "Delete the selected time range leaving a blank gap",
    },
    VerbSpec {
        id: VerbId::CutSelection,
        name: "cut-selection",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[Key::Char('D')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "cut-selection",
        summary: "Cut and compress the selected time range",
    },
    VerbSpec {
        id: VerbId::YankSelection,
        name: "yank-selection",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[Key::Char('y')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "yank-selection",
        summary: "Yank the selected time range into the session register",
    },
    VerbSpec {
        id: VerbId::PasteInsert,
        name: "paste-insert",
        aliases: &[],
        normal_keys: &[Key::Char('p')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "paste-insert",
        summary: "Insert the yanked segment at the current time",
    },
    VerbSpec {
        id: VerbId::PasteOverwrite,
        name: "paste-overwrite",
        aliases: &[],
        normal_keys: &[Key::Char('P')],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "paste-overwrite",
        summary: "Overwrite the timeline from the current time with the yanked segment",
    },
    VerbSpec {
        id: VerbId::Undo,
        name: "undo",
        aliases: &[],
        normal_keys: &[Key::Char('u')],
        visual_keys: &[],
        count_mode: CountMode::RepeatTimes,
        colon_enabled: true,
        usage: "undo [count]",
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
        usage: "redo [count]",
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
        usage: "search-prompt",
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
        usage: "search-next [count]",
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
        usage: "search-prev [count]",
        summary: "Move backward count search hits",
    },
    VerbSpec {
        id: VerbId::CommandPrompt,
        name: "command-prompt",
        aliases: &[],
        normal_keys: &[Key::Char(':')],
        visual_keys: &[Key::Char(':')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "command-prompt",
        summary: "Open the command prompt",
    },
    VerbSpec {
        id: VerbId::GotoStart,
        name: "goto-start",
        aliases: &[],
        normal_keys: &[Key::Char('g')],
        visual_keys: &[Key::Char('g')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "goto-start",
        summary: "Go to the beginning (gg)",
    },
    VerbSpec {
        id: VerbId::GotoEnd,
        name: "goto-end",
        aliases: &[],
        normal_keys: &[Key::Char('G')],
        visual_keys: &[Key::Char('G')],
        count_mode: CountMode::Ignore,
        colon_enabled: false,
        usage: "goto-end",
        summary: "Go to the end of the timeline",
    },
    VerbSpec {
        id: VerbId::GotoPercent,
        name: "goto-percent",
        aliases: &[],
        normal_keys: &[Key::Char('%')],
        visual_keys: &[Key::Char('%')],
        count_mode: CountMode::Percent,
        colon_enabled: false,
        usage: "goto-percent",
        summary: "Jump to count percent of the timeline",
    },
    VerbSpec {
        id: VerbId::Write,
        name: "write",
        aliases: &["w"],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "write",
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
        usage: "quit",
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
        usage: "write-quit",
        summary: "Save and quit",
    },
    VerbSpec {
        id: VerbId::Crop,
        name: "crop",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "crop [col,row,cols,rows|clear]",
        summary: "Query, set, or clear the active crop",
    },
    VerbSpec {
        id: VerbId::Seek,
        name: "seek",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "seek <time>",
        summary: "Seek and pause at an absolute time",
    },
    VerbSpec {
        id: VerbId::DeleteRange,
        name: "delete",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "delete <from> <to>",
        summary: "Delete a time range leaving a blank gap",
    },
    VerbSpec {
        id: VerbId::CutRange,
        name: "cut",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "cut <from> <to>",
        summary: "Cut and compress a time range",
    },
    VerbSpec {
        id: VerbId::ExportVideo,
        name: "export-video",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "export-video [--speed <factor>] [--crop <col,row,cols,rows>] <path>",
        summary: "Export current tab or Visual selection to video",
    },
    VerbSpec {
        id: VerbId::ExportFrame,
        name: "export-frame",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "export-frame [--crop <col,row,cols,rows>] <path>",
        summary: "Export current frame to an image",
    },
    VerbSpec {
        id: VerbId::ExportCancel,
        name: "export-cancel",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "export-cancel",
        summary: "Cancel the active background export",
    },
    VerbSpec {
        id: VerbId::Set,
        name: "set",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "set [option [value]]",
        summary: "Query or set a runtime option",
    },
    VerbSpec {
        id: VerbId::Speed,
        name: "speed",
        aliases: &[],
        normal_keys: &[],
        visual_keys: &[],
        count_mode: CountMode::Ignore,
        colon_enabled: true,
        usage: "speed [factor]",
        summary: "Query or set playback speed (0.1..=16)",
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
    VERBS
        .iter()
        .find(|spec| spec.colon_enabled && (spec.name == name || spec.aliases.contains(&name)))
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
            Some(VerbId::DeleteSelection)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('D')),
            Some(VerbId::CutSelection)
        );
        assert_eq!(lookup_key(KeyContext::Normal, Key::Char('d')), None);
        assert_eq!(lookup_key(KeyContext::Normal, Key::Char('D')), None);
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('y')),
            Some(VerbId::YankSelection)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('p')),
            Some(VerbId::PasteInsert)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('P')),
            Some(VerbId::PasteOverwrite)
        );
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('p')), None);
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('P')), None);
        assert_eq!(lookup_key(KeyContext::Normal, Key::Char('y')), None);
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('/')), None);
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('n')), None);
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Esc),
            Some(VerbId::VisualToggle)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('g')),
            Some(VerbId::GotoStart)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('G')),
            Some(VerbId::GotoEnd)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('w')),
            Some(VerbId::FrameNext)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('w')),
            Some(VerbId::FrameNext)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('b')),
            Some(VerbId::FramePrev)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('b')),
            Some(VerbId::FramePrev)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('e')),
            Some(VerbId::FrameEnd)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('e')),
            Some(VerbId::FrameEnd)
        );
        assert_eq!(lookup_key(KeyContext::Normal, Key::Char('W')), None);
        assert_eq!(lookup_key(KeyContext::Normal, Key::Char('B')), None);
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('E')),
            Some(VerbId::QuickExport)
        );
        assert_eq!(
            lookup_key(KeyContext::Visual, Key::Char('E')),
            Some(VerbId::QuickExport)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('%')),
            Some(VerbId::GotoPercent)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('i')),
            Some(VerbId::InfoToggle)
        );
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('i')), None);
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char(']')),
            Some(VerbId::SpeedUp)
        );
        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('[')),
            Some(VerbId::SpeedDown)
        );
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char(']')), None);
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('[')), None);

        assert_eq!(
            lookup_key(KeyContext::Normal, Key::Char('c')),
            Some(VerbId::CropBox)
        );
        assert_eq!(lookup_key(KeyContext::Visual, Key::Char('c')), None);
        assert!(lookup_colon("crop-box").is_none());
        assert_eq!(lookup_colon("crop").unwrap().id, VerbId::Crop);
        assert_eq!(lookup_colon("seek").unwrap().id, VerbId::Seek);
        assert_eq!(lookup_colon("delete").unwrap().id, VerbId::DeleteRange);
        assert_eq!(lookup_colon("cut").unwrap().id, VerbId::CutRange);
        assert_eq!(lookup_colon("export-video").unwrap().id, VerbId::ExportVideo);
        assert_eq!(lookup_colon("export-frame").unwrap().id, VerbId::ExportFrame);
        assert_eq!(lookup_colon("export-cancel").unwrap().id, VerbId::ExportCancel);
        assert_eq!(lookup_colon("speed").unwrap().id, VerbId::Speed);
        assert!(lookup_colon("info-toggle").is_none());
        assert!(lookup_colon("speed-up").is_none());
        assert!(lookup_colon("speed-down").is_none());
        assert_eq!(lookup_colon("w").unwrap().id, VerbId::Write);
        assert_eq!(lookup_colon("write").unwrap().id, VerbId::Write);
        assert_eq!(lookup_colon("next").unwrap().id, VerbId::SearchNext);
        assert_eq!(lookup_colon("prev").unwrap().id, VerbId::SearchPrev);
        assert!(lookup_colon("play-toggle").is_none());
        assert!(lookup_colon("visual-toggle").is_none());
        assert!(lookup_colon("quick-export").is_none());
    }

    #[test]
    fn count_modes_match_contract() {
        let expected = [
            (VerbId::SeekForward, CountMode::MultiplyGap),
            (VerbId::SeekBack, CountMode::MultiplyGap),
            (VerbId::FrameNext, CountMode::Frames),
            (VerbId::FramePrev, CountMode::Frames),
            (VerbId::FrameEnd, CountMode::Frames),
            (VerbId::QuickExport, CountMode::Ignore),
            (VerbId::CropBox, CountMode::Ignore),
            (VerbId::GapUp, CountMode::Steps),
            (VerbId::GapDown, CountMode::Steps),
            (VerbId::PlayToggle, CountMode::Ignore),
            (VerbId::InfoToggle, CountMode::Ignore),
            (VerbId::SpeedUp, CountMode::Ignore),
            (VerbId::SpeedDown, CountMode::Ignore),
            (VerbId::VisualToggle, CountMode::Ignore),
            (VerbId::DeleteSelection, CountMode::Ignore),
            (VerbId::CutSelection, CountMode::Ignore),
            (VerbId::YankSelection, CountMode::Ignore),
            (VerbId::PasteInsert, CountMode::Ignore),
            (VerbId::PasteOverwrite, CountMode::Ignore),
            (VerbId::Undo, CountMode::RepeatTimes),
            (VerbId::Redo, CountMode::RepeatTimes),
            (VerbId::SearchPrompt, CountMode::Ignore),
            (VerbId::SearchNext, CountMode::RepeatMatches),
            (VerbId::SearchPrev, CountMode::RepeatMatches),
            (VerbId::CommandPrompt, CountMode::Ignore),
            (VerbId::GotoStart, CountMode::Ignore),
            (VerbId::GotoEnd, CountMode::Ignore),
            (VerbId::GotoPercent, CountMode::Percent),
            (VerbId::Write, CountMode::Ignore),
            (VerbId::Quit, CountMode::Ignore),
            (VerbId::WriteQuit, CountMode::Ignore),
            (VerbId::Crop, CountMode::Ignore),
            (VerbId::Seek, CountMode::Ignore),
            (VerbId::DeleteRange, CountMode::Ignore),
            (VerbId::CutRange, CountMode::Ignore),
            (VerbId::ExportVideo, CountMode::Ignore),
            (VerbId::ExportFrame, CountMode::Ignore),
            (VerbId::ExportCancel, CountMode::Ignore),
            (VerbId::Set, CountMode::Ignore),
            (VerbId::Speed, CountMode::Ignore),
        ];
        for (id, mode) in expected {
            assert_eq!(spec(id).count_mode, mode);
        }
    }
}
