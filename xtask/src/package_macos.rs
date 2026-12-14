//! `cargo xtask package-macos [--channel nightly] [--allow-dirty] [--target <triple>]`, run on macOS:
//! builds the release app for `x86_64-apple-darwin` (by default), assembles `Gravecord.app`,
//! ad-hoc signs it, and writes `gravecord-<version>-x86_64-macos.dmg`,
//! `gravecord-<version>-x86_64-macos.tar.gz`, and `SHA256SUMS` in `gravecord-dist/macos`.

use crate::package;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET_DIR: &str = "target/dist-macos";
const DEFAULT_TARGET: &str = "x86_64-apple-darwin";
const BUNDLE_NAME: &str = "Gravecord.app";
const BIN_NAME: &str = "gravecord";

fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>Gravecord</string>
	<key>CFBundleExecutable</key>
	<string>{BIN_NAME}</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleIdentifier</key>
	<string>com.gravecord.app</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Gravecord</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSMinimumSystemVersion</key>
	<string>12.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
	<key>NSCameraUsageDescription</key>
	<string>Gravecord uses the camera for video calls.</string>
	<key>NSMicrophoneUsageDescription</key>
	<string>Gravecord uses the microphone for voice calls.</string>
	<key>NSScreenCaptureUsageDescription</key>
	<string>Gravecord uses screen recording for Go Live screen sharing.</string>
	<key>CFBundleURLTypes</key>
	<array>
		<dict>
			<key>CFBundleURLName</key>
			<string>com.gravecord.app.url</string>
			<key>CFBundleURLSchemes</key>
			<array>
				<string>gravecord</string>
				<string>discord</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#
    )
}

fn build(
    repo: &Path,
    target: &str,
    nightly: Option<&str>,
    commit: &str,
    dirty: bool,
) -> Result<()> {
    let mut command = Command::new("cargo");
    match nightly {
        Some(version) => command
            .env("GRAVECORD_CHANNEL", "nightly")
            .env("GRAVECORD_BUILD_VERSION", version),
        None => command
            .env_remove("GRAVECORD_CHANNEL")
            .env_remove("GRAVECORD_BUILD_VERSION"),
    };
    let status = command
        .current_dir(repo)
        .env("GRAVECORD_BUILD_COMMIT", commit)
        .env("GRAVECORD_BUILD_DIRTY", if dirty { "1" } else { "0" })
        .args([
            "build",
            "--release",
            "--target",
            target,
            "--target-dir",
            TARGET_DIR,
            "-p",
            "gravecord",
        ])
        .status()
        .context("could not run cargo")?;
    if !status.success() {
        bail!("macOS release build failed");
    }
    Ok(())
}

fn build_icns(png_256: &Path, icns_out: &Path) -> Result<()> {
    let iconset = icns_out.with_extension("iconset");
    if iconset.exists() {
        std::fs::remove_dir_all(&iconset)?;
    }
    std::fs::create_dir_all(&iconset)?;

    let sizes = [
        ("icon_16x16.png", 16),
        ("icon_16x16@2x.png", 32),
        ("icon_32x32.png", 32),
        ("icon_32x32@2x.png", 64),
        ("icon_128x128.png", 128),
        ("icon_128x128@2x.png", 256),
        ("icon_256x256.png", 256),
    ];
    for (name, px) in sizes {
        let dest = iconset.join(name);
        let status = Command::new("sips")
            .args(["-z", &px.to_string(), &px.to_string()])
            .arg(png_256)
            .args(["--out"])
            .arg(&dest)
            .stdout(std::process::Stdio::null())
            .status()
            .context("could not run sips")?;
        if !status.success() {
            bail!("sips failed for {name}");
        }
    }

    let status = Command::new("iconutil")
        .args(["-c", "icns"])
        .arg(&iconset)
        .args(["-o"])
        .arg(icns_out)
        .status()
        .context("could not run iconutil")?;
    let _ = std::fs::remove_dir_all(&iconset);
    if !status.success() {
        bail!("iconutil failed");
    }
    Ok(())
}

fn assemble_bundle(
    bundle: &Path,
    binary: &Path,
    assets: &Path,
    icon_256: &Path,
    version: &str,
) -> Result<()> {
    if bundle.exists() {
        std::fs::remove_dir_all(bundle)?;
    }
    let contents = bundle.join("Contents");
    let macos_dir = contents.join("MacOS");
    let resources_dir = contents.join("Resources");
    std::fs::create_dir_all(&macos_dir)?;
    std::fs::create_dir_all(&resources_dir)?;

    let dest_bin = macos_dir.join(BIN_NAME);
    std::fs::copy(binary, &dest_bin)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest_bin, std::fs::Permissions::from_mode(0o755))?;
    }

    std::fs::write(contents.join("Info.plist"), info_plist(version))?;
    package::mirror(assets, &resources_dir.join("assets"))?;
    build_icns(icon_256, &resources_dir.join("AppIcon.icns"))?;

    let status = Command::new("codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(bundle)
        .status()
        .context("could not run codesign")?;
    if !status.success() {
        bail!("ad-hoc codesign failed");
    }
    Ok(())
}

