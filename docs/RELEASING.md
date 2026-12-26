# Setting up the repository and releasing

From an empty GitHub repository to a published release that devices update from. The commands are for
PowerShell on Windows, in the project folder (`Documents\Projects\apogee`). You need [Git](https://git-scm.com)
and [Rust](https://rustup.rs).

Agents and the app install only updates signed with your **release key**. The key comes in two halves:

- the **public key**: it goes into the repository, and into every agent and app you build;
- the **private key**: it signs the releases. It goes into a GitHub secret and a safe place of your own, and
  never into the repository.

## 1. Make the release key

```powershell
cargo run -q -p satellite-cli -- keygen
```
It prints a **public key** and a **private key** (two lines of letters and digits).
(The same command works on the device or in WSL, from a copy of the project, if it gives you trouble on Windows.)

- Save the **private key** in your password manager (or on a USB stick kept somewhere safe). If it's lost,
  devices refuse new updates until their agent is reinstalled by hand with a new key. Anyone who has it can make
  updates your devices will install, so don't put it in a file in the project, a chat or a screenshot.
- Open `server\keys\update.pub` and replace the line `NONE` with the **public key** (keep the `#` lines above it).

## 2. Turn on the workflows

GitHub only runs workflows from `.github\workflows\`. Copy the two from `docs\workflows\` there:
```powershell
New-Item -ItemType Directory -Force .github\workflows | Out-Null
Copy-Item docs\workflows\build.yml, docs\workflows\release.yml .github\workflows\ -Force
```
- `build.yml` builds the agents and the app on every push, to check that everything still builds (the files are
  under each run's **Artifacts**).
- `release.yml` makes a release when you push a version tag (step 6).

## 3. Create the repository on GitHub

On [github.com/new](https://github.com/new): name it (for example `apogee`), choose **Public** or **Private**, and
leave *Add a README*, *.gitignore* and *license* unticked (the project has its own). Create it, and copy its
address, `https://github.com/YOU/apogee.git`.

## 4. Push the project

Start a new history, as the old repository is gone:
```powershell
Remove-Item -Recurse -Force .git      # only if the folder still has the old repository's history
git init -b main
git add .
git commit -m "Apogee"
git remote add origin https://github.com/YOU/apogee.git
git push -u origin main
```
To keep the old history instead, skip the first four lines and run
`git remote set-url origin https://github.com/YOU/apogee.git` before `git push -u origin main`.

Check before pushing: `git status` must not list a file with your private key (step 1 kept it out of the folder).
`.gitignore` already keeps build output (`target\`, `bin\`) out.

On GitHub, the **Actions** tab now shows the `build` workflow running.

## 5. Add the private key to GitHub

On the repository: **Settings → Secrets and variables → Actions → New repository secret**.
- Name: `SATELLITE_SIGNING_KEY`
- Secret: the **private key** from step 1

Only workflows can read it; nobody can view it again on GitHub, you included (you can only replace it).

## 6. Make a release

1. Set the version, the same in three places:
   - `Cargo.toml`, under `[workspace.package]`: `version = "1.0.0"` (the agent);
   - `manager\src-tauri\Cargo.toml`: `version = "1.0.0"` (the app);
   - `manager\src-tauri\tauri.conf.json`: `"version": "1.0.0"` (the app's details in Windows).
2. Commit, tag and push:
   ```powershell
   git commit -am "Apogee 1.0.0"
   git tag v1.0.0
   git push origin main --tags
   ```
3. The **Actions** tab shows `release` running (about 10 to 15 minutes). It:
   - checks that the tag matches both versions and that the public key is set, and runs the tests;
   - builds the agent for arm64 and x86-64 and signs each build;
   - builds `Apogee.exe` and signs it with the same key;
   - publishes a release. Its notes link to the changes (and list merged pull requests, if there are any).
4. **Releases** (on the repository's main page) then shows `v1.0.0` with six files: `Apogee.exe`,
   `Apogee.exe.sig`, `satellite-agent-aarch64`, `satellite-agent-aarch64.sig`, `satellite-agent-x86_64` and
   `satellite-agent-x86_64.sig`. You can edit the notes on GitHub afterwards: Apogee shows them with the update.

If the run fails, open it in the Actions tab: the step with the red cross says why. The usual causes are a tag
that doesn't match a version (fix the version, then delete and remake the tag: `git tag -d v1.0.0`,
`git push origin :refs/tags/v1.0.0`) or the secret's name.

Windows warns about the `.exe` the first time ("Windows protected your PC"), because it isn't code-signed:
**More info → Run anyway**. The `.sig` is for Apogee's own updates, Windows doesn't know it; signing for Windows
needs a paid code-signing certificate.

## 7. Put the agent on devices

A device's agent must include your public key before it can take updates, so each device gets it installed once
from this repository:

- **One command** (the usual way): `curl -fsSL https://raw.githubusercontent.com/malyhin/apogee/main/server/install.sh | sudo bash`.
  It downloads the newest release's build for the device's processor and checks its signature with the public
  key in `server/keys/update.pub`.
- **Ready-made, by hand:** download `satellite-agent-aarch64` (Raspberry Pi and other ARM) or `satellite-agent-x86_64`
  and the `.sig` file with the same name from the release, put both in `server/bin/` of a copy of the project on the
  device, and run `sudo bash server/install.sh`. It checks the signature like the one command does, and installs nothing
  without a good one. That build already knows your repository. (Builds from the *build* workflow's artifacts aren't
  signed, so the installer refuses them.)
- **Compiled on the device:** `git clone https://github.com/malyhin/apogee.git`, then
  `cd apogee && sudo bash server/install.sh`. The agent learns the repository from the clone.

Then Apogee → the device → **Settings → Agent updates** shows the version and checks for new ones. The
repository is built into the agent and the app (`malyhin/apogee`, in `server/agent/src/update.rs`,
`manager/src-tauri/src/main.rs` and `server/install.sh`); a fork changes it there, or sets it in Apogee's
**Settings → Updates**.

## Each new release after that

1. Change the version in the three places (step 6), commit, tag `vX.Y.Z`, push with `--tags`.
2. When the release is published: in Apogee, each device's **Settings → Agent updates → Check for updates →
   Update**. A device without internet: **Send it from this PC instead**.
3. The app itself: its **Settings → Updates → Check for updates → Update and restart**. (Apogee 1.0.1 and older
   can't yet: download `Apogee.exe` from the release page once and replace the old one.)

Keep the older releases on GitHub: **Go back…** in Apogee's settings installs earlier versions from them.

A tag like `v1.1.0-beta.1` marked as a **pre-release** on GitHub isn't "latest", so devices checking for updates
don't see it.

## If the private key is lost or leaked

Make a new key pair (step 1), put the new public key in `server\keys\update.pub`, replace the GitHub secret, and
release. Devices with the old key refuse that release (the signature doesn't match their key), so reinstall the
agent on each once (step 7), and replace `Apogee.exe` by hand once. If it leaked, do this right away: until then, whoever has it can sign updates your
devices and the app accept.
