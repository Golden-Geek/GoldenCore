//! Device-independent Shader Model 5 bytecode. The caller owns the cache directory.
use super::{MAX_STAGE_BYTES, ProcedureProgram};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const FORMAT: &[u8] = b"Golden D3D11 procedure with setup, SM5 flags 0, v1";
const DIGEST_BYTES: usize = 32;
const MAX_ENTRY_BYTES: usize = 4 * (4 + MAX_STAGE_BYTES) + DIGEST_BYTES;
const MAX_ENTRIES: usize = 64;

impl ProcedureProgram {
    /// Reuse compiled trusted HLSL from a private app cache, falling back to FXC on a miss.
    /// Call from a preparation worker. Never use a directory supplied by a project.
    pub fn compile_hlsl_with_setup_cached(source: &str, directory: &Path) -> Result<Self, String> {
        if source.is_empty() || source.len() > crate::shader::MAX_SOURCE_BYTES {
            return Err("GPU procedure source is empty or too large".into());
        }
        let key = Sha256::new().chain_update(FORMAT).chain_update(source).finalize();
        let path = directory.join(format!("{key:x}.dxbc"));
        if let Some(program) = read(&path, &key) {
            return Ok(program);
        }
        let program = Self::compile_hlsl_with_setup(source)?;
        if store(&path, &key, &program).is_ok() {
            prune(directory);
        }
        Ok(program)
    }
}

fn read(path: &Path, key: &[u8]) -> Option<ProcedureProgram> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take((MAX_ENTRY_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_ENTRY_BYTES {
        return None;
    }
    let (stages, digest) = bytes.split_at_checked(bytes.len().checked_sub(DIGEST_BYTES)?)?;
    if &Sha256::new().chain_update(key).chain_update(stages).finalize()[..] != digest {
        return None;
    }
    let mut remaining = stages;
    let mut stages = [&[][..]; 4];
    for stage in &mut stages {
        let (size, payload) = remaining.split_at_checked(4)?;
        let size = u32::from_le_bytes(size.try_into().ok()?) as usize;
        (*stage, remaining) = payload.split_at_checked(size)?;
    }
    if !remaining.is_empty() {
        return None;
    }
    let [advance, vertex, pixel, setup] = stages;
    ProcedureProgram::from_d3d11_bytecode(advance, vertex, pixel, Some(setup)).ok()
}

fn store(path: &Path, key: &[u8], program: &ProcedureProgram) -> io::Result<()> {
    let bytecode = program
        .d3d11()
        .ok_or_else(|| io::Error::other("expected D3D11 bytecode"))?;
    let setup = bytecode
        .setup
        .as_deref()
        .ok_or_else(|| io::Error::other("missing D3D11 setup stage"))?;
    let mut stages = Vec::new();
    for stage in [
        bytecode.compute.as_slice(),
        bytecode.vertex.as_slice(),
        bytecode.pixel.as_slice(),
        setup,
    ] {
        stages.extend_from_slice(&(stage.len() as u32).to_le_bytes());
        stages.extend_from_slice(stage);
    }
    let digest = Sha256::new().chain_update(key).chain_update(&stages).finalize();
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("missing shader cache directory"))?;
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&stages)?;
    file.write_all(&digest)?;
    // Publish a complete entry even when two renderers finish the same compile together.
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn prune(directory: &Path) {
    let Ok(files) = fs::read_dir(directory) else { return };
    let mut entries = files
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let hash = name.to_str()?.strip_suffix(".dxbc")?;
            if hash.len() != 64
                || !hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !entry.file_type().ok()?.is_file()
            {
                return None;
            }
            Some((entry.metadata().ok()?.modified().ok()?, entry.path()))
        })
        .collect::<Vec<(_, PathBuf)>>();
    if entries.len() > MAX_ENTRIES {
        entries.sort_unstable();
        let excess = entries.len() - MAX_ENTRIES;
        for (_, path) in entries.into_iter().take(excess) {
            let _ = fs::remove_file(path);
        }
    }
}
