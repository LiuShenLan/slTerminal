//! 窗口几何的按机器单通道：machine_key 键的规范 JSON。
//!
//! 几何是纯展示偏好，损坏时按无记录处理，不阻断启动或其他持久事实。

use std::fmt;

use super::database::DatabaseError;
use super::workspace::{WindowGeometryRow, WorkspaceDatabase};
use crate::windowing::geometry::WindowGeometry;

/// 当前几何 DTO 版本；超前版本不解读。
const WINDOW_GEOMETRY_DTO_VERSION: i64 = 1;

/// 窗口几何读写失败；展示与日志不包含原始 JSON。
#[derive(Debug)]
pub(crate) enum WindowGeometryStoreError {
    Database(DatabaseError),
    Encode,
    ProtectedRow,
}

impl fmt::Display for WindowGeometryStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(_) => formatter.write_str("窗口几何存储访问失败"),
            Self::Encode => formatter.write_str("窗口几何编码失败"),
            Self::ProtectedRow => formatter.write_str("窗口几何记录为损坏或更高版本，拒绝覆盖"),
        }
    }
}

impl std::error::Error for WindowGeometryStoreError {}

impl From<DatabaseError> for WindowGeometryStoreError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl WorkspaceDatabase {
    /// 同一机器只保留最新几何；既有损坏或更高版本行拒绝覆盖。
    pub(crate) fn save_window_geometry(
        &mut self,
        machine_key: &str,
        geometry: &WindowGeometry,
    ) -> Result<(), WindowGeometryStoreError> {
        let json = serde_json::to_string(geometry).map_err(|_| WindowGeometryStoreError::Encode)?;
        self.transact::<(), WindowGeometryStoreError>(|state| {
            if let Some(existing) = state.window_geometry.get(machine_key)
                && (existing.dto_version != WINDOW_GEOMETRY_DTO_VERSION
                    || serde_json::from_str::<WindowGeometry>(&existing.geometry_json).is_err())
            {
                return Err(WindowGeometryStoreError::ProtectedRow);
            }
            state.window_geometry.insert(
                machine_key.to_owned(),
                WindowGeometryRow {
                    dto_version: WINDOW_GEOMETRY_DTO_VERSION,
                    geometry_json: json,
                },
            );
            Ok(())
        })
    }

    /// 读取本机几何；无记录、版本超前与损坏 JSON 一律按无记录处理。
    pub(crate) fn window_geometry(
        &self,
        machine_key: &str,
    ) -> Result<Option<WindowGeometry>, WindowGeometryStoreError> {
        let Some(row) = self.state.window_geometry.get(machine_key) else {
            return Ok(None);
        };
        if row.dto_version != WINDOW_GEOMETRY_DTO_VERSION {
            log::warn!(
                "window geometry dto version unsupported: {}",
                row.dto_version
            );
            return Ok(None);
        }
        match serde_json::from_str::<WindowGeometry>(&row.geometry_json) {
            Ok(geometry) => Ok(Some(geometry)),
            Err(_) => {
                log::warn!("window geometry record is corrupted; using default window bounds");
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod window_geometry_tests {
    use slterm_path::AppPaths;

    use super::*;
    use crate::persistence::workspace::WorkspaceDatabase;

    fn geometry(x: f32, maximized: bool) -> WindowGeometry {
        WindowGeometry {
            x,
            y: 40.0,
            width: 1000.0,
            height: 700.0,
            maximized,
            display: None,
        }
    }

    fn store(temp: &tempfile::TempDir) -> WorkspaceDatabase {
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        WorkspaceDatabase::open(&paths).unwrap()
    }

    #[test]
    fn window_geometry_round_trips_per_machine() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = store(&temp);
        assert!(store.window_geometry("machine-a").unwrap().is_none());
        store
            .save_window_geometry("machine-a", &geometry(10.0, false))
            .unwrap();
        store
            .save_window_geometry("machine-b", &geometry(20.0, true))
            .unwrap();
        store
            .save_window_geometry("machine-a", &geometry(30.0, true))
            .unwrap();
        let reloaded = store.window_geometry("machine-a").unwrap().unwrap();
        assert_eq!(reloaded.x, 30.0);
        assert!(reloaded.maximized);
        assert_eq!(store.window_geometry("machine-b").unwrap().unwrap().x, 20.0);
    }

    #[test]
    fn corrupted_window_geometry_is_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = store(&temp);
        store
            .save_window_geometry("machine-a", &geometry(10.0, false))
            .unwrap();
        store
            .state
            .window_geometry
            .get_mut("machine-a")
            .unwrap()
            .geometry_json = "not-json".to_owned();
        assert!(store.window_geometry("machine-a").unwrap().is_none());
        assert_eq!(
            store.state.window_geometry["machine-a"].geometry_json,
            "not-json"
        );
    }

    #[test]
    fn future_or_corrupt_rows_are_not_overwritten() {
        for (version, json) in [
            (
                2_i64,
                r#"{"x":1.0,"y":2.0,"width":3.0,"height":4.0,"maximized":false,"display":null}"#,
            ),
            (1_i64, "not-json"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let mut store = store(&temp);
            store.state.window_geometry.insert(
                "machine-a".to_owned(),
                WindowGeometryRow {
                    dto_version: version,
                    geometry_json: json.to_owned(),
                },
            );
            assert!(matches!(
                store.save_window_geometry("machine-a", &geometry(55.0, false)),
                Err(WindowGeometryStoreError::ProtectedRow)
            ));
            let stored = &store.state.window_geometry["machine-a"];
            assert_eq!(
                (stored.dto_version, stored.geometry_json.as_str()),
                (version, json)
            );
        }
    }
}
