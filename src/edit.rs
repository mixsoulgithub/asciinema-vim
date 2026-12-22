use crate::cast::{Cast, Event};
use crate::cut;
use crate::timeline::TimelineIndex;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeEdit {
    Delete,
    Cut,
}

impl RangeEdit {
    fn mode(self) -> &'static str {
        match self {
            Self::Delete => "gap-delete",
            Self::Cut => "compress",
        }
    }

    fn schema(self) -> &'static str {
        match self {
            Self::Delete => "asciinema-vim.delete/1",
            Self::Cut => "asciinema-vim.cut/1",
        }
    }
}

struct EditArgs {
    edit: RangeEdit,
    cast: PathBuf,
    output: PathBuf,
    from_ms: i64,
    to_ms: i64,
    json: bool,
}

fn subcommand_usage(command: &str) -> String {
    format!(
        "usage: asciinema-vim {} <cast> --from <time> --to <time> -o <out.cast> [--json]\n",
        command
    )
}

pub fn run(args: &[String]) -> Result<ExitCode, String> {
    let Some(command) = args.first() else {
        return Err("missing edit subcommand".to_string());
    };
    let rest = &args[1..];
    if rest.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{}", subcommand_usage(command));
        return Ok(ExitCode::SUCCESS);
    }
    let edit = match command.as_str() {
        "delete" => RangeEdit::Delete,
        "cut" => RangeEdit::Cut,
        other => return Err(format!("unknown edit subcommand {:?}", other)),
    };
    let parsed = parse_args(edit, rest)?;
    run_edit(&parsed)?;
    Ok(ExitCode::SUCCESS)
}

fn next_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{} needs a value", flag))
}

fn parse_time(flag: &str, value: &str) -> Result<i64, String> {
    crate::config::parse_duration_ms_nonneg(value).map_err(|err| format!("{}: {}", flag, err))
}

fn parse_args(edit: RangeEdit, args: &[String]) -> Result<EditArgs, String> {
    let mut cast: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut from_ms: Option<i64> = None;
    let mut to_ms: Option<i64> = None;
    let mut json = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--from" => {
                if from_ms.is_some() {
                    return Err("duplicate option --from".to_string());
                }
                let value = next_value(args, &mut i, "--from")?;
                from_ms = Some(parse_time("--from", value)?);
            }
            "--to" => {
                if to_ms.is_some() {
                    return Err("duplicate option --to".to_string());
                }
                let value = next_value(args, &mut i, "--to")?;
                to_ms = Some(parse_time("--to", value)?);
            }
            "-o" | "--output" => {
                if output.is_some() {
                    return Err("duplicate option -o".to_string());
                }
                let value = next_value(args, &mut i, arg)?;
                output = Some(PathBuf::from(value));
            }
            "--json" => json = true,
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown option {}", other));
            }
            other => {
                if cast.is_some() {
                    return Err(format!("unexpected argument {}", other));
                }
                cast = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    let cast = cast.ok_or_else(|| "missing <cast> path".to_string())?;
    let output = output.ok_or_else(|| "-o <path> is required".to_string())?;
    let from_ms = from_ms.ok_or_else(|| "--from is required".to_string())?;
    let to_ms = to_ms.ok_or_else(|| "--to is required".to_string())?;
    Ok(EditArgs {
        edit,
        cast,
        output,
        from_ms,
        to_ms,
        json,
    })
}

pub fn validate_edit_range(from_ms: i64, to_ms: i64, total_ms: i64) -> Result<(), String> {
    if from_ms < 0 || from_ms >= to_ms {
        return Err("invalid range: from must be less than to".to_string());
    }
    if to_ms > total_ms.max(0) {
        return Err("invalid range: to exceeds recording duration".to_string());
    }
    Ok(())
}

