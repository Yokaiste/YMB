use super::*;
use std::io::{Seek, SeekFrom};

const MAGIC: &[u8; 16] = b"YMB-DEPLOY-V1\0\0\0";
const TRAILER: u64 = 88;

pub fn read(path: &Path) -> Result<Option<Installer>> {
    let mut file = fs::File::open(path).map_err(|e| Diagnostic::io(path, e))?;
    let length = file.metadata().map_err(|e| Diagnostic::io(path, e))?.len();
    if length < TRAILER {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-(TRAILER as i64)))
        .map_err(|e| Diagnostic::io(path, e))?;
    let mut trailer = [0; TRAILER as usize];
    file.read_exact(&mut trailer)
        .map_err(|e| Diagnostic::io(path, e))?;
    if &trailer[72..] != MAGIC {
        return Ok(None);
    }
    let size = u64::from_le_bytes(trailer[64..72].try_into().unwrap());
    if size > 1024 * 1024 || size > length - TRAILER {
        return Err(error(crate::messages::text(
            "deploy.payload.read.invalid_deploy_configuration_length",
        )));
    }
    file.seek(SeekFrom::Start(length - TRAILER - size))
        .map_err(|e| Diagnostic::io(path, e))?;
    let mut data = vec![0; size as usize];
    file.read_exact(&mut data)
        .map_err(|e| Diagnostic::io(path, e))?;
    if ymb_core::hash(&data).as_bytes() != &trailer[..64] {
        return Err(error(crate::messages::text(
            "deploy.payload.read.deploy_configuration_checksum_mismatch",
        )));
    }
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|e| error(e.to_string()))
}

pub fn write(builder: &Path, target: &Path, installer: &Installer) -> Result<()> {
    if read(builder)?.is_some() {
        return Err(error(crate::messages::text(
            "deploy.payload.write.use_an_ordinary_ymb_executable_to_create",
        )));
    }
    let data = serde_json::to_vec(installer).map_err(|e| error(e.to_string()))?;
    if data.len() > 1024 * 1024 {
        return Err(error(crate::messages::text(
            "deploy.payload.write.deploy_configuration_exceeds_1_mib",
        )));
    }
    if let Some(parent) = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
    }
    let temporary = paths::temporary_sibling(target);
    let result = (|| -> Result<()> {
        let mut source = fs::File::open(builder).map_err(|e| Diagnostic::io(builder, e))?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| Diagnostic::io(&temporary, e))?;
        std::io::copy(&mut source, &mut file).map_err(|e| Diagnostic::io(&temporary, e))?;
        for bytes in [
            data.as_slice(),
            ymb_core::hash(&data).as_bytes(),
            &(data.len() as u64).to_le_bytes(),
            MAGIC,
        ] {
            file.write_all(bytes)
                .map_err(|e| Diagnostic::io(&temporary, e))?;
        }
        file.sync_all().map_err(|e| Diagnostic::io(&temporary, e))?;
        drop(file);
        paths::rename(&temporary, target).map_err(|e| Diagnostic::io(target, e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deploy_payloads_round_trip_and_reject_corruption() {
        let temp = tempfile::tempdir().unwrap();
        let builder = temp.path().join("YMB.exe");
        let target = temp.path().join("Deploy.exe");
        paths::write_atomic(&builder, b"MZ builder fixture").unwrap();
        assert!(read(&builder).unwrap().is_none());
        let installer = Installer::from_config(
            "Example",
            &config::load::<ModConfig>(&{
                let path = temp.path().join("ymb.mod.yaml");
                paths::write_atomic(
                    &path,
                    format!(
                        "version: {}\nid: example\nname: Example\nrelease:\n  url: https://example.com/Example-config.zip\n  prereleaseUrl: https://example.com/preview/Example-config.zip\ndependencies:\n  - url: https://example.com/Dep-config.zip\n    prereleaseUrl: https://example.com/preview/Dep-config.zip\n",
                        ymb_core::metadata::CONFIG_VERSION
                    ),
                )
                .unwrap();
                path
            })
            .unwrap()
            .0,
            true,
        )
        .unwrap();
        write(&builder, &target, &installer).unwrap();
        let decoded = read(&target).unwrap().unwrap();
        assert_eq!(decoded.project.id, "example");
        assert!(decoded.prerelease);
        assert_eq!(
            decoded.project.prerelease_url.as_deref(),
            Some("https://example.com/preview/Example-config.zip")
        );
        assert_eq!(
            decoded.project.dependencies[0].prerelease_url.as_deref(),
            Some("https://example.com/preview/Dep-config.zip")
        );
        // Legacy payload JSON without prereleaseUrl or prerelease must still deserialize cleanly.
        let legacy: Installer = serde_json::from_value(json!({
            "project": {
                "name": "Legacy",
                "id": "legacy",
                "url": "https://example.com/Legacy-config.zip",
                "dependencies": [{"url": "https://example.com/Dep-config.zip"}]
            },
            "version": "1.0.0"
        }))
        .unwrap();
        assert!(!legacy.prerelease);
        assert!(legacy.project.prerelease_url.is_none());
        assert!(legacy.project.dependencies[0].prerelease_url.is_none());
        assert!(write(&target, &temp.path().join("nested.exe"), &installer).is_err());
        let mut bytes = fs::read(&target).unwrap();
        bytes[20] ^= 1;
        paths::write_atomic(&target, bytes).unwrap();
        assert!(read(&target).is_err());
    }
}
