//! A console wallet may invite a new machine. Only the Hub receives a machine credential.
use super::*;

pub(super) fn admin(a: &App, wallet: &str) -> bool {
    list(&a.map("HUB_ENROLLMENT_ADMINS"))
        .iter()
        .any(|w| text(w).eq_ignore_ascii_case(wallet))
}

pub(crate) fn can_manage_service_adoption(a: &App, wallet: &str, hub: &str) -> bool {
    admin(a, wallet) || a.adopters(wallet).iter().any(|id| id == hub)
}

// An explicit machine policy (including an empty list) always overrides creator access.
fn eligible(a: &App, wallet: &str, hub: &str) -> bool {
    admin(a, wallet)
        && (a.map("HUB_MACHINE_OPERATORS").get(hub).is_none()
            || a.operators(wallet).iter().any(|h| h == hub))
}

pub(crate) async fn managed(a: &App, wallet: &str) -> Result<Vec<String>> {
    let mut ids = a.operators(wallet);
    if admin(a, wallet) {
        let explicit = a.map("HUB_MACHINE_OPERATORS");
        let enrolled: Vec<String> = scalar(
            "SELECT registered_hub FROM machine_hub_enrollments
            WHERE issued_by=$1 AND registered_hub IS NOT NULL",
        )
        .bind(wallet.to_ascii_lowercase())
        .fetch_all(a.pg()?)
        .await?;
        ids.extend(enrolled.into_iter().filter(|h| explicit.get(h).is_none()));
    }
    Ok(ids)
}

// Only a configured, canonical origin can appear in an installation command.
pub(super) fn backend(a: &App) -> Option<String> {
    let raw = a.get("HUB_PUBLIC_BASE_URL", "");
    let url = reqwest::Url::parse(raw).ok()?;
    let base = url.origin().ascii_serialization();
    (secure_origin(raw)
        && url.path() == "/"
        && base
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-.:/[]".contains(&c)))
    .then_some(base)
}

pub(crate) async fn console(r: &Request, revoke: Option<&str>, wallet: &str) -> Result<Response> {
    let a = &r.app;
    let owner = wallet.to_ascii_lowercase();
    if r.method == Method::GET {
        if !admin(a, wallet) {
            return Ok(response(
                json!({"allowed":false,"backend_url":null,"pending":[]}),
            ));
        }
        let pending: Vec<V> = scalar(
            "SELECT jsonb_build_object('hub_id',hub_id,'enrollment_id',enrollment_id,
            'expires_at',expires_at) FROM machine_hub_enrollments
            WHERE issued_by=$1 AND code_digest IS NOT NULL AND expires_at>now()
            ORDER BY created_at DESC",
        )
        .bind(&owner)
        .fetch_all(a.pg()?)
        .await?;
        return Ok(response(
            json!({"allowed":true,"backend_url":backend(a),"pending":pending}),
        ));
    }
    check(admin(a, wallet), 403, "当前钱包无权添加机器")?;
    check(
        r.header("content-type").split(';').next() == Some("application/json")
            && !matches!(r.header("sec-fetch-site"), "cross-site"),
        403,
        "请从控制台发起接入操作",
    )?;
    let mut tx = a.pg()?.begin().await?;
    if let Some(invitation) = revoke {
        let hub: String = scalar(
            "UPDATE machine_hub_enrollments SET revoked_at=now(),code_digest=NULL
           WHERE enrollment_id=$1 AND issued_by=$2 AND code_digest IS NOT NULL AND expires_at>now()
           RETURNING hub_id",
        )
        .bind(invitation)
        .bind(&owner)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| err(409, "接入码已失效或已被使用，请刷新"))?;
        audit(
            &mut tx,
            wallet,
            "hub.enrollment.revoke",
            &format!("hub/{hub}/enrollments/{invitation}"),
            json!({}),
        )
        .await?;
        tx.commit().await?;
        return Ok(response(json!({"revoked":true})));
    }
    let h = text(&r.body["hub_id"]);
    check(
        valid_id(h)
            && h.len() <= 64
            && h.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b)),
        422,
        "机器 ID 格式错误",
    )?;
    let url = backend(a).ok_or_else(|| err(503, "请先设置控制台 HUB_PUBLIC_BASE_URL"))?;
    check(eligible(a, wallet, h), 403, "该机器 ID 已有独立授权配置")?;
    let invitation = id();
    let code = random(32);
    // A live code may only be invalidated by its owner. An old dialog cannot revoke its replacement.
    let expires: DateTime<Utc> = scalar(
        "INSERT INTO machine_hub_enrollments AS e
        (hub_id, enrollment_id, issued_by, code_digest, expires_at)
        SELECT $1, $2, $3, $4, now()+interval '10 minutes'
        WHERE NOT EXISTS (SELECT 1 FROM machine_hubs WHERE id=$1)
        ON CONFLICT (hub_id) DO UPDATE SET enrollment_id=excluded.enrollment_id,
        issued_by=excluded.issued_by, code_digest=excluded.code_digest, created_at=now(),
        expires_at=excluded.expires_at, revoked_at=NULL
        WHERE e.claimed_at IS NULL AND (e.revoked_at IS NOT NULL OR e.expires_at<=now())
        RETURNING expires_at",
    )
    .bind(h)
    .bind(&invitation)
    .bind(&owner)
    .bind(digest(&code))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| err(409, "机器已登记或有有效接入码，请检查机器列表和待接入记录"))?;
    audit(
        &mut tx,
        wallet,
        "hub.enrollment.issue",
        &format!("hub/{h}/enrollments/{invitation}"),
        json!({"expires_at":expires}),
    )
    .await?;
    tx.commit().await?;
    Ok(response(
        json!({"enrollment_id":invitation,"hub_id":h,"code":code,"expires_at":expires,"backend_url":url}),
    ))
}

