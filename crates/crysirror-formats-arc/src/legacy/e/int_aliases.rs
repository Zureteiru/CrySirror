//! An INT index may repeat a name. The engine gives the names one case and
//! inserts the rows in index order into a `std::map`, which ignores a name that
//! it already holds. So the first row of a name is the one that every lookup
//! returns.
use super::*;
use crysirror_core::path::{Mount, VfsPath};
use std::collections::BTreeMap;

pub(super) fn first_rows(
    source: &dyn AssetReader,
    cx: &DecodeContext,
    rows: Vec<Row>,
) -> Result<Vec<Row>> {
    let rows = checked_rows(source, cx, rows)?;
    let mut output = Vec::<Row>::new();
    let mut names = BTreeMap::<String, usize>::new();
    for (original_id, mut row) in rows.into_iter().enumerate() {
        cx.check_cancelled()?;
        let path = VfsPath::new(Mount::Asset, &row.path.replace('\\', "/"))?
            .relative()
            .to_owned();
        let provenance = serde_json::json!({"entry_id":original_id,"native_index":row.meta.get("native_index"),"path":row.path,"offset":row.offset,"stored_size":row.stored,"size":row.size});
        if let Some(&index) = names.get(&path) {
            output[index].meta["native_rows"]
                .as_array_mut()
                .context("INT row metadata invariant")?
                .push(provenance);
        } else {
            names.insert(path.clone(), output.len());
            row.path = path;
            if !row.meta.is_object() {
                row.meta = serde_json::json!({});
            }
            row.meta["native_rows"] = serde_json::json!([provenance]);
            output.push(row);
        }
    }
    Ok(output)
}
