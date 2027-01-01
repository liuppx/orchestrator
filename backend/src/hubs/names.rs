//! A label is never an authorization key, command target or Hub identity.
use super::*;
use std::collections::HashSet;

pub(crate) fn validate_initial(names: &V) -> anyhow::Result<()> {
    static NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[a-z][a-z0-9]{0,11}-[a-z][a-z0-9]{0,23}-(0[1-9]|[1-9][0-9])$").unwrap()
    });
    let mut taken = HashSet::new();
    anyhow::ensure!(
        names
            .as_object()
            .is_some_and(|map| map.iter().all(|(hub, name)| {
                valid_id(hub) && NAME.is_match(text(name)) && taken.insert(text(name))
            })),
        "invalid or duplicate HUB_MACHINE_INITIAL_NAMES"
    );
    Ok(())
}

pub(crate) async fn seed(c: &mut PgConnection, names: &V) -> Result<()> {
    for (hub, name) in names.as_object().into_iter().flatten() {
        let changed = q("UPDATE machine_hubs SET display_name=$2, updated_at=now()
            WHERE id=$1 AND display_name IS NULL AND NOT EXISTS (
                SELECT 1 FROM machine_hubs WHERE id<>$1 AND (display_name=$2 OR id=$2))")
        .bind(hub)
        .bind(text(name))
        .execute(&mut *c)
        .await?
        .rows_affected();
        if changed == 1 {
            audit(
                c,
                "backend-config",
                "machine.rename",
                &format!("hub/{hub}"),
                json!({"previous":hub,"display_name":name}),
            )
            .await?;
        }
    }
    Ok(())
}

pub(crate) fn display(row: &V) -> &str {
    row["display_name"]
        .as_str()
        .unwrap_or_else(|| text(&row["id"]))
}

pub(super) async fn rename(pg: &PgPool, hub: &str, wallet: &str, body: &V) -> Result<Response> {
    let name = text(&body["display_name"]);
    let mut tx = pg.begin().await?;
    let previous: String =
        scalar("SELECT coalesce(display_name,id) FROM machine_hubs WHERE id=$1 FOR UPDATE")
            .bind(hub)
            .fetch_one(&mut *tx)
            .await?;
    check(
        previous == body["expected_name"],
        409,
        "机器名称已更新，请刷新后重试",
    )?;
    if previous != name {
        let result = q("UPDATE machine_hubs SET display_name=$2, updated_at=now()
            WHERE id=$1 AND NOT EXISTS (SELECT 1 FROM machine_hubs WHERE id=$2 AND id<>$1)")
        .bind(hub)
        .bind(name)
        .execute(&mut *tx)
        .await;
        let changed = match result {
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => false,
            other => other?.rows_affected() == 1,
        };
        check(changed, 409, "机器名称已占用，请更换角色或序号")?;
        audit(
            &mut tx,
            wallet,
            "machine.rename",
            &format!("hub/{hub}"),
            json!({"previous":previous, "display_name":name}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(response(json!({"id":hub, "display_name":name})))
}