fn create_dmg(bundle: &Path, dmg_out: &Path) -> Result<()> {
    if dmg_out.exists() {
        std::fs::remove_file(dmg_out)?;
    }
    let stage = dmg_out.with_file_name("dmg-stage");
    if stage.exists() {
        std::fs::remove_dir_all(&stage)?;
    }
    std::fs::create_dir_all(&stage)?;

    let status = Command::new("cp")
        .args(["-R"])
        .arg(bundle)
        .arg(stage.join(BUNDLE_NAME))
        .status()
        .context("could not copy .app into dmg staging folder")?;
    if !status.success() {
        bail!("cp -R failed");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", stage.join("Applications"))?;

    let status = Command::new("hdiutil")
        .args([
            "create",
            "-volname",
            "Gravecord",
            "-srcfolder",
        ])
        .arg(&stage)
        .args(["-ov", "-format", "UDZO"])
        .arg(dmg_out)
        .status()
        .context("could not run hdiutil")?;
    let _ = std::fs::remove_dir_all(&stage);
    if !status.success() {
        bail!("hdiutil create failed");
    }
    Ok(())
}

fn write_checksums(dir: &Path, files: &[PathBuf]) -> Result<()> {
    let mut lines = Vec::with_capacity(files.len());
    for file in files {
        let bytes = std::fs::read(file)?;
        let digest = package::hex(&Sha256::digest(&bytes));
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .context("output file has no utf-8 name")?;
        lines.push(format!("{digest}  {name}\n"));
    }
    std::fs::write(dir.join("SHA256SUMS"), lines.concat())?;
    Ok(())
}

pub fn run_args(repo: &Path, args: &[&str]) -> Result<()> {
    let mut allow_dirty = false;
    let mut nightly = false;
    let mut target = DEFAULT_TARGET.to_owned();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match *arg {
            "--allow-dirty" => allow_dirty = true,
            "--channel" => match iter.next() {
                Some(&"nightly") => nightly = true,
                other => bail!("unknown channel {other:?}: only nightly"),
            },
            "--target" => match iter.next() {
                Some(t) => target = (*t).to_owned(),
                None => bail!("--target requires a triple"),
            },
            other => bail!(
                "unknown argument {other}: cargo xtask package-macos [--channel nightly] [--allow-dirty] [--target <triple>]"
            ),
        }
    }
    if !cfg!(target_os = "macos") {
        bail!("package-macos builds the macOS release and runs on macOS");
    }
    let source = package::read_source(repo)?;
    let skip_build = std::env::var_os("GRAVECORD_PACKAGE_SKIP_BUILD").is_some();
    if skip_build && !allow_dirty {
        bail!("GRAVECORD_PACKAGE_SKIP_BUILD needs --allow-dirty");
    }
    let dirty = package::verdict(&source, allow_dirty)? || skip_build;
    if skip_build && nightly {
        bail!("GRAVECORD_PACKAGE_SKIP_BUILD cannot make a nightly");
    }
    let base = package::app_version(repo)?;
    let version = if nightly {
        package::nightly_version(&base)?
    } else {
        base
    };
    if !skip_build {
        build(
            repo,
            &target,
            nightly.then_some(version.as_str()),
            &source.commit,
            dirty,
        )?;
    }

    let binary = repo.join(TARGET_DIR).join(&target).join("release").join(BIN_NAME);
    let assets = repo.join("app/assets");
    let icon = repo.join("app/assets/branding/gravecord/app/gravecord_256.png");
    let dist = if nightly {
        package::dist_dir(repo).join("nightly").join("macos")
    } else {
        package::dist_dir(repo).join("macos")
    };
    std::fs::create_dir_all(&dist)?;
    println!("version: {version}");
    println!("{}", package::commit_line(&source.commit, dirty));

    let bundle = dist.join(BUNDLE_NAME);
    assemble_bundle(&bundle, &binary, &assets, &icon, &version)?;

    let arch_label = if target.starts_with("aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let stem = format!("gravecord-{version}-{arch_label}-macos");
    let tarball = dist.join(format!("{stem}.tar.gz"));
    let tar_status = Command::new("tar")
        .current_dir(&dist)
        .args(["-czf"])
        .arg(&tarball)
        .arg(BUNDLE_NAME)
        .status()
        .context("could not run tar")?;
    if !tar_status.success() {
        bail!("tar failed");
    }

    let dmg = dist.join(format!("{stem}.dmg"));
    create_dmg(&bundle, &dmg)?;

    println!(
        "bundle: {} | dmg: {} ({:.1} MiB) | tar.gz: {} ({:.1} MiB)",
        bundle.display(),
        dmg.display(),
        std::fs::metadata(&dmg)?.len() as f64 / 1048576.0,
        tarball.display(),
        std::fs::metadata(&tarball)?.len() as f64 / 1048576.0,
    );

    write_checksums(&dist, &[dmg, tarball])?;
    Ok(())
}
