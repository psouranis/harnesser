use harnesser_core::ports::{LaunchRequest, LaunchSpec, Plan};
use harnesser_core::Result;
use std::collections::BTreeMap;

pub fn build(plan: &Plan, request: &LaunchRequest) -> Result<LaunchSpec> {
    let mut args = vec!["--standalone".to_string()];
    if let Some(directory) = &request.directory {
        args.push(directory.display().to_string());
    }
    args.extend(request.args.iter().cloned());

    let mut env = BTreeMap::new();
    env.insert(
        "OPENCODE_CONFIG_DIR".to_string(),
        plan.dest.display().to_string(),
    );
    env.insert(
        "OPENCODE_CONFIG".to_string(),
        plan.dest.join("overrides.json").display().to_string(),
    );
    env.insert("HARNESSER_PROFILE".to_string(), plan.profile_id.clone());

    Ok(LaunchSpec {
        program: program(),
        args,
        env,
        cwd: request.directory.clone(),
        unset_env: vec![
            "OPENCODE_CONFIG_CONTENT".to_string(),
            "OPENCODE_CLI_CONFIG_CONTENT".to_string(),
        ],
        config_dir: Some(plan.dest.clone()),
    })
}

pub(crate) fn program() -> String {
    std::env::var("HARNESSER_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string())
}
