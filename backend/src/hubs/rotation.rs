//! Rotate only an explicitly selected credential. The stable ID remains revocable.
use super::*;

fn permitted(r: &Request, hub: &str, cid: &str) -> bool {
    r.app.map("HUB_CREDENTIAL_AUTO_ROTATION")[hub] == cid
}

fn unauthorized() -> Error {
    err(401, "invalid Hub credential")
}

pub(super) async fn authenticate(r: &Request, hub: &str) -> Result<bool> {
    let (cid, due): (String, bool) = sqlx::query_as(
        "UPDATE machine_hub_credentials SET last_used_at=now()
         WHERE hub_id=$1 AND token_digest=$2 AND status='active' AND expires_at>now()
         RETURNING id, expires_at<=now()+interval '14 days'
            AND (pending_until IS NULL OR pending_until<=now())",
    )
    .bind(hub)
    .bind(digest(r.bearer()))
    .fetch_optional(r.app.pg()?)
    .await?
    .ok_or_else(unauthorized)?;
    Ok(due && permitted(r, hub, &cid))
}

pub(super) async fn handle(r: &Request, hub: &str, confirm: bool) -> Result<Response> {
    let mut tx = r.app.pg()?.begin().await?;
    let hash = digest(r.bearer());
    // Serialize prepare, confirm and administrator revocation on the same row.
    let (cid, active, due, pending, rotated, expires): (
        String,
        bool,
        bool,
        bool,
        bool,
        DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT id, token_digest=$2, expires_at<=now()+interval '14 days',
                coalesce(pending_until>now(),false), rotated_at IS NOT NULL, expires_at
         FROM machine_hub_credentials
         WHERE hub_id=$1 AND status='active' AND expires_at>now()
           AND (token_digest=$2 OR ($3 AND pending_digest=$2 AND pending_until>now()))
         FOR UPDATE",
    )
    .bind(hub)
    .bind(&hash)
    .bind(confirm)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unauthorized)?;
    let mut reply = json!({"protocol_version":"1.0","hub_id":hub,"credential_id":cid});
    if confirm && active {
        // A lost confirmation response must remain recoverable even if policy changed.
        check(rotated, 401, "invalid rotation credential")?;
        reply["expires_at"] = json!(expires);
        return Ok(response(reply));
    }
    check(permitted(r, hub, &cid), 403, "credential rotation disabled")?;
    check(due, 409, "credential rotation not due")?;
    let (action, metadata) = if confirm {
        let until: DateTime<Utc> = scalar(
            "UPDATE machine_hub_credentials
             SET token_digest=pending_digest, pending_digest=NULL, pending_until=NULL,
                 rotated_at=now(), last_used_at=now(), expires_at=now()+interval '90 days'
             WHERE id=$1 AND pending_digest=$2 AND pending_until>clock_timestamp()
               AND expires_at>clock_timestamp() RETURNING expires_at",
        )
        .bind(&cid)
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unauthorized)?;
        reply["expires_at"] = json!(until);
        ("hub.credential.rotate", json!({"expires_at":until}))
    } else {
        check(!pending, 409, "credential rotation already pending")?;
        let candidate = random(48);
        let until: DateTime<Utc> = scalar(
            "UPDATE machine_hub_credentials SET pending_digest=$2,
                 pending_until=least(expires_at,now()+interval '10 minutes')
             WHERE id=$1 AND expires_at>clock_timestamp() RETURNING pending_until",
        )
        .bind(&cid)
        .bind(digest(&candidate))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unauthorized)?;
        reply["token"] = json!(candidate);
        reply["pending_until"] = json!(until);
        ("hub.credential.prepare", json!({"pending_until":until}))
    };
    audit(
        &mut tx,
        &format!("hub/{hub}"),
        action,
        &format!("hub/{hub}/credentials/{cid}"),
        metadata,
    )
    .await?;
    tx.commit().await?;
    Ok(response(reply))
}
