//! SteamCMD, for the official Rust server: installing and updating it on any branch, and asking Steam which builds
//! each branch has. SteamCMD lives in the server user's home (~/steamcmd) and runs as that user.

use crate::own::{as_user, command_as};
use crate::setup::{have, run_streamed, steam_progress, RUST_APP_ID};
use satellite_proto::JobEvent;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Valve's download for this device's processor, and the program in it.
const ARM: bool = cfg!(target_arch = "aarch64");
const STEAMCMD_URL: &str = if ARM { "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linuxarm64.tar.gz" } else { "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz" };
const PROGRAM: &str = if ARM { "linuxarm64/steamcmd" } else { "linux32/steamcmd" };

pub struct Steam {
    pub steamcmd: PathBuf,
    pub dir: PathBuf,
    pub home: PathBuf,
    pub user: String,
    pub uid: u32,
    pub gid: u32,
}

/// Branch names Steam accepts: letters, digits, dashes, underscores, dots.
pub fn check_branch(b: &str) -> anyhow::Result<()> {
    if b.len() > 64 || !b.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)) {
        anyhow::bail!("{b:?} isn't a branch name");
    }
    Ok(())
}

/// Refuses an ARM device that Steam's programs, and with them the Rust server, can't run on.
fn device_can() -> anyhow::Result<()> {
    #[cfg(target_arch = "aarch64")]
    if !std::arch::is_aarch64_feature_detected!("lse") {
        anyhow::bail!("this device's processor is too old for Steam: it needs ARMv8.1, as in a Raspberry Pi 5 (a Pi 4 doesn't have it)");
    }
    let kb = crate::setup::page_size() / 1024;
    if kb != 4 {
        anyhow::bail!("this kernel uses {kb} KB memory pages, and Steam needs 4 KB ones. On a Raspberry Pi, add  kernel=kernel8.img  to /boot/firmware/config.txt and restart it");
    }
    Ok(())
}

/// SteamCMD for `user`, downloaded the first time (and on x86-64 its 32-bit runtime, where the agent may install it).
pub async fn prepare(user: &str, emit: &(impl Fn(JobEvent) + Send + Sync)) -> anyhow::Result<Steam> {
    let u = nix::unistd::User::from_name(user)?.ok_or_else(|| anyhow::anyhow!("no such user: {user}"))?;
    let (uid, gid) = (u.uid.as_raw(), u.gid.as_raw());
    if uid == 0 {
        anyhow::bail!("the server's files must not belong to root");
    }
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    device_can()?;
    if !ARM && !crate::setup::has_lib32() {
        if nix::unistd::geteuid().is_root() && have("apt-get") {
            line("Installing the 32-bit runtime SteamCMD needs (lib32gcc-s1)…".into());
            let ok = tokio::process::Command::new("apt-get").args(["install", "-y", "-q", "lib32gcc-s1"]).env("DEBIAN_FRONTEND", "noninteractive").status().await?.success();
            if !ok {
                anyhow::bail!("couldn't install lib32gcc-s1 with apt-get; install it on the device and try again");
            }
        } else {
            line("SteamCMD needs the 32-bit C runtime (lib32gcc-s1 on Debian/Ubuntu, glibc.i686 on Fedora); trying anyway".into());
        }
    }
    let dir = u.dir.join("steamcmd");
    let steamcmd = dir.join("steamcmd.sh");
    // (one that's there can be for the other processor, run through an emulator)
    if !steamcmd.exists() || !dir.join(PROGRAM).exists() {
        line(format!("Downloading SteamCMD into {}", dir.display()));
        // in the user's home, so as that user
        let archive = dir.join("steamcmd.tar.gz");
        let (d2, a2) = (dir.clone(), archive.clone());
        tokio::task::spawn_blocking(move || {
            as_user((uid, gid), || {
                std::fs::create_dir_all(&d2)?;
                crate::net::download(STEAMCMD_URL, &a2, 100 * 1024 * 1024, &|_, _| {})
            })
        })
        .await??;
        let mut tar = tokio::process::Command::new("tar");
        tar.arg("-xzf").arg(&archive).arg("--no-same-owner").current_dir(&dir);
        command_as(&mut tar, Some((uid, gid)));
        if !tar.status().await?.success() {
            anyhow::bail!("couldn't unpack SteamCMD");
        }
        as_user((uid, gid), || {
            let _ = std::fs::remove_file(&archive);
        });
    }
    Ok(Steam { steamcmd, dir, home: u.dir, user: user.to_string(), uid, gid })
}

fn command(s: &Steam) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(&s.steamcmd);
    cmd.current_dir(&s.dir).env("HOME", &s.home).env("USER", &s.user).uid(s.uid).gid(s.gid);
    cmd
}

