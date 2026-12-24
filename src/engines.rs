//! What `origami` says of the engines, with the commands that help.

use origami_core::{EngineOption, Refused, Report};
use origami_machine::Error;
use serde_json::{json, Value};

/// What `origami info` says of them.
pub fn report(options: &[EngineOption]) -> Report {
    let mut report = Report::default();
    for option in options {
        report.detail(option.verdict());
        let differences = option.differences.iter().map(|d| d.message.clone());
        for line in differences.chain(hints(option)) {
            report.detail(format!("  {line}"));
        }
    }
    report
}

/// A refusal to run a machine, with the commands that get past it.
pub fn with_hints(error: Error) -> Error {
    let Some(refused) = error.downcast_ref::<Refused>() else {
        return error;
    };
    let hints: Vec<_> = refused.options.iter().flat_map(hints).collect();
    match hints.is_empty() {
        true => error,
        false => format!("{refused}\n{}", hints.join("\n")).into(),
    }
}

fn hints(option: &EngineOption) -> Vec<String> {
    let stand_ins = option.stand_ins_needed().into_iter();
    let folds = option.drives_to_fold().into_iter();
    let fits = option.shared_processors.iter();
    stand_ins
        .map(|part| format!("`origami run --stand-in {part}` takes the engine's own"))
        .chain(folds.map(|drive| {
            format!("`origami drive fold {drive}` puts it in a new image that both read")
        }))
        .chain(fits.map(|id| format!("`origami config set --processor {id}` fits it")))
        .collect()
}

pub fn json(option: &EngineOption) -> Value {
    let problems = option.problems.iter();
    let differences = option.differences.iter();
    json!({
        "engine": option.engine,
        "current": option.remembered,
        "problems": problems
            .map(|p| json!({"code": p.code, "part": p.part, "message": p.message}))
            .collect::<Vec<_>>(),
        "differences": differences
            .map(|d| json!({"part": d.part, "message": d.message}))
            .collect::<Vec<_>>(),
    })
}
