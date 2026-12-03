use super::*;
use crate::app::session::AgentId;
use grow_runtime::{RuntimeConfig, RuntimeController};

#[tokio::test]
async fn skills_binding_effects_preserve_completion_owner() {
    let dir = tempfile::tempdir().unwrap();
    let rt = RuntimeController::new(
        dir.path().to_path_buf(),
        Some(dir.path().to_path_buf()),
        RuntimeConfig::default(),
        None,
    );
    let sid = event_model::SessionId::new("skills-owner-A");

    for toggle in [false, true] {
        let mut tasks = JoinSet::new();
        let effect = if toggle {
            Effect::ToggleSkill {
                agent_id: AgentId(7),
                session_id: sid.clone(),
                binding_epoch: 19,
                skill_name: "deploy".into(),
                enabled: false,
                scope: grow_runtime::OverrideScopeKind::GlobalDisk,
            }
        } else {
            Effect::FetchSkillsList {
                agent_id: AgentId(7),
                session_id: sid.clone(),
                binding_epoch: 19,
            }
        };
        execute(
            effect,
            &mut tasks,
            &rt,
            dir.path(),
            &SessionFlags::default(),
        );
        let completion = tasks.join_next().await.unwrap().unwrap();
        let (agent_id, session_id, binding_epoch, result) = match completion {
            TaskResult::SkillsListLoaded {
                agent_id,
                session_id,
                binding_epoch,
                result,
            } if !toggle => (agent_id, session_id, binding_epoch, result),
            TaskResult::SkillsToggleDone {
                agent_id,
                session_id,
                binding_epoch,
                result,
            } if toggle => (agent_id, session_id, binding_epoch, result),
            other => panic!("unexpected completion: {other:?}"),
        };
        assert_eq!((agent_id, session_id, binding_epoch), (AgentId(7), sid.clone(), 19));
        assert!(result.is_ok());
    }
}