pub(super) async fn claim(r: &Request, h: &str) -> Result<Response> {
    let invalid = || err(401, "invalid or expired enrollment code");
    let code = r.bearer();
    if code.len() != 43 {
        return Err(invalid());
    }
    let mut tx = r.app.pg()?.begin().await?;
    let (owner, invitation): (String, String) = sqlx::query_as(
        "SELECT issued_by,enrollment_id FROM machine_hub_enrollments
         WHERE hub_id=$1 AND code_digest=$2 AND expires_at>now() FOR UPDATE",
    )
    .bind(h)
    .bind(digest(code))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    if !eligible(&r.app, &owner, h) {
        return Err(invalid());
    }
    let inserted = q(
        "INSERT INTO machine_hubs (id,status,protocol_version,metadata_json,
         inventory_revision,inventory_json,created_at,updated_at)
         VALUES ($1,'pending','1.0','{}',0,'{}',now(),now()) ON CONFLICT DO NOTHING",
    )
    .bind(h)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    check(inserted == 1, 409, "machine already registered")?;
    let changed = q(
        "UPDATE machine_hub_enrollments SET code_digest=NULL, claimed_at=clock_timestamp(), registered_hub=$1
         WHERE hub_id=$1 AND expires_at>clock_timestamp()",
    )
    .bind(h)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(invalid());
    }
    let actor = format!("hub/{h}");
    let credential = issue_credential(&mut tx, h, &actor, 90 * 86400).await?;
    audit(
        &mut tx,
        &actor,
        "hub.enrollment.claim",
        &format!("hub/{h}/enrollments/{invitation}"),
        json!({"issued_by":owner,"credential_id":credential["credential_id"]}),
    )
    .await?;
    tx.commit().await?;
    Ok(response(credential))
}

#[cfg(test)]
mod tests {
    use super::*;
    const WALLET: &str = "0x1234567890123456789012345678901234567890";

    #[test]
    fn enrollment_authority_and_install_origin_are_explicit() {
        let mut vars = HashMap::from([
            (
                "HUB_ENROLLMENT_ADMINS".to_owned(),
                json!([WALLET]).to_string(),
            ),
            (
                "HUB_MACHINE_OPERATORS".to_owned(),
                json!({"locked":[]}).to_string(),
            ),
        ]);
        let create = |v: &HashMap<String, String>| App::new(v.clone(), PathBuf::new()).unwrap();
        assert!(!admin(&create(&vars), WALLET));
        vars.insert("HUB_SESSION_SECRET".into(), random(48));
        let a = create(&vars);
        assert!(eligible(&a, WALLET, "unused"));
        assert!(!eligible(&a, WALLET, "locked"));
        assert!(!eligible(&a, "other", "unused"));
        vars.insert(
            "HUB_MACHINE_ADOPTERS".into(),
            json!({"machine-01":[WALLET]}).to_string(),
        );
        vars.insert("HUB_ENROLLMENT_ADMINS".into(), "[]".into());
        let a = create(&vars);
        assert!(can_manage_service_adoption(&a, WALLET, "machine-01"));
        assert!(!can_manage_service_adoption(&a, WALLET, "machine-02"));
        assert!(!can_manage_service_adoption(&a, "other", "machine-01"));
        for invalid in [
            "[]",
            r#"{"machine-01":"wallet"}"#,
            r#"{"machine-01":["wallet"]}"#,
            r#"{"bad id":["0x1234567890123456789012345678901234567890"]}"#,
        ] {
            let mut vars = vars.clone();
            vars.insert("HUB_MACHINE_ADOPTERS".into(), invalid.into());
            assert!(App::new(vars, PathBuf::new()).is_err());
        }
        for bad in [
            "http://server.example",
            "https://user@example.org",
            "https://example.org/api",
            "https://example.org/?x=1",
            "",
        ] {
            vars.insert("HUB_PUBLIC_BASE_URL".into(), bad.into());
            assert!(backend(&create(&vars)).is_none());
        }
        vars.insert("HUB_ENROLLMENT_ADMINS".into(), r#"["*"]"#.into());
        assert!(App::new(vars, PathBuf::new()).is_err());
    }
}
