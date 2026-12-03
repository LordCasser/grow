/// Session identity: `id` + `cwd`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Info {
    pub id: String,
    pub cwd: String,
}
