// SPDX-License-Identifier: 0BSD
mod clip;
mod mesh;
mod relief;
mod symmetry;

use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Report the best reflection plane and symmetry ties.
    Analyze(Job),
    /// Report symmetry and slice each mesh through its selected plane.
    Cut(Job),
    /// Shape front-facing GLBs into shallow relief with adjustable depth.
    Relief(ReliefJob),
    /// Check the local GLB importer and show supported inputs.
    Doctor {
        #[arg(long, default_value = "sculta")]
        sculta: PathBuf,
    },
}

#[derive(Args)]
struct Inputs {
    /// Input mesh file or folder to scan recursively.
    input: PathBuf,
    /// Directory for the individual results and reports.
    #[arg(long)]
    output_dir: PathBuf,
}

#[derive(Args)]
struct Job {
    #[command(flatten)]
    inputs: Inputs,
    /// Relative RMS error threshold, as a fraction of mesh diagonal.
    #[arg(long, default_value_t = 0.0025)]
    tolerance: f64,
    /// Sculta executable for importing GLB and ASCII STL.
    #[arg(long, default_value = "sculta")]
    sculta: PathBuf,
}

#[derive(Args)]
struct ReliefJob {
    #[command(flatten)]
    inputs: Inputs,
    #[command(flatten)]
    settings: relief::Options,
}

#[derive(Clone, Copy)]
enum FileTypes {
    Mesh,
    Glb,
}

impl FileTypes {
    fn supports(self, path: &Path) -> bool {
        match self {
            Self::Mesh => mesh::extension(path).is_some(),
            Self::Glb => mesh::extension(path) == Some("glb"),
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Mesh => "GLB or STL",
            Self::Glb => "GLB",
        }
    }
}

fn files_at(
    root: &Path,
    current: &Path,
    output: &Path,
    formats: FileTypes,
    paths: &mut Vec<PathBuf>,
) -> Result<()> {
    for entry in
        fs::read_dir(current).with_context(|| format!("read directory {}", current.display()))?
    {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() && path != output {
            files_at(root, &path, output, formats, paths)?;
        } else if kind.is_file() && formats.supports(&path) {
            paths.push(path.strip_prefix(root)?.to_owned());
        }
    }
    Ok(())
}

