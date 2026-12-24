use super::request_log::{relative_message, variant_name, wire_method, write_scope};
use super::*;
use crate::openers::OpenerKind;
use crate::settings::EditorChoice;
use crate::testing::{TestRepo, fixtures, isolated_git_env};
use std::sync::atomic::Ordering;
use ts_rs::TS;

mod avatars;
mod dispatch;
mod forge;
mod formats;
mod logs;
mod never_writes;
mod openers;
mod reads;
mod reads_bench;
mod worktrees;

fn api() -> Api {
    let cli = GitCli::new(Arc::new(CommandLog::new(100))).with_env(isolated_git_env());
    crate::testing::write::knowing_git(Api::new(cli, Some("/launch/path".into())))
}

fn req(json: serde_json::Value) -> Request {
    serde_json::from_value(json).unwrap()
}

async fn open(api: &Api, r: &TestRepo) -> u64 {
    api.dispatch(req(serde_json::json!({"method": "openRepo", "params": {"path": r.path()}}))).await.unwrap()["id"]
        .as_u64()
        .unwrap()
}

struct FakeAvatars;
impl crate::avatar::AvatarProvider for FakeAvatars {
    fn avatar<'a>(&'a self, email: &'a str) -> crate::avatar::AvatarFuture<'a> {
        Box::pin(async move {
            Ok((email == "ada@example.com")
                .then(|| crate::avatar::AvatarPayload { mime: "image/png".into(), base64: "iVBO".into() }))
        })
    }
}

type Launches = Arc<Mutex<Vec<crate::openers::LaunchCommand>>>;

fn with_openers(api: Api) -> (Api, Launches) {
    use crate::openers::ArgStyle;
    let launches: Launches = Arc::default();
    let sink = launches.clone();
    let api = api.with_openers(
        Arc::new(|| {
            vec![
                Opener::new("vscode", "VS Code", OpenerKind::Editor, "/fake/code", ArgStyle::VsCode),
                Opener::new(
                    "jetbrains-phpstorm",
                    "PhpStorm",
                    OpenerKind::Editor,
                    "/fake/phpstorm",
                    ArgStyle::JetBrains,
                ),
                Opener::new(
                    "file-manager",
                    "Files",
                    OpenerKind::FileManager,
                    "/fake/nautilus",
                    ArgStyle::Exec(vec![crate::openers::ExecArg::File]),
                ),
            ]
        }),
        Arc::new(move |c: &crate::openers::LaunchCommand, _: Option<&crate::redact::Secret>| {
            sink.lock().unwrap().push(c.clone());
            Ok(())
        }),
    );
    (api, launches)
}

fn argv(c: &crate::openers::LaunchCommand) -> Vec<String> {
    std::iter::once(c.program.to_string_lossy().into_owned())
        .chain(c.args.iter().map(|a| a.to_string_lossy().into_owned()))
        .collect()
}
