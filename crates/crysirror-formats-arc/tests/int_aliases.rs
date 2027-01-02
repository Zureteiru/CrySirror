//! Self-authored INT namespace fixtures; no owner archive bytes or keys.
use crysirror_core::{service::MemoryAssetReader, state::ClientId, vfs::VfsProvider};
use crysirror_resource::{ArchiveMount, DecodeContext};
use std::sync::Arc;
struct CheckContext(Box<dyn crysirror_resource::Archive>);
impl crysirror_resource::Archive for CheckContext {
    fn entries(&self) -> &[crysirror_resource::ArchiveEntry] {
        self.0.entries()
    }
    fn open(
        &self,
        id: u32,
        cx: &DecodeContext,
    ) -> anyhow::Result<Arc<dyn crysirror_core::service::AssetReader>> {
        cx.check_cancelled()?;
        self.0.open(id, cx)
    }
}
fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = b"KIF\0".to_vec();
    b.extend((files.len() as u32).to_le_bytes());
    let mut at = 8 + 72 * files.len();
    for (name, data) in files {
        let mut name = name.as_bytes().to_vec();
        name.resize(64, 0);
        b.extend(name);
        b.extend((at as u32).to_le_bytes());
        b.extend((data.len() as u32).to_le_bytes());
        at += data.len();
    }
    for (_, data) in files {
        b.extend_from_slice(data);
    }
    b
}
#[test]
fn repeated_rows_have_one_mounted_name_and_recoverable_native_identity() {
    let bytes = archive(&[
        ("dir//same.bin", b"first"),
        ("dir/same.bin", b"first"),
        ("other.bin", b"second"),
    ]);
    let format = crysirror_formats_arc::legacy_archive("cat-system/int").unwrap();
    let mut cx = DecodeContext::new(ClientId(1));
    let token = crysirror_tasks::Cancellation::default();
    cx = cx.with_cancellation(token.clone());
    let native = format
        .open(Arc::new(MemoryAssetReader(bytes.into())), &cx)
        .unwrap();
    assert_eq!(native.entries().len(), 2);
    let rows = &native.entries()[0].metadata["native_rows"];
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["entry_id"], 0);
    assert_eq!(rows[1]["entry_id"], 1);
    assert_eq!(rows[0]["native_index"], 0);
    assert_eq!(rows[1]["native_index"], 1);
    let mounted = ArchiveMount::new(Box::new(CheckContext(native)), cx).unwrap();
    token.cancel(); // completed indexing cancellation cannot poison live mounts
    assert_eq!(mounted.read("dir/same.bin").unwrap(), b"first");
    assert_eq!(mounted.read("other.bin").unwrap(), b"second");
}
#[test]
fn the_first_row_of_a_name_stays_and_canceled_work_fails() {
    let format = crysirror_formats_arc::legacy_archive("cat-system/int").unwrap();
    let cx = DecodeContext::new(ClientId(1));
    let source = Arc::new(MemoryAssetReader(
        archive(&[("same", b"first"), ("other", b"more"), ("same", b"another")]).into(),
    ));
    let native = format.open(source.clone(), &cx).unwrap();
    assert_eq!(native.entries().len(), 2);
    let mounted = ArchiveMount::new(native, cx.clone()).unwrap();
    assert_eq!(mounted.read("same").unwrap(), b"first");
    assert_eq!(mounted.read("other").unwrap(), b"more");
    let token = crysirror_tasks::Cancellation::default();
    token.cancel();
    assert!(format
        .open(source, &cx.with_cancellation(token))
        .err()
        .unwrap()
        .to_string()
        .contains("cancelled"));
}
