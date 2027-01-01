use super::*;

#[cfg(windows)]
pub(super) fn inspect(plan: &mut Plan) {
    let powershell = PathBuf::from(var("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut command = Command::new(powershell);
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        include_str!("windows_tasks.ps1"),
    ]);
    if let Some(tasks) = files::run(&mut command, 10)
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<Vec<Json>>(&output.stdout).ok())
    {
        report(plan, &tasks);
    } else {
        plan.finding(
            "service.windows_task_inventory_unavailable",
            "warning",
            Path::new(""),
            "Task Scheduler",
            "Could not inspect Windows sign-in tasks",
            "In Task Scheduler, check enabled sign-in tasks for an action that starts the old Paseo daemon before switching to Hexu.",
            "",
        );
    }
}

fn report(plan: &mut Plan, tasks: &[Json]) {
    let own = format!("\\{}", service::TASK);
    for row in tasks {
        let name = row.s("name");
        let folder = row.s("folder");
        let task = format!("{folder}{name}");
        if name.is_empty()
            || !folder.starts_with('\\')
            || !folder.ends_with('\\')
            || task.eq_ignore_ascii_case(&own)
            || !row
                .arr("actions")
                .iter()
                .any(|action| launches_paseo(action.s("program"), action.s("arguments")))
        {
            continue;
        }
        let disable = change_task(&task, "/Disable");
        let enable = change_task(&task, "/Enable");
        plan.finding(
            "service.windows_scheduled_task",
            "warning",
            Path::new(""),
            &task,
            format!("Scheduled task {task} starts Paseo at sign-in"),
            format!("Disable this task in PowerShell before the next sign-in to keep Paseo from reclaiming the shared home. If needed, register Hexu with hexu service install. To restore the Paseo task, run {enable}."),
            &disable,
        );
    }
}

fn launches_paseo(program: &str, arguments: &str) -> bool {
    let program = program
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let arguments = match program.as_str() {
        "paseo" | "paseo.exe" | "paseo.cmd" | "paseo-bun.exe" => arguments,
        "node.exe" | "node" | "bun.exe" | "bun" => {
            let Some((script, args)) = script_argument(arguments) else {
                return false;
            };
            if !script
                .replace('\\', "/")
                .to_ascii_lowercase()
                .contains("/@getpaseo/cli/")
            {
                return false;
            }
            args
        }
        _ => return false,
    };
    let mut args = arguments.split_ascii_whitespace();
    args.next()
        .is_some_and(|arg| arg.eq_ignore_ascii_case("daemon"))
        && args
            .next()
            .is_some_and(|arg| arg.eq_ignore_ascii_case("run") || arg.eq_ignore_ascii_case("start"))
}

fn script_argument(arguments: &str) -> Option<(&str, &str)> {
    let arguments = arguments.trim_start();
    if let Some(quoted) = arguments.strip_prefix('"') {
        return quoted.split_once('"');
    }
    arguments.split_once(char::is_whitespace)
}

fn change_task(task: &str, flag: &str) -> String {
    let task = task
        .replace('\'', "''")
        .replace('\u{2018}', "\u{2018}\u{2018}")
        .replace('\u{2019}', "\u{2019}\u{2019}");
    format!("schtasks.exe /Change /TN '{task}' {flag}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_findings_name_the_task_and_offer_a_reversible_handoff() {
        let tasks = [
            json!({"folder": "\\", "name": "hexu", "actions": [
                {"program": "paseo.exe", "arguments": "daemon run"}
            ]}),
            json!({"folder": "\\", "name": "Paseo cleanup", "actions": [
                {"program": "paseo.exe", "arguments": "daemon stop"}
            ]}),
            json!({"folder": "\\Development\\", "name": "Dev's daemon", "actions": [
                {"program": "node.exe", "arguments": r#""C:\Program Files\npm\node_modules\@getpaseo\cli\index.js" daemon start"#}
            ]}),
            json!({"folder": "\\", "name": "Development tools", "actions": [
                {"program": r#"C:\Program Files\Paseo\PASEO.EXE"#, "arguments": "daemon run --home private"}
            ]}),
        ];
        let mut plan = Plan::default();
        report(&mut plan, &tasks);
        assert_eq!(plan.findings.len(), 2);
        let node_task = &plan.findings[0];
        assert_eq!(node_task["source"], r"\Development\Dev's daemon");
        assert_eq!(
            node_task["manual_command"],
            r"schtasks.exe /Change /TN '\Development\Dev''s daemon' /Disable"
        );
        assert!(
            node_task
                .s("detail")
                .contains(r"schtasks.exe /Change /TN '\Development\Dev''s daemon' /Enable")
        );
        assert_eq!(plan.findings[1]["source"], r"\Development tools");
        assert!(!plan.findings[1].to_string().contains("private"));
        assert!(plan.actions.is_empty());
    }
}
