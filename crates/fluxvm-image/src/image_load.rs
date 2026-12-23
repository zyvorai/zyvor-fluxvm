// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `docker load`: put the images of a `docker save` / `podman save` archive into the blob store, and remember which tags
//! name them, so a later `create`/`run` of that tag finds them without the network.
//!
//! The archive is a tar (optionally gzip or zstd) with a top-level `manifest.json`:
//! `[{"Config": "<path>", "RepoTags": ["alpine:3.22"], "Layers": ["<path>", ...]}]`. Each layer is copied into the blob
//! store under the sha256 of the bytes as stored (`Compression::None` for a plain tar, gzip or zstd when it says so), the
//! way a registry pull stores them, so the rootfs builders cannot tell the two apart.
//!
//! Not supported, and refused with a message: archives that are only an OCI layout (`index.json` without `manifest.json`,
//! e.g. `skopeo copy ... oci-archive:`), images that are not `linux`, and archives with a symlinked or missing layer.
//! A tar entry's name is only ever compared with the names in `manifest.json`; nothing is extracted by path.

use crate::oci_registry::{
    BlobStore, Compression, ConfigDoc, ImageRef, Layer, PulledImage, sha256_digest, validate_digest,
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// A config or manifest bigger than this is not an image config.
const MAX_JSON: u64 = 16 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct ManifestEntry {
    #[serde(rename = "Config")]
    config: String,
    #[serde(rename = "RepoTags", default)]
    repo_tags: Option<Vec<String>>,
    #[serde(rename = "Layers", default)]
    layers: Vec<String>,
}

/// One image the archive held.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Loaded {
    /// The tags as the archive named them (`alpine:3.22`), empty for an image saved by ID.
    pub tags: Vec<String>,
    /// `sha256:<config digest>`, which `docker images` shows as the image ID.
    pub image_id: String,
    pub architecture: String,
    pub layers: usize,
}

/// Where the tag index lives: `<store root>/loaded`.
fn index_dir(store: &BlobStore) -> PathBuf {
    store.root().join("loaded")
}

/// The key an index file is named and looked up by: the normalised reference, or the image ID.
fn key_for(reference: &str) -> Option<String> {
    if reference.starts_with("sha256:") {
        validate_digest(reference).ok()?;
        return Some(reference.to_string());
    }
    ImageRef::parse(reference).ok().map(|r| r.to_string())
}

fn index_path(store: &BlobStore, key: &str) -> PathBuf {
    index_dir(store).join(format!(
        "{}.json",
        hex::encode(Sha256::digest(key.as_bytes()))
    ))
}

/// The archive's bytes as a reader, undoing gzip or zstd compression of the whole file.
fn open(path: &Path) -> Result<Box<dyn Read>> {
    let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut magic = [0u8; 4];
    let n = f.read(&mut magic)?;
    drop(f);
    let f = File::open(path)?;
    Ok(match &magic[..n] {
        [0x1f, 0x8b, ..] => Box::new(flate2::read::GzDecoder::new(f)),
        [0x28, 0xb5, 0x2f, 0xfd] => Box::new(zstd::stream::read::Decoder::new(f)?),
        _ => Box::new(f),
    })
}

fn entry_name(e: &tar::Entry<'_, impl Read>) -> String {
    let p = e
        .path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    p.trim_start_matches("./").to_string()
}

fn read_capped(r: &mut impl Read, what: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    r.take(MAX_JSON + 1).read_to_end(&mut out)?;
    if out.len() as u64 > MAX_JSON {
        bail!("{what} is larger than {} MiB", MAX_JSON / (1024 * 1024));
    }
    Ok(out)
}

