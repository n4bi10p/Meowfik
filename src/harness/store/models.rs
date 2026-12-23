use super::*;

pub struct ModelSelection {
    pub profile: String,
    pub route: String,
}

fn selected(db: &Connection, thread: &str, scope: &str) -> Result<Option<ModelSelection>> {
    Ok(db
        .query_row(
            "SELECT profile,route FROM thread_inference WHERE thread=?1 AND scope=?2",
            params![thread, scope],
            |row| {
                Ok(ModelSelection {
                    profile: row.get(0)?,
                    route: row.get(1)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn for_turn(
    db: &Connection,
    turn: &Turn,
    workspace: Option<&str>,
    registry: &model_routes::Registry,
) -> Result<String> {
    let route = &registry.default().key;
    let Some(scope) = scoped::scope_key(turn.worker.as_deref(), workspace) else {
        return Ok(route.clone());
    };
    let Some(saved) = selected(db, &turn.thread, &scope)? else {
        return Ok(route.clone());
    };
    if registry
        .named(&saved.profile)
        .is_some_and(|current| current.key == saved.route)
    {
        return Ok(saved.route);
    }
    if !turn.enqueue && !model_routes::uses_model(&turn.text) {
        return Ok(route.clone());
    }
    if turn.model_revision.is_some() {
        bail!(model_routes::CHANGED);
    }
    bail!(
        "saved model profile {} changed or is unavailable. Select a current profile or reset to the gateway default.",
        saved.profile
    )
}

impl Db {
    pub fn model_selection(
        &self,
        target: &model_routes::Target,
        workspace: Option<&str>,
    ) -> Result<Option<ModelSelection>> {
        let scope = scoped::scope_key(target.worker.as_deref(), workspace)
            .context("select an online registered workspace to inspect its model profile")?;
        self.with(|db| selected(db, &target.thread, &scope))
    }

    pub fn set_model_selection(
        &self,
        operator: &str,
        target: &model_routes::Target,
        workspace: Option<&str>,
        selection: Option<&ModelSelection>,
    ) -> Result<()> {
        let scope = scoped::scope_key(target.worker.as_deref(), workspace)
            .context("select an online registered workspace to change its model profile")?;
        self.write(|db| {
            ensure!(operator_active(db, operator)?, "operator grant is unavailable");
            if let Some(worker) = &target.worker {
                ensure!(worker_active(db, worker)?, "worker grant is unavailable");
            }
            children::require_independent_thread(db, &target.thread)?;
            forks::require_workspace(db, &target.thread, target.worker.as_deref(), workspace)?;
            if let Some(selection) = selection {
                db.execute("INSERT INTO thread_inference (thread,scope,profile,route) VALUES (?1,?2,?3,?4)
                    ON CONFLICT(thread,scope) DO UPDATE SET profile=excluded.profile,route=excluded.route",
                    params![target.thread,scope,selection.profile,selection.route])?;
            } else {
                db.execute("DELETE FROM thread_inference WHERE thread=?1 AND scope=?2", params![target.thread,scope])?;
            }
            Ok(())
        })
    }
}