/// Installs or updates the game into `dir` from `branch` ("" or "public": the normal one), checking every file.
pub async fn app_update(s: &Steam, dir: &Path, branch: &str, emit: &(impl Fn(JobEvent) + Send + Sync)) -> anyhow::Result<()> {
    check_branch(branch)?;
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    let mut last = Instant::now() - Duration::from_secs(5);
    let mut tail: Vec<String> = Vec::new();
    for attempt in 1..=3 {
        let mut cmd = command(s);
        cmd.arg("+force_install_dir").arg(dir).args(["+login", "anonymous", "+app_update", RUST_APP_ID]);
        if !branch.is_empty() && branch != "public" {
            cmd.args(["-beta", branch]);
        } else {
            // back to the normal branch from another one
            cmd.args(["-beta", "public"]);
        }
        cmd.args(["validate", "+quit"]);
        let mut on_line = |l: &str| {
            if l.is_empty() {
                return;
            }
            tail.push(l.to_string());
            if tail.len() > 6 {
                tail.remove(0);
            }
            let p = steam_progress(l);
            if last.elapsed() > Duration::from_millis(700) || l.contains("Success") || l.contains("Error") {
                last = Instant::now();
                emit(JobEvent { line: Some(l.chars().take(160).collect()), progress: p, ..Default::default() });
            }
        };
        let ok = run_streamed(cmd, &mut on_line).await?;
        if ok && crate::setup::is_native_rust(dir) {
            break;
        }
        if attempt == 3 {
            anyhow::bail!("SteamCMD didn't finish. Its last lines: {}", tail.join(" | "));
        }
        // SteamCMD often stops once with "state is 0x…"; running it again continues
        line(format!("SteamCMD stopped early; trying again ({}/3)", attempt + 1));
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    // (SteamCMD ran as the server's user, so all of it is theirs already)
    Ok(())
}

/// The installed build and branch, from steamapps/appmanifest_258550.acf.
pub fn installed(dir: &Path) -> Option<(String, String)> {
    let t = std::fs::read_to_string(dir.join("steamapps").join(format!("appmanifest_{RUST_APP_ID}.acf"))).ok()?;
    let build = vdf_value(&t, "buildid")?;
    let branch = vdf_value(&t, "BetaKey").unwrap_or_default();
    Some((build, branch))
}

/// The first `"key"  "value"` pair with this key in a VDF text.
fn vdf_value(t: &str, key: &str) -> Option<String> {
    t.lines().find_map(|l| {
        let mut parts = l.split('"').filter(|p| !p.trim().is_empty());
        (parts.next()? == key).then(|| parts.next().map(String::from)).flatten()
    })
}

/// Every branch Steam offers for the game: name, build, when it was updated, whether it needs a password.
pub async fn branches(s: &Steam) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut cmd = command(s);
    cmd.args(["+login", "anonymous", "+app_info_update", "1", "+app_info_print", RUST_APP_ID, "+quit"]);
    let mut text = String::new();
    let mut on_line = |l: &str| {
        text.push_str(l);
        text.push('\n');
    };
    tokio::time::timeout(Duration::from_secs(120), run_streamed(cmd, &mut on_line)).await.map_err(|_| anyhow::anyhow!("SteamCMD took too long"))??;
    let list = parse_branches(&text);
    if list.is_empty() {
        anyhow::bail!("Steam didn't list the game's branches (is the device online?)");
    }
    Ok(list)
}

/// The "branches" section of `app_info_print`'s VDF.
fn parse_branches(text: &str) -> Vec<serde_json::Value> {
    let Some(start) = text.find("\"branches\"") else { return vec![] };
    let mut out = vec![];
    let mut depth = 0i32;
    let mut name: Option<String> = None;
    let mut cur = serde_json::Map::new();
    let mut last_str: Option<String> = None;
    for line in text[start..].lines().skip(1) {
        let t = line.trim();
        if t == "{" {
            depth += 1;
            if depth == 2 {
                name = last_str.take();
                cur = serde_json::Map::new();
            }
            continue;
        }
        if t == "}" {
            if depth == 2 {
                if let Some(n) = name.take() {
                    cur.insert("name".into(), n.into());
                    out.push(serde_json::Value::Object(std::mem::take(&mut cur)));
                }
            }
            depth -= 1;
            if depth <= 0 {
                break;
            }
            continue;
        }
        let parts: Vec<&str> = t.split('"').filter(|p| !p.trim().is_empty()).collect();
        match parts.as_slice() {
            [k] => last_str = Some(k.to_string()),
            [k, v] if depth == 2 => {
                let key = match *k {
                    "buildid" => "build",
                    "timeupdated" => "updated_unix",
                    "pwdrequired" => "password",
                    "description" => "description",
                    _ => continue,
                };
                let val: serde_json::Value = match key {
                    "updated_unix" => v.parse::<u64>().map(Into::into).unwrap_or_default(),
                    "password" => (*v == "1").into(),
                    _ => (*v).into(),
                };
                cur.insert(key.into(), val);
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_branches_and_manifest() {
        let info = r#"
"258550"
{
	"depots"
	{
		"branches"
		{
			"public"
			{
				"buildid"		"17000001"
				"timeupdated"		"1765000000"
			}
			"staging"
			{
				"buildid"		"17000099"
				"description"		"Staging branch"
				"timeupdated"		"1765100000"
			}
			"secret"
			{
				"buildid"		"1"
				"pwdrequired"		"1"
			}
		}
	}
}"#;
        let b = super::parse_branches(info);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0]["name"], "public");
        assert_eq!(b[1]["build"], "17000099");
        assert_eq!(b[1]["updated_unix"], 1765100000u64);
        assert_eq!(b[2]["password"], true);
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"258550\"\n\t\"buildid\"\t\t\"17000001\"\n\t\"UserConfig\"\n\t{\n\t\t\"BetaKey\"\t\t\"staging\"\n\t}\n}";
        assert_eq!(super::vdf_value(acf, "buildid").as_deref(), Some("17000001"));
        assert_eq!(super::vdf_value(acf, "BetaKey").as_deref(), Some("staging"));
        assert!(super::check_branch("aux01").is_ok() && super::check_branch("a b").is_err());
    }
}