/// Copies one layer into the store as it streams past: hashes the stored bytes and notes how they are compressed.
fn store_layer(store: &BlobStore, r: &mut impl Read) -> Result<(String, u64, Compression)> {
    let dir = store.blobs_dir();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".part-load-{}-{}", std::process::id(), uniq()));
    let result = (|| -> Result<(String, u64, Compression)> {
        let mut out = File::create(&tmp)?;
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let mut first = [0u8; 4];
        let mut have = 0usize;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if have < 4 {
                let take = (4 - have).min(n);
                first[have..have + take].copy_from_slice(&buf[..take]);
                have += take;
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n])?;
            size += n as u64;
        }
        out.flush()?;
        let compression = match &first[..have] {
            [0x1f, 0x8b, ..] => Compression::Gzip,
            [0x28, 0xb5, 0x2f, 0xfd] => Compression::Zstd,
            _ => Compression::None,
        };
        Ok((
            format!("sha256:{}", hex::encode(hash.finalize())),
            size,
            compression,
        ))
    })();
    match result {
        Ok((digest, size, compression)) => {
            let dest = store.path(&digest)?;
            if dest.is_file() {
                let _ = std::fs::remove_file(&tmp);
            } else {
                std::fs::rename(&tmp, &dest)?;
            }
            Ok((digest, size, compression))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn uniq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

/// Loads every image in `archive` into `store` and indexes its tags. Blocking: run it on a blocking thread.
pub fn load_archive(store: &BlobStore, archive: &Path) -> Result<Vec<Loaded>> {
    // Pass 1: only `manifest.json` (and whether this is an OCI layout), so a huge archive is not buffered.
    let mut manifest: Option<Vec<ManifestEntry>> = None;
    let mut saw_index = false;
    let mut tar = tar::Archive::new(open(archive)?);
    for e in tar
        .entries()
        .context("reading the archive: not a tar file")?
    {
        let mut e = e.context("reading the archive")?;
        match entry_name(&e).as_str() {
            "manifest.json" => {
                let raw = read_capped(&mut e, "manifest.json")?;
                manifest = Some(
                    serde_json::from_slice(&raw)
                        .context("manifest.json is not a docker-archive manifest")?,
                );
            }
            "index.json" => saw_index = true,
            _ => {}
        }
    }
    let Some(manifest) = manifest else {
        if saw_index {
            bail!(
                "this is an OCI layout archive (index.json, no manifest.json), which is not supported yet; \
                 `docker save` and `podman save` write the supported format"
            );
        }
        bail!(
            "not a docker image archive: no manifest.json (made by `docker save` or `podman save`?)"
        );
    };
    if manifest.is_empty() {
        bail!("the archive holds no images");
    }
    let config_paths: HashSet<&str> = manifest
        .iter()
        .map(|m| m.config.trim_start_matches("./"))
        .collect();
    let layer_paths: HashSet<&str> = manifest
        .iter()
        .flat_map(|m| m.layers.iter().map(|l| l.trim_start_matches("./")))
        .collect();

    // Pass 2: the configs into memory, the layers straight into the store.
    let mut configs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut stored: BTreeMap<String, (String, u64, Compression)> = BTreeMap::new();
    let mut tar = tar::Archive::new(open(archive)?);
    for e in tar.entries()? {
        let mut e = e.context("reading the archive")?;
        let name = entry_name(&e);
        let is_config = config_paths.contains(name.as_str());
        let is_layer = layer_paths.contains(name.as_str());
        if !is_config && !is_layer {
            continue;
        }
        if !e.header().entry_type().is_file() {
            bail!(
                "{name} in the archive is not a regular file (a link?); `docker save` output was expected"
            );
        }
        if is_config {
            configs.insert(name, read_capped(&mut e, "an image config")?);
        } else if let std::collections::btree_map::Entry::Vacant(slot) = stored.entry(name.clone())
        {
            let r = store_layer(store, &mut e).with_context(|| format!("storing layer {name}"))?;
            slot.insert(r);
        }
    }

    let mut loaded = Vec::new();
    for m in &manifest {
        loaded.push(index_image(store, m, &configs, &stored)?);
    }
    Ok(loaded)
}

fn index_image(
    store: &BlobStore,
    m: &ManifestEntry,
    configs: &BTreeMap<String, Vec<u8>>,
    stored: &BTreeMap<String, (String, u64, Compression)>,
) -> Result<Loaded> {
    let cfg_name = m.config.trim_start_matches("./");
    let cfg_bytes = configs
        .get(cfg_name)
        .with_context(|| format!("the archive has no config file {cfg_name}"))?;
    let cfg: ConfigDoc = serde_json::from_slice(cfg_bytes)
        .with_context(|| format!("{cfg_name} is not an image config"))?;
    if !cfg.os.is_empty() && cfg.os != "linux" {
        bail!("{cfg_name}: the image is for {}, not linux", cfg.os);
    }
    let architecture = match cfg.architecture.as_str() {
        "arm64" | "amd64" => cfg.architecture.clone(),
        "" => bail!("{cfg_name}: the image config names no architecture"),
        other => bail!("{cfg_name}: architecture {other} is not supported (arm64 or amd64)"),
    };
    if cfg.rootfs.diff_ids.len() != m.layers.len() {
        bail!(
            "{cfg_name}: {} layers in the manifest but {} diff_ids in the config",
            m.layers.len(),
            cfg.rootfs.diff_ids.len()
        );
    }
    let config_digest = sha256_digest(cfg_bytes);
    store.put(&config_digest, cfg_bytes)?;
    let mut layers = Vec::with_capacity(m.layers.len());
    for (path, diff_id) in m.layers.iter().zip(&cfg.rootfs.diff_ids) {
        validate_digest(diff_id)?;
        let (digest, size, compression) = stored
            .get(path.trim_start_matches("./"))
            .with_context(|| format!("the archive has no layer file {path}"))?;
        if *compression == Compression::None && digest != diff_id {
            bail!(
                "layer {path} does not match the image config (corrupt archive?): {digest} is not {diff_id}"
            );
        }
        layers.push(Layer {
            digest: digest.clone(),
            size: *size,
            compression: *compression,
            diff_id: diff_id.clone(),
        });
    }
    // A loaded image has no registry manifest; this stands in for it as the rootfs cache key.
    let manifest_digest = sha256_digest(
        serde_json::json!({
            "loaded": true,
            "config": config_digest,
            "layers": layers.iter().map(|l| l.digest.as_str()).collect::<Vec<_>>(),
        })
        .to_string()
        .as_bytes(),
    );
    let tags: Vec<String> = m
        .repo_tags
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !t.is_empty() && t != "<none>:<none>")
        .collect();
    let mut keys: Vec<String> = Vec::new();
    for t in &tags {
        keys.push(
            ImageRef::parse(t)
                .with_context(|| format!("RepoTag {t:?}"))?
                .to_string(),
        );
    }
    keys.push(config_digest.clone());
    std::fs::create_dir_all(index_dir(store))?;
    for key in &keys {
        let image = PulledImage {
            reference: key.clone(),
            manifest_digest: manifest_digest.clone(),
            config_digest: config_digest.clone(),
            config: cfg.config.clone().unwrap_or_default(),
            layers: layers.clone(),
            architecture: architecture.clone(),
        };
        let path = index_path(store, key);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&image)?)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(Loaded {
        tags,
        image_id: config_digest,
        architecture,
        layers: layers.len(),
    })
}

