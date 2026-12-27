//! `cargo xtask package-macos [--channel stable|nightly] [--allow-dirty] [--target <triple>]`, run on macOS:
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
const STABLE_FEED: &str =
    "https://github.com/mor3a/gravecord-x86macOS/releases/latest/download/appcast.xml";
const NIGHTLY_FEED: &str =
    "https://github.com/mor3a/gravecord-x86macOS/releases/download/nightly/appcast.xml";

struct Sparkle {
    framework: PathBuf,
    public_key: String,
}

impl Sparkle {
    fn from_env() -> Result<Option<Self>> {
        let dir = std::env::var_os("GRAVECORD_SPARKLE_DIR");
        let key = std::env::var("GRAVECORD_SPARKLE_PUBLIC_KEY").unwrap_or_default();
        let Some(dir) = dir else {
            if !key.is_empty() {
                bail!("GRAVECORD_SPARKLE_PUBLIC_KEY requires GRAVECORD_SPARKLE_DIR");
            }
            return Ok(None);
        };
        let framework = PathBuf::from(dir).join("Sparkle.framework");
        if !framework.join("Sparkle").is_file() {
            bail!("Sparkle binary missing in {}", framework.display());
        }
        if key.len() != 44
            || !key.ends_with('=')
            || !key.as_bytes()[..43]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
        {
            bail!("GRAVECORD_SPARKLE_PUBLIC_KEY must be a base64 Sparkle Ed25519 public key");
        }
        Ok(Some(Self {
            framework,
            public_key: key,
        }))
    }

    fn plist_keys(&self, nightly: bool) -> String {
        let default_feed = if nightly { NIGHTLY_FEED } else { STABLE_FEED };
        let key = &self.public_key;
        format!(
            r#"	<key>SUFeedURL</key>
	<string>{default_feed}</string>
	<key>GravecordStableAppcastURL</key>
	<string>{STABLE_FEED}</string>
	<key>GravecordNightlyAppcastURL</key>
	<string>{NIGHTLY_FEED}</string>
	<key>SUPublicEDKey</key>
	<string>{key}</string>
	<key>SUEnableAutomaticChecks</key>
	<true/>
	<key>SUAllowsAutomaticUpdates</key>
	<true/>
	<key>SUVerifyUpdateBeforeExtraction</key>
	<true/>
	<key>SURequireSignedFeed</key>
	<true/>
	<key>SURequireFeedBundleIdentifier</key>
	<true/>
"#
        )
    }
}

fn numeric_version(value: &str) -> bool {
    let parts: Vec<_> = value.split('.').collect();
    (1..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn info_plist(version: &str, build_number: &str, sparkle_keys: &str) -> String {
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
	<string>{build_number}</string>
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
	<key>NSUserActivityTypes</key>
	<array>
		<string>INSendMessageIntent</string>
	</array>
{sparkle_keys}</dict>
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

fn build_icns(png_1024: &Path, icns_out: &Path) -> Result<()> {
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
        ("icon_256x256@2x.png", 512),
        ("icon_512x512.png", 512),
        ("icon_512x512@2x.png", 1024),
    ];
    for (name, px) in sizes {
        let dest = iconset.join(name);
        let status = Command::new("sips")
            .args(["-z", &px.to_string(), &px.to_string()])
            .arg(png_1024)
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
    icon_1024: &Path,
    info_plist: &str,
    sparkle: Option<&Sparkle>,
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

    std::fs::write(contents.join("Info.plist"), info_plist)?;
    package::mirror(assets, &resources_dir.join("assets"))?;
    build_icns(icon_1024, &resources_dir.join("AppIcon.icns"))?;

    if let Some(sparkle) = sparkle {
        let frameworks = contents.join("Frameworks");
        std::fs::create_dir(&frameworks)?;
        let status = Command::new("ditto")
            .arg(&sparkle.framework)
            .arg(frameworks.join("Sparkle.framework"))
            .status()
            .context("could not copy the Sparkle framework")?;
        if !status.success() {
            bail!("ditto failed for Sparkle.framework");
        }
    }

    let status = Command::new("codesign")
        .args(["--force", "--sign", "-"])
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
        .args(["create", "-volname", "Gravecord", "-srcfolder"])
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
                Some(&"stable") => nightly = false,
                other => bail!("unknown channel {other:?}: use stable or nightly"),
            },
            "--target" => match iter.next() {
                Some(t) => target = (*t).to_owned(),
                None => bail!("--target requires a triple"),
            },
            other => bail!(
                "unknown argument {other}: cargo xtask package-macos [--channel stable|nightly] [--allow-dirty] [--target <triple>]"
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
    if !numeric_version(&base) || base.split('.').count() != 3 {
        bail!("app/Cargo.toml version must have three numeric components for macOS");
    }
    let ci_build_number = std::env::var("GRAVECORD_MACOS_BUILD_NUMBER").ok();
    let build_number = ci_build_number.as_deref().unwrap_or(&base);
    if !numeric_version(build_number) {
        bail!("GRAVECORD_MACOS_BUILD_NUMBER must have one to three numeric components");
    }
    let sparkle = Sparkle::from_env()?;
    let sparkle_keys = sparkle
        .as_ref()
        .map(|s| s.plist_keys(nightly))
        .unwrap_or_default();
    let version = if nightly {
        package::nightly_version(&base)?
    } else {
        base.clone()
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

    let binary = repo
        .join(TARGET_DIR)
        .join(&target)
        .join("release")
        .join(BIN_NAME);
    let assets = repo.join("app/assets");
    let icon = repo.join("packaging/macos/gravecord_1024.png");
    let dist = if nightly {
        package::dist_dir(repo).join("nightly").join("macos")
    } else {
        package::dist_dir(repo).join("macos")
    };
    std::fs::create_dir_all(&dist)?;
    println!("version: {version}");
    println!("{}", package::commit_line(&source.commit, dirty));

    let bundle = dist.join(BUNDLE_NAME);
    assemble_bundle(
        &bundle,
        &binary,
        &assets,
        &icon,
        &info_plist(&base, build_number, &sparkle_keys),
        sparkle.as_ref(),
    )?;

    let arch_label = if target.starts_with("aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    // Release retries use different archive names so an existing appcast always
    // describes the exact archive it signed until the new feed is published.
    let stem = match ci_build_number {
        Some(number) => format!("gravecord-{version}-{number}-{arch_label}-macos"),
        None => format!("gravecord-{version}-{arch_label}-macos"),
    };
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