pub(crate) fn transform_events(
    cast: &Cast,
    edit: RangeEdit,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<Event>, String> {
    let index = TimelineIndex::build(&cast.events, &cast.header)?;
    let state_from = cut::frame_state_with_index(cast, from_ms, Some(&index))?;
    let state_to = cut::frame_state_with_index(cast, to_ms, Some(&index))?;
    Ok(match edit {
        RangeEdit::Delete => {
            cut::compute_gap_delete_events(cast, from_ms, to_ms, &state_from, &state_to)
        }
        RangeEdit::Cut => cut::compute_cut_events(cast, from_ms, to_ms, &state_from, &state_to),
    })
}

fn output_cast(cast: &Cast, events: Vec<Event>, output: &Path) -> Cast {
    Cast {
        path: output.to_path_buf(),
        header: cast.header.clone(),
        events,
        trailing_comments: cast.trailing_comments.clone(),
        recovered: None,
        from_disk: false,
    }
}

fn run_edit(args: &EditArgs) -> Result<(), String> {
    let parent = args
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "output directory does not exist: {}",
            parent.display()
        ));
    }
    let cast = Cast::load(&args.cast)?;
    if let Some(recovery) = &cast.recovered {
        eprintln!("{}", recovery.message());
    }
    validate_edit_range(args.from_ms, args.to_ms, cast.total_ms().max(0))?;
    let events_before = cast.events.len();
    let old_duration_ms = cast.total_ms();
    let new_events = transform_events(&cast, args.edit, args.from_ms, args.to_ms)?;
    let out_cast = output_cast(&cast, new_events, &args.output);
    let new_duration_ms = out_cast.total_ms();
    let events_after = out_cast.events.len();
    out_cast.save()?;
    if args.json {
        let summary = json!({
            "schema": args.edit.schema(),
            "input": args.cast.display().to_string(),
            "output": args.output.display().to_string(),
            "mode": args.edit.mode(),
            "from_ms": args.from_ms,
            "to_ms": args.to_ms,
            "old_duration_ms": old_duration_ms,
            "new_duration_ms": new_duration_ms,
            "events_before": events_before,
            "events_after": events_after,
        });
        let text = serde_json::to_string(&summary)
            .map_err(|err| format!("failed to encode json summary: {}", err))?;
        println!("{}", text);
    } else {
        println!(
            "{} -> {} ({}, {}ms -> {}ms, {} -> {} events)",
            args.cast.display(),
            args.output.display(),
            args.edit.mode(),
            old_duration_ms,
            new_duration_ms,
            events_before,
            events_after
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn edit_args_parse_and_reject_invalid_options() {
        let parsed = parse_args(
            RangeEdit::Cut,
            &args(&[
                "a.cast", "--to", "2s", "-o", "b.cast", "--json", "--from", "500ms",
            ]),
        )
        .unwrap();
        assert_eq!(parsed.cast, PathBuf::from("a.cast"));
        assert_eq!(parsed.output, PathBuf::from("b.cast"));
        assert_eq!(parsed.from_ms, 500);
        assert_eq!(parsed.to_ms, 2000);
        assert!(parsed.json);

        for bad in [
            vec!["a.cast", "--from", "0", "--to", "1s"],
            vec!["--from", "0", "--to", "1s", "-o", "b.cast"],
            vec!["a.cast", "--from", "0", "-o", "b.cast"],
            vec!["a.cast", "--to", "1s", "-o", "b.cast"],
            vec![
                "a.cast", "--from", "0", "--from", "1s", "--to", "2s", "-o", "b.cast",
            ],
            vec![
                "a.cast", "--from", "0", "--to", "2s", "--to", "3s", "-o", "b.cast",
            ],
            vec!["a.cast", "--from", "-1s", "--to", "2s", "-o", "b.cast"],
            vec!["a.cast", "--from", "0", "--to", "bad", "-o", "b.cast"],
            vec![
                "a.cast", "--from", "0", "--to", "2s", "-o", "b.cast", "--bogus",
            ],
            vec![
                "a.cast",
                "extra.cast",
                "--from",
                "0",
                "--to",
                "2s",
                "-o",
                "b.cast",
            ],
        ] {
            assert!(
                parse_args(RangeEdit::Delete, &args(&bad)).is_err(),
                "{:?}",
                bad
            );
        }
    }

    #[test]
    fn transform_events_matches_cut_core_and_output_cast_metadata() {
        let text = concat!(
            "{\"version\":3,\"term\":{\"cols\":10,\"rows\":3}}\n",
            "# head\n",
            "[0, \"o\", \"A\"]\n",
            "[0.5, \"o\", \"B\"]\n",
            "[0.5, \"o\", \"C\"]\n",
            "[0.5, \"x\", \"0\"]\n",
            "# trailing\n",
        );
        let cast = Cast::parse(Path::new("in.cast"), text).unwrap();
        let index = TimelineIndex::build(&cast.events, &cast.header).unwrap();
        let from = cut::frame_state_with_index(&cast, 500, Some(&index)).unwrap();
        let to = cut::frame_state_with_index(&cast, 1000, Some(&index)).unwrap();
        assert_eq!(
            transform_events(&cast, RangeEdit::Delete, 500, 1000).unwrap(),
            cut::compute_gap_delete_events(&cast, 500, 1000, &from, &to)
        );
        assert_eq!(
            transform_events(&cast, RangeEdit::Cut, 500, 1000).unwrap(),
            cut::compute_cut_events(&cast, 500, 1000, &from, &to)
        );

        let out = output_cast(&cast, cast.events.clone(), Path::new("out.cast"));
        assert_eq!(out.path, PathBuf::from("out.cast"));
        assert_eq!(out.header.raw, cast.header.raw);
        assert_eq!(out.trailing_comments, cast.trailing_comments);
        assert!(out.recovered.is_none());
        assert!(!out.from_disk);
    }

    #[test]
    fn range_validation_rejects_empty_reversed_and_out_of_bounds() {
        assert!(validate_edit_range(0, 1000, 1000).is_ok());
        assert_eq!(
            validate_edit_range(1000, 1000, 2000).unwrap_err(),
            "invalid range: from must be less than to"
        );
        assert_eq!(
            validate_edit_range(2000, 1000, 2000).unwrap_err(),
            "invalid range: from must be less than to"
        );
        assert_eq!(
            validate_edit_range(0, 2001, 2000).unwrap_err(),
            "invalid range: to exceeds recording duration"
        );
    }
}