/// The loaded image `reference` (a tag, or an image ID) names for `architecture` (`arm64` or `amd64`), when every blob it needs is
/// still in the store. `None` means "ask the registry", as before.
pub fn find_loaded(store: &BlobStore, reference: &str, architecture: &str) -> Option<PulledImage> {
    let key = key_for(reference)?;
    let raw = std::fs::read(index_path(store, &key)).ok()?;
    let image: PulledImage = serde_json::from_slice(&raw).ok()?;
    if image.architecture != architecture
        || !store.has(&image.config_digest)
        || image.layers.iter().any(|l| !store.has(&l.digest))
    {
        return None;
    }
    Some(image)
}

/// Every blob a loaded image needs, so a prune that removes blobs nothing builds from keeps them.
pub fn loaded_blobs(store: &BlobStore) -> HashSet<String> {
    let mut keep = HashSet::new();
    let Ok(rd) = std::fs::read_dir(index_dir(store)) else {
        return keep;
    };
    for f in rd.flatten() {
        if let Some(image) = std::fs::read(f.path())
            .ok()
            .and_then(|b| serde_json::from_slice::<PulledImage>(&b).ok())
        {
            keep.insert(image.config_digest);
            keep.extend(image.layers.into_iter().map(|l| l.digest));
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A tar holding one file, as a layer.
    fn layer_tar(name: &str, body: &[u8]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, name, body).unwrap();
        b.into_inner().unwrap()
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    struct Img {
        tags: Vec<&'static str>,
        arch: &'static str,
        os: &'static str,
        layers: Vec<Vec<u8>>,
        /// what to write as each layer's file (defaults to the layer bytes)
        layer_files: Option<Vec<Vec<u8>>>,
        diff_ids: Option<Vec<String>>,
    }

    impl Img {
        fn new(tags: Vec<&'static str>) -> Self {
            Self {
                tags,
                arch: "amd64",
                os: "linux",
                layers: vec![layer_tar("a.txt", b"one"), layer_tar("b.txt", b"two")],
                layer_files: None,
                diff_ids: None,
            }
        }
    }

    /// `docker save` layout: `<id>/layer.tar`, `<hex>.json`, `manifest.json`.
    fn archive(images: &[Img], extra_entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        let mut manifest = Vec::new();
        for (i, img) in images.iter().enumerate() {
            let diff_ids = img
                .diff_ids
                .clone()
                .unwrap_or_else(|| img.layers.iter().map(|l| sha256_digest(l)).collect());
            let cfg = serde_json::json!({
                "architecture": img.arch, "os": img.os,
                "config": {"Cmd": ["sh"], "Env": ["PATH=/bin"], "User": "nobody"},
                "rootfs": {"type": "layers", "diff_ids": diff_ids},
            })
            .to_string();
            let cfg_name = format!("cfg{i}.json");
            let files = img
                .layer_files
                .clone()
                .unwrap_or_else(|| img.layers.clone());
            let mut names = Vec::new();
            for (j, l) in files.iter().enumerate() {
                let n = format!("layer{i}{j}/layer.tar");
                let mut h = tar::Header::new_gnu();
                h.set_size(l.len() as u64);
                h.set_mode(0o644);
                h.set_cksum();
                b.append_data(&mut h, &n, Cursor::new(l)).unwrap();
                names.push(n);
            }
            let mut h = tar::Header::new_gnu();
            h.set_size(cfg.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, &cfg_name, cfg.as_bytes()).unwrap();
            manifest.push(
                serde_json::json!({"Config": cfg_name, "RepoTags": img.tags, "Layers": names}),
            );
        }
        for (n, body) in extra_entries {
            // the name goes into the header as is: the tar builder itself refuses `..`, which is what a hostile archive has
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..n.len()].copy_from_slice(n.as_bytes());
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            h.set_cksum();
            b.append(&h, *body).unwrap();
        }
        let m = serde_json::to_vec(&manifest).unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_size(m.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "manifest.json", m.as_slice())
            .unwrap();
        b.into_inner().unwrap()
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn store() -> (tempfile::TempDir, BlobStore) {
        let d = tempfile::tempdir().unwrap();
        let s = BlobStore::new(d.path().join("oci"));
        (d, s)
    }

    #[test]
    fn a_docker_save_archive_loads_and_its_tags_are_found_by_any_spelling() {
        let (d, s) = store();
        let img = Img::new(vec!["alpine:3.22", "example.com/team/app:v1"]);
        let l0 = sha256_digest(&img.layers[0]);
        let a = write(d.path(), "a.tar", &archive(&[img], &[]));
        let out = load_archive(&s, &a).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].tags, ["alpine:3.22", "example.com/team/app:v1"]);
        assert_eq!(out[0].layers, 2);
        assert!(
            s.has(&l0),
            "the layer is in the blob store under its own digest"
        );
        assert!(s.has(&out[0].image_id), "so is the config");
        for spelling in [
            "alpine:3.22",
            "docker.io/library/alpine:3.22",
            "library/alpine:3.22",
            "example.com/team/app:v1",
        ] {
            let p = find_loaded(&s, spelling, "amd64")
                .unwrap_or_else(|| panic!("{spelling} not found"));
            assert_eq!(p.layers.len(), 2);
            assert_eq!(
                p.config.user.as_deref(),
                Some("nobody"),
                "the image's own config comes through"
            );
            assert!(p.layers.iter().all(|l| l.compression == Compression::None));
        }
        // by image ID too, and only for the architecture it is
        assert!(find_loaded(&s, &out[0].image_id, "amd64").is_some());
        assert!(
            find_loaded(&s, "alpine:3.22", "arm64").is_none(),
            "an amd64 image is not an arm64 one"
        );
        assert!(
            find_loaded(&s, "alpine:3.21", "amd64").is_none(),
            "an unloaded tag asks the registry"
        );
        assert!(find_loaded(&s, "not a ref", "amd64").is_none());
    }

    #[test]
    fn gzip_and_zstd_archives_and_layers_are_stored_as_they_come() {
        let (d, s) = store();
        let mut img = Img::new(vec!["gz:1"]);
        let plain = img.layers.clone();
        img.layer_files = Some(plain.iter().map(|l| gz(l)).collect());
        let whole = gz(&archive(&[img], &[]));
        let a = write(d.path(), "a.tar.gz", &whole);
        load_archive(&s, &a).unwrap();
        let p = find_loaded(&s, "gz:1", "amd64").unwrap();
        assert!(
            p.layers.iter().all(|l| l.compression == Compression::Gzip),
            "gzip layers keep their compression"
        );
        assert_eq!(
            p.layers[0].digest,
            sha256_digest(&gz(&plain[0])),
            "the digest is of the stored bytes"
        );
        assert_eq!(
            p.layers[0].diff_id,
            sha256_digest(&plain[0]),
            "the diff_id stays the uncompressed digest"
        );
        let z = zstd::encode_all(archive(&[Img::new(vec!["z:1"])], &[]).as_slice(), 1).unwrap();
        load_archive(&s, &write(d.path(), "z.tar.zst", &z)).unwrap();
        assert!(find_loaded(&s, "z:1", "amd64").is_some());
    }

    #[test]
    fn an_image_saved_by_id_is_found_by_id_only() {
        let (d, s) = store();
        let a = write(d.path(), "a.tar", &archive(&[Img::new(vec![])], &[]));
        let out = load_archive(&s, &a).unwrap();
        assert!(out[0].tags.is_empty());
        assert!(find_loaded(&s, &out[0].image_id, "amd64").is_some());
    }

    #[test]
    fn a_second_load_moves_the_tag_and_shared_layers_are_stored_once() {
        let (d, s) = store();
        load_archive(
            &s,
            &write(d.path(), "1.tar", &archive(&[Img::new(vec!["app:1"])], &[])),
        )
        .unwrap();
        let mut next = Img::new(vec!["app:1"]);
        next.layers[1] = layer_tar("c.txt", b"three");
        let blobs_before = std::fs::read_dir(s.blobs_dir()).unwrap().count();
        load_archive(&s, &write(d.path(), "2.tar", &archive(&[next], &[]))).unwrap();
        let blobs_after = std::fs::read_dir(s.blobs_dir()).unwrap().count();
        assert_eq!(
            blobs_after,
            blobs_before + 2,
            "one new layer and one new config; the shared layer is not stored twice"
        );
        let p = find_loaded(&s, "app:1", "amd64").unwrap();
        assert_eq!(
            p.layers[1].diff_id,
            sha256_digest(&layer_tar("c.txt", b"three")),
            "the tag names the newer image"
        );
    }

    #[test]
    fn what_cannot_be_loaded_is_refused_with_the_reason() {
        let (d, s) = store();
        let try_it = |name: &str, bytes: Vec<u8>| {
            load_archive(&s, &write(d.path(), name, &bytes))
                .unwrap_err()
                .to_string()
        };
        let mut win = Img::new(vec!["w:1"]);
        win.os = "windows";
        assert!(try_it("w.tar", archive(&[win], &[])).contains("not linux"));
        let mut odd = Img::new(vec!["o:1"]);
        odd.arch = "riscv64";
        assert!(try_it("o.tar", archive(&[odd], &[])).contains("riscv64"));
        let mut bad = Img::new(vec!["b:1"]);
        bad.diff_ids = Some(vec![sha256_digest(b"x"), sha256_digest(b"y")]);
        assert!(try_it("b.tar", archive(&[bad], &[])).contains("corrupt archive"));
        let mut few = Img::new(vec!["f:1"]);
        few.diff_ids = Some(vec![sha256_digest(&few.layers[0])]);
        assert!(try_it("f.tar", archive(&[few], &[])).contains("diff_ids"));
        let junk = try_it("junk", vec![7u8; 2048]);
        assert!(
            junk.contains("manifest.json") || junk.contains("tar") || junk.contains("archive"),
            "{junk}"
        );
        let mut oci = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(2);
        h.set_mode(0o644);
        h.set_cksum();
        oci.append_data(&mut h, "index.json", &b"{}"[..]).unwrap();
        assert!(try_it("oci.tar", oci.into_inner().unwrap()).contains("OCI layout"));
        let empty = tar::Builder::new(Vec::new()).into_inner().unwrap();
        assert!(try_it("empty.tar", empty).contains("no manifest.json"));
        // nothing half-loaded is left findable by a failed load
        assert!(
            find_loaded(&s, "w:1", "amd64").is_none() && find_loaded(&s, "b:1", "amd64").is_none()
        );
    }

    #[test]
    fn a_missing_layer_or_config_file_is_named() {
        let (d, s) = store();
        // a manifest naming files the archive does not hold
        let mut b = tar::Builder::new(Vec::new());
        let m = br#"[{"Config":"nope.json","RepoTags":["x:1"],"Layers":["nope/layer.tar"]}]"#;
        let mut h = tar::Header::new_gnu();
        h.set_size(m.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "manifest.json", &m[..]).unwrap();
        let e = load_archive(&s, &write(d.path(), "m.tar", &b.into_inner().unwrap()))
            .unwrap_err()
            .to_string();
        assert!(e.contains("nope.json"), "{e}");
    }

    #[test]
    fn a_layer_that_is_a_symlink_is_refused_and_entry_names_are_never_paths() {
        let (d, s) = store();
        let img = Img::new(vec!["l:1"]);
        let good = archive(&[img], &[("../../escape", b"x")]);
        load_archive(&s, &write(d.path(), "good.tar", &good)).unwrap();
        assert!(
            !d.path().join("escape").exists()
                && !d.path().parent().unwrap().join("escape").exists()
        );
        // a symlink where a layer should be
        let mut b = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        h.set_cksum();
        b.append_link(&mut h, "layer/layer.tar", "/etc/passwd")
            .unwrap();
        let m = br#"[{"Config":"c.json","RepoTags":["s:1"],"Layers":["layer/layer.tar"]}]"#;
        let mut h = tar::Header::new_gnu();
        h.set_size(m.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "manifest.json", &m[..]).unwrap();
        let e = load_archive(&s, &write(d.path(), "sym.tar", &b.into_inner().unwrap()))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not a regular file"), "{e}");
    }

    #[test]
    fn an_index_whose_blobs_were_pruned_asks_the_registry_and_prune_keeps_what_is_indexed() {
        let (d, s) = store();
        let out = load_archive(
            &s,
            &write(d.path(), "a.tar", &archive(&[Img::new(vec!["p:1"])], &[])),
        )
        .unwrap();
        let keep = loaded_blobs(&s);
        assert!(keep.contains(&out[0].image_id));
        assert_eq!(keep.len(), 3, "the config and two layers");
        let layer = find_loaded(&s, "p:1", "amd64").unwrap().layers[0]
            .digest
            .clone();
        std::fs::remove_file(s.path(&layer).unwrap()).unwrap();
        assert!(
            find_loaded(&s, "p:1", "amd64").is_none(),
            "a loaded image missing a blob is not offered"
        );
    }
}
