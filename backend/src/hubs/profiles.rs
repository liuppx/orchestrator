//! Machine classification and addresses are inventory data, never routing or access policy.
use super::*;
use std::{collections::HashSet, net::IpAddr};

fn address_ok(raw: &str, private: bool) -> bool {
    match raw.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V4(ip)) if private => ip.is_private(),
        Ok(IpAddr::V6(ip)) if private => ip.is_unique_local(),
        Ok(IpAddr::V4(ip)) => {
            let [first, second, third, _] = ip.octets();
            first > 0
                && first < 224
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_private()
                && !ip.is_documentation()
                && !matches!(
                    (first, second, third),
                    (100, 64..=127, _) | (198, 18..=19, _) | (192, 0, 0)
                )
        }
        Ok(IpAddr::V6(ip)) => {
            ip.segments()[0] & 0xe000 == 0x2000 && !matches!(ip.segments(), [0x2001, 0xdb8, ..])
        }
        Err(_) => false,
    }
}

fn validate(profile: &V) -> Result<()> {
    static SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        jsonschema::validator_for(&API["components"]["schemas"]["MachineProfile"]).unwrap()
    });
    check(SCHEMA.is_valid(profile), 422, "机器属性格式错误")?;
    for (key, private, message) in [
        ("public_ip", false, "请输入有效的公网 IP 地址"),
        ("private_ip", true, "请输入内网 IPv4 或 IPv6 ULA 地址"),
    ] {
        if let Some(raw) = profile[key].as_str() {
            check(address_ok(raw, private), 422, message)?;
        }
    }
    let mut seen = HashSet::new();
    for tag in list(&profile["tags"]) {
        check(seen.insert(text(tag).to_lowercase()), 422, "标签不能重复")?;
    }
    Ok(())
}

pub(crate) fn validate_initial(profiles: &V) -> anyhow::Result<()> {
    anyhow::ensure!(
        profiles.as_object().is_some_and(|entries| entries
            .iter()
            .all(|(hub, profile)| valid_id(hub) && validate(profile).is_ok())),
        "invalid HUB_MACHINE_INITIAL_PROFILES"
    );
    Ok(())
}

pub(super) fn visible(row: &V, operator: bool) -> V {
    let keys = if operator {
        "environment group region provider tags public_ip private_ip"
    } else {
        "environment group region provider tags"
    };
    select(&row["profile_json"], keys)
}

async fn write(
    c: &mut PgConnection,
    hub: &str,
    actor: &str,
    profile: &V,
    revision: i32,
) -> Result<()> {
    let changed = q(
        "UPDATE machine_hubs SET profile_json=$2, profile_revision=profile_revision+1,
        updated_at=now() WHERE id=$1 AND profile_revision=$3",
    )
    .bind(hub)
    .bind(profile)
    .bind(revision)
    .execute(&mut *c)
    .await?
    .rows_affected();
    check(changed == 1, 409, "机器属性已更新，请重新打开编辑窗口")?;
    audit(
        c,
        actor,
        "machine.profile.update",
        &format!("hub/{hub}"),
        json!({"revision":revision+1}),
    )
    .await
}

pub(crate) async fn seed(c: &mut PgConnection, profiles: &V) -> Result<()> {
    for (hub, profile) in profiles.as_object().into_iter().flatten() {
        let initial: Option<i32> = scalar("SELECT profile_revision FROM machine_hubs WHERE id=$1 AND profile_revision=0 FOR UPDATE")
            .bind(hub).fetch_optional(&mut *c).await?;
        if initial.is_some() {
            write(c, hub, "backend-config", profile, 0).await?;
        }
    }
    Ok(())
}

pub(super) async fn update(pg: &PgPool, hub: &str, wallet: &str, body: &V) -> Result<Response> {
    let profile = &body["profile"];
    validate(profile)?;
    let mut tx = pg.begin().await?;
    let (old, mut revision): (V, i32) = sqlx::query_as(
        "SELECT profile_json,profile_revision FROM machine_hubs WHERE id=$1 FOR UPDATE",
    )
    .bind(hub)
    .fetch_one(&mut *tx)
    .await?;
    check(
        revision == int(&body["expected_revision"])?,
        409,
        "机器属性已更新，请重新打开编辑窗口",
    )?;
    if old != *profile {
        write(&mut tx, hub, wallet, profile, revision).await?;
        revision += 1;
    }
    tx.commit().await?;
    Ok(response(
        json!({"id":hub,"profile":profile,"profile_revision":revision}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_seed_and_addresses() {
        assert!(validate_initial(&json!({"host":{"group":"生产","tags":["api"],"private_ip":"fd00::5","public_ip":"2606:4700:4700::1111"}})).is_ok());
        for bad in [
            json!({"bad id":{}}),
            json!({"host":{"provider":"x\ny"}}),
            json!({"host":{"public_ip":"::ffff:10.1.2.3"}}),
            json!({"host":{"private_ip":"::1"}}),
            json!({"host":{"public_ip":"100.100.0.1"}}),
            json!({"host":{"tags":["app","APP"]}}),
        ] {
            assert!(validate_initial(&bad).is_err());
        }
    }
}