fn digest(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut stream = BufReader::new(File::open(path)?);
    let mut buffer = [0u8; 65536];
    loop {
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn persist(staged: tempfile::TempDir, target: &Path, names: &[&str]) -> Result<()> {
    if !target.exists() {
        match fs::rename(staged.path(), target) {
            Ok(()) => return Ok(()),
            // Another invocation may have published the same result.
            Err(_) if target.is_dir() => {}
            Err(error) => return Err(error).context("commit result directory"),
        }
    }
    ensure!(target.is_dir(), "result path is already a file");
    for name in names {
        ensure!(
            fs::read(target.join(name))
                .with_context(|| format!("existing result has no {name}"))?
                == fs::read(staged.path().join(name))?,
            "existing results differ; choose another output directory"
        );
    }
    Ok(())
}

fn stage(destination: &Path) -> Result<tempfile::TempDir> {
    let parent = destination.parent().context("result has no parent path")?;
    fs::create_dir_all(parent)?;
    tempfile::Builder::new()
        .prefix(".symmetry-cut-")
        .tempdir_in(parent)
        .context("stage mesh result")
}

fn process(
    root: &Path,
    relative: &Path,
    output: &Path,
    job: &Job,
    make_cut: bool,
) -> Result<&'static str> {
    let path = root.join(relative);
    let fingerprint = digest(&path)?;
    let (mesh, unit) = mesh::load(&path, &job.sculta)?;
    let glb = mesh::extension(&path) == Some("glb");
    let up = if glb {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let result = symmetry::analyze(&mesh, job.tolerance, up)?;
    let destination = output.join(relative);
    let staged = stage(&destination)?;
    let mut report = json!({
        "schema_version":1, "source":relative.to_string_lossy(), "source_sha256":fingerprint,
        "coordinate_system":unit, "source_triangles":mesh.len(), "symmetry":result,
    });
    let names = if make_cut {
        let mut half = clip::clip(&mesh, result.plane.normal, result.plane.offset);
        let file = if glb {
            mesh::write_glb(&staged.path().join("half.glb"), &mut half)?;
            "half.glb"
        } else {
            mesh::write_stl(&staged.path().join("half.stl"), &mut half)?;
            "half.stl"
        };
        report["cut"] =
            json!({"file":file,"triangles":half.len(),"kept_side":"positive","capped":false});
        vec!["symmetry.json", file]
    } else {
        vec!["symmetry.json"]
    };
    fs::write(
        staged.path().join("symmetry.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    persist(staged, &destination, &names)?;
    Ok("symmetry.json")
}

fn batch(
    inputs: &Inputs,
    formats: FileTypes,
    process: impl Fn(&Path, &Path, &Path) -> Result<&'static str>,
) -> Result<Value> {
    let input = inputs
        .input
        .canonicalize()
        .context("resolve input mesh or directory")?;
    fs::create_dir_all(&inputs.output_dir)?;
    let output = inputs.output_dir.canonicalize()?;
    let (root, paths) = if input.is_dir() {
        ensure!(
            input != output,
            "choose an output directory distinct from the input directory"
        );
        let mut paths = Vec::new();
        files_at(&input, &input, &output, formats, &mut paths)?;
        paths.sort();
        (input, paths)
    } else {
        ensure!(
            formats.supports(&input),
            "expected a {} mesh",
            formats.description()
        );
        let root = input
            .parent()
            .context("input has no parent directory")?
            .to_owned();
        let relative = PathBuf::from(input.file_name().context("input has no filename")?);
        (root, vec![relative])
    };
    if paths.is_empty() {
        bail!("no {} meshes found", formats.description());
    }
    let mut results = Vec::with_capacity(paths.len());
    let mut failures = 0;
    for path in &paths {
        match process(&root, path, &output) {
            Ok(report) => results.push(json!({
                "input":path.to_string_lossy(),
                "ok":true,
                "result":path.join(report).to_string_lossy()
            })),
            Err(error) => {
                failures += 1;
                eprintln!("{}: {error:#}", path.display());
                results.push(json!({
                    "input":path.to_string_lossy(),
                    "ok":false,
                    "error":format!("{error:#}")
                }));
            }
        }
    }
    Ok(json!({"ok":failures==0,"meshes":paths.len(),"failed":failures,"results":results}))
}

fn run_symmetry(job: Job, make_cut: bool) -> Result<Value> {
    ensure!(
        job.tolerance.is_finite() && job.tolerance > 0.0 && job.tolerance <= 0.1,
        "relative tolerance must be in (0, 0.1]"
    );
    batch(&job.inputs, FileTypes::Mesh, |root, relative, output| {
        process(root, relative, output, &job, make_cut)
    })
}

fn run_relief(job: ReliefJob) -> Result<Value> {
    let settings = job.settings.resolve()?;
    batch(&job.inputs, FileTypes::Glb, |root, relative, output| {
        let source = fs::read(root.join(relative)).context("read source GLB")?;
        let destination = output.join(relative);
        let staged = stage(&destination)?;
        let file = "relief.glb";
        let report = "relief.json";
        let geometry = relief::write(&source, settings, &staged.path().join(file))?;
        let detail = json!({
            "schema_version":1,
            "source":relative.to_string_lossy(),
            "source_sha256":format!("{:x}", Sha256::digest(&source)),
            "file":file,
            "settings":settings,
            "geometry":geometry,
        });
        fs::write(
            staged.path().join(report),
            serde_json::to_vec_pretty(&detail)?,
        )?;
        persist(staged, &destination, &[file, report])?;
        Ok(report)
    })
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    let result = match command {
        Action::Analyze(job) => run_symmetry(job, false),
        Action::Cut(job) => run_symmetry(job, true),
        Action::Relief(job) => run_relief(job),
        Action::Doctor { sculta } => {
            let importer = Command::new(sculta)
                .arg("--version")
                .output()
                .ok()
                .filter(|out| out.status.success());
            Ok(
                json!({"ok":true,"auth_required":false,"binary_stl_import":true,"native_glb_relief":true,"sculta_import_available":importer.is_some(),
                      "sculta_version":importer.map(|out|String::from_utf8_lossy(&out.stdout).trim().to_owned())}),
            )
        }
    };
    match result {
        Ok(report) => {
            println!("{report}");
            if report["ok"] == true {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("{error:#}");
            println!("{}", json!({"ok":false,"error":format!("{error:#}")}));
            ExitCode::from(2)
        }
    }
}
