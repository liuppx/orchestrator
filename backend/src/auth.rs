use super::*;
use hmac::{Hmac, Mac};
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use sha3::Keccak256;

fn invalid() -> Error {
    err(401, "invalid or expired authentication")
}
fn decode(s: &str) -> Result<Vec<u8>> {
    B64.decode(s.trim_end_matches('=')).map_err(|_| invalid())
}
fn mac(a: &App, purpose: &str, data: &[u8]) -> Hmac<Sha256> {
    let mut h = Hmac::<Sha256>::new_from_slice(a.get("HUB_SESSION_SECRET", "").as_bytes()).unwrap();
    h.update(purpose.as_bytes());
    h.update(data);
    h
}
fn sign(a: &App, purpose: &str, v: &V) -> String {
    let raw = v.to_string();
    format!(
        "{}.{}",
        B64.encode(&raw),
        B64.encode(mac(a, purpose, raw.as_bytes()).finalize().into_bytes())
    )
}
fn verify(a: &App, purpose: &str, token: &str) -> Result<V> {
    let (payload, sig) = token.split_once('.').ok_or_else(invalid)?;
    let bytes = B64.decode(payload).map_err(|_| invalid())?;
    let signature = B64.decode(sig).map_err(|_| invalid())?;
    mac(a, purpose, &bytes)
        .verify_slice(&signature)
        .map_err(|_| invalid())?;
    let v: V = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if date(&v["expires_at"]).map_err(|_| invalid())? <= Utc::now() {
        return Err(invalid());
    }
    Ok(v)
}
pub(super) fn session(r: &Request) -> Result<V> {
    let token = r
        .header("cookie")
        .split(';')
        .find_map(|x| x.trim().strip_prefix("hub_session="))
        .ok_or_else(invalid)?;
    let view = verify(&r.app, "", token)?;
    address(text(&view["wallet_id"]))?;
    Ok(view)
}
fn cookie(r: &Request, v: V, token: &str) -> Response {
    let ttl = if token.is_empty() {
        0
    } else {
        r.app.num("HUB_SESSION_TTL_SECONDS", 86400)
    };
    let secure = match r.app.get("HUB_SESSION_COOKIE_SECURE_MODE", "auto") {
        "always" => true,
        "never" => false,
        _ => {
            r.header("x-forwarded-proto") == "https"
                || r.app.get("HUB_PUBLIC_BASE_URL", "").starts_with("https://")
        }
    };
    let value = format!(
        "hub_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={ttl}{}",
        if secure { "; Secure" } else { "" }
    );
    let mut out = response(v);
    out.headers_mut()
        .insert("set-cookie", value.parse().unwrap());
    out
}
fn origin(r: &Request) -> Result<String> {
    let host = match r.header("x-forwarded-host") {
        "" => r.header("host"),
        h => h,
    };
    let proto = match r.header("x-forwarded-proto") {
        "" => "http",
        v => v,
    };
    let url = reqwest::Url::parse(
        r.app
            .get("HUB_PUBLIC_BASE_URL", &format!("{proto}://{host}")),
    )
    .map_err(|_| err(400, "invalid origin"))?;
    check(
        matches!(url.scheme(), "http" | "https"),
        400,
        "invalid origin",
    )?;
    Ok(url.origin().ascii_serialization())
}
fn address(s: &str) -> Result<String> {
    let s = s.strip_prefix("0x").unwrap_or(s).to_ascii_lowercase();
    check(
        s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit()),
        401,
        "invalid wallet",
    )?;
    let hash = hex::encode(Keccak256::digest(&s));
    let checksummed: String = s
        .chars()
        .zip(hash.bytes())
        .map(|(c, h)| if h >= b'8' { c.to_ascii_uppercase() } else { c })
        .collect();
    Ok(format!("0x{checksummed}"))
}
fn login(r: &Request, method: &str, wallet: &str, did: &V, user: &V) -> Response {
    let now = Utc::now();
    let legacy = method == "wallet_plugin";
    let mut view = json!({
        "wallet_id": wallet,
        "chain_id": null,
        "auth_type": if legacy{"wallet_plugin"}else{"wallet_identity"},
        "auth_method": if legacy{None}else{Some(method)},
        "did": did,
        "username": user,
        "issued_at": now,
        "expires_at": now+Duration::seconds(r.app.num("HUB_SESSION_TTL_SECONDS",86400)),
        "ucan_session": null,
        "ucan_signature": null
    });
    if legacy {
        for k in ["chain_id", "ucan_session", "ucan_signature"] {
            view[k] = r.body[k].clone();
        }
    }
    let token = sign(&r.app, "", &view);
    let data = json!({
        "token": token,
        "did": did,
        "username": user,
        "walletAddress": wallet,
        "wallet_address": wallet,
        "expires_at": view["expires_at"],
        "auth_method": method,
        "auth_type": "wallet_identity"
    });
    cookie(
        r,
        match method {
            "wallet_plugin" => view,
            "passport" => {
                let mut result = data;
                result.as_object_mut().unwrap().remove("token");
                result["status"] = json!("completed");
                result
            }
            _ => json!({"code":0,"message":"ok","data":data}),
        },
        &token,
    )
}
async fn wallet(r: &Request, action: &str) -> Result<Response> {
    let a = &r.app;
    let b = &r.body;
    let wallet = address(text(&b["wallet_id"]))?;
    if action == "challenge" {
        let now = Utc::now();
        let end = now + Duration::seconds(a.num("HUB_CHALLENGE_TTL_SECONDS", 300));
        let base = origin(r)?;
        let host = base.split_once("://").unwrap().1;
        let nonce = random(18);
        let msg = format!(
            "{host} wants you to sign in with your Ethereum account:\n{wallet}\n\nSign in to Orchestrator.\n\nURI: {base}/\nVersion: 1\nChain ID: {}\nNonce: {nonce}\nIssued At: {}\nExpiration Time: {}",
            b["chain_id"].as_str().unwrap_or("1"),
            now.to_rfc3339(),
            end.to_rfc3339()
        );
        let mut v = json!({
            "wallet_id": wallet,
            "chain_id": b["chain_id"],
            "challenge": msg,
            "issued_at": now,
            "expires_at": end,
            "auth_type": "wallet_plugin"
        });
        v["challenge_token"] = json!(sign(a, "challenge:", &v));
        return Ok(response(v));
    }
    let token = text(&b["challenge_token"]);
    let challenge = verify(a, "challenge:", token)?;
    check(
        challenge["wallet_id"] == wallet
            && challenge["chain_id"] == b["chain_id"]
            && challenge["challenge"] == b["challenge"],
        401,
        "challenge mismatch",
    )?;
    let msg = text(&challenge["challenge"]);
    let raw = hex::decode(text(&b["signature"]).trim_start_matches("0x")).map_err(|_| invalid())?;
    check(raw.len() == 65, 401, "invalid signature")?;
    let sig = Signature::from_slice(&raw[..64]).map_err(|_| invalid())?;
    let rec = RecoveryId::try_from(match raw[64] {
        27 | 28 => raw[64] - 27,
        v => v,
    })
    .map_err(|_| invalid())?;
    let hash =
        Keccak256::new_with_prefix(format!("\x19Ethereum Signed Message:\n{}{msg}", msg.len()));
    let key = VerifyingKey::recover_from_digest(hash, &sig, rec).map_err(|_| invalid())?;
    let recovered =
        hex::encode(&Keccak256::digest(&key.to_encoded_point(false).as_bytes()[1..])[12..]);
    check(address(&recovered)? == wallet, 401, "wrong wallet")?;
    let key = digest(token);
    let expiry = date(&challenge["expires_at"])?;
    if let Some(pg) = &a.pool {
        q("DELETE FROM consumed_challenges WHERE expires_at<=now()")
            .execute(pg)
            .await?;
        check(
            q(
                "INSERT INTO consumed_challenges(digest, expires_at, consumed_at) VALUES($1, $2,
             now()) ON CONFLICT DO NOTHING",
            )
            .bind(key)
            .bind(expiry)
            .execute(pg)
            .await?
            .rows_affected()
                == 1,
            401,
            "challenge already used",
        )?;
    } else {
        let path = a.runtime().join("auth/consumed_challenges.json");
        let _lock = db::lock(&path)?;
        let mut data = db::read(&path, json!({}))?;
        data.as_object_mut()
            .ok_or_else(invalid)?
            .retain(|_, x| date(x).is_ok_and(|t| t > Utc::now()));
        check(data.get(&key).is_none(), 401, "challenge already used")?;
        data[key] = json!(expiry);
        db::save(&path, &data)?;
    }
    Ok(login(r, "wallet_plugin", &wallet, &V::Null, &V::Null))
}

fn proof(key: &str, sig: &str, bytes: &[u8]) -> Result<()> {
    let k =
        ed25519_dalek::VerifyingKey::from_bytes(&decode(key)?.try_into().map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
    k.verify_strict(
        bytes,
        &ed25519_dalek::Signature::from_slice(&decode(sig)?).map_err(|_| invalid())?,
    )
    .map_err(|_| invalid())
}
fn verify_document(v: &V, doc: &V, did: &str, kind: &str, purpose: &str) -> Result<()> {
    let mut unsigned = v.clone();
    let p = unsigned
        .as_object_mut()
        .and_then(|obj| obj.remove("proof"))
        .ok_or_else(invalid)?;
    check(
        v["version"] == 1 && p["type"] == kind && p["purpose"] == purpose,
        401,
        "invalid identity proof",
    )?;
    let c = list(&doc["controllers"])
        .iter()
        .find(|c| {
            c["status"] == "active"
                && list(&c["purposes"]).contains(&json!(purpose))
                && p["verificationMethod"] == format!("{did}#{}", text(&c["controllerId"]))
        })
        .ok_or_else(invalid)?;
    proof(
        text(&c["publicKey"]),
        text(&p["proofValue"]),
        unsigned.to_string().as_bytes(),
    )
}
fn credentials(a: &App, data: &V, row: &V, passport: bool) -> Result<(String, String, String)> {
    let did = text(&data[if passport { "did" } else { "holder" }]);
    check(
        did.starts_with("did:yeying:wid_") && did.len() >= 35,
        401,
        "invalid holder",
    )?;
    check(
        list(&row["scopes"])
            .iter()
            .all(|s| list(&data["scopes"]).contains(s)),
        401,
        "missing scopes",
    )?;
    let now = Utc::now();
    if passport {
        check(data["state"] == row["state"], 401, "state mismatch")?;
    } else {
        check(
            data["nonce"] == row["nonce"]
                && data["audience"] == row["audience"]
                && date(&data["issuedAt"])? <= now + Duration::seconds(60)
                && date(&data["expiresAt"])? > now - Duration::seconds(60),
            401,
            "presentation context mismatch",
        )?;
        let doc = &data["identityDocument"];
        check(doc["id"] == did, 401, "incorrect identity document")?;
        verify_document(doc, doc, did, "YeyingIdentityDocumentProofV1", "manage")?;
        verify_document(
            data,
            doc,
            did,
            "YeyingIdentityPresentationProofV1",
            "authentication",
        )?;
    }
    let dir = a.get("IDENTITY_TRUST_DIR", "");
    check(
        !dir.is_empty(),
        503,
        "identity_trust_directory_not_configured",
    )?;
    let read = |name: &str| {
        fs::read(Path::new(dir).join(name))
            .map_err(|_| err(503, "identity_trust_bundle_unavailable"))
    };
    let parse = |bytes: &[u8]| serde_json::from_slice::<V>(bytes).map_err(|_| invalid());
    let manifest = parse(&read("manifest.json")?)?;
    let meta = read("issuer-metadata.json")?;
    let keys = read("jwks.json")?;
    check(
        manifest["metadataSha256"] == digest(&meta)
            && manifest["jwksSha256"] == digest(&keys)
            && manifest["issuer"] == parse(&meta)?["issuer"]
            && !text(&manifest["issuer"]).is_empty(),
        401,
        "invalid trust bundle",
    )?;
    let jwks = parse(&keys)?;
    let mut verified = json!({});
    for cred in list(&data["credentials"]) {
        let token = if passport {
            text(&cred["credential"])
        } else {
            text(cred)
        };
        let parts: Vec<_> = token.split('.').collect();
        let [h, p, s] = parts.as_slice() else {
            return Err(invalid());
        };
        let header = parse(&decode(h)?)?;
        let claims = parse(&decode(p)?)?;
        check(
            header["alg"] == "EdDSA" && !text(&header["kid"]).is_empty(),
            401,
            "invalid credential algorithm",
        )?;
        let key = list(&jwks["keys"])
            .iter()
            .find(|k| k["kid"] == header["kid"] && k["kty"] == "OKP" && k["crv"] == "Ed25519")
            .ok_or_else(invalid)?;
        proof(text(&key["x"]), s, format!("{h}.{p}").as_bytes())?;
        let subject = &claims["vc"]["credentialSubject"];
        check(
            claims["iss"] == manifest["issuer"]
                && claims["sub"] == did
                && subject["id"] == did
                && !text(&claims["jti"]).is_empty()
                && claims["exp"].as_i64().is_some_and(|t| t > now.timestamp())
                && claims
                    .get("nbf")
                    .is_none_or(|v| v.as_i64().is_some_and(|t| t <= now.timestamp())),
            401,
            "invalid credential",
        )?;
        let kind = list(&claims["vc"]["type"])
            .iter()
            .map(text)
            .find(|k| !k.is_empty() && *k != "VerifiableCredential")
            .ok_or_else(invalid)?;
        verified[kind] = subject.clone();
    }
    let account = &verified["WalletAccountCredential"];
    let wallet = address(text(&account["address"]))?;
    let expected = if passport {
        data.get("walletAddress").unwrap_or(&data["wallet_address"])
    } else {
        &data["walletProof"]["address"]
    };
    check(
        wallet.eq_ignore_ascii_case(text(expected))
            && !text(&account["chainKey"]).is_empty()
            && (passport
                || text(&account["chainKey"])
                    .eq_ignore_ascii_case(text(&data["walletProof"]["chainKey"]))),
        401,
        "wallet mismatch",
    )?;
    let user = text(&verified["UsernameCredential"]["username"]).trim();
    check(
        !user.is_empty()
            && user.chars().count() <= 255
            && !user.chars().any(char::is_control)
            && !text(&verified["EmailCredential"]["email"])
                .trim()
                .is_empty()
            && (!list(&row["scopes"]).contains(&json!("identity.avatar"))
                || verified["AvatarCredential"].is_object()),
        401,
        "missing verified identity claims",
    )?;
    Ok((did.into(), wallet, user.into()))
}
async fn node(a: &App, action: &str, body: V) -> Result<V> {
    let base = a.get("IDENTITY_NODE_URL", "").trim_end_matches('/');
    let app = a.get("IDENTITY_APP_ID", "");
    check(
        secure_origin(base) && !app.is_empty(),
        503,
        "请配置 IDENTITY_NODE_URL 和 IDENTITY_APP_ID",
    )?;
    let failure = || err(503, "夜莺身份服务请求失败，请检查 Node 与回调地址配置");
    let response = a
        .http
        .post(format!("{base}/api/v1/public/identity/authorize/{action}"))
        .header("X-YeYing-Client", app)
        .json(&body)
        .send()
        .await
        .map_err(|_| failure())?;
    let success = response.status().is_success();
    let result: V = response.json().await.map_err(|_| failure())?;
    if !success || result["code"] != 0 {
        if text(&result["message"]).contains("REDIRECT_URI") {
            return Err(err(
                503,
                "Node 未授权当前通行证回调地址，请检查应用 redirectUris 配置",
            ));
        }
        return Err(failure());
    }
    Ok(result.get("data").cloned().unwrap_or(result))
}
pub(super) async fn handle(r: &Request, p: &[&str]) -> Result<Response> {
    let a = &r.app;
    let b = &r.body;
    let pass = p[0] == "passport";
    match p {
        ["me"] => return Ok(response(session(r)?)),
        ["logout"] => return Ok(cookie(r, json!({"ok":true}), "")),
        ["wallet", action] => return wallet(r, action).await,
        _ => {}
    }
    if p == ["identity", "login", "verify"] {
        check(
            !text(&b["session_id"]).trim().is_empty() && b["presentation"].is_object(),
            400,
            "登录参数无效",
        )?;
    }
    let pg = a.pg()?;
    let app_id = a.get("IDENTITY_APP_ID", "");
    let mut scopes = vec![
        "identity.basic",
        "identity.wallet",
        "identity.username",
        "identity.email",
    ];
    match p {
        ["identity", "login", "session"] | ["passport", "sessions"] => {
            let sid = random(32);
            let nonce = random(32);
            let origin = origin(r)?;
            let mut end = Utc::now() + Duration::minutes(5);
            q("DELETE FROM identity_login_sessions WHERE expires_at<=now()")
                .execute(pg)
                .await?;
            if !pass {
                if r.param("avatar", 1, 0, 1)? == 1 {
                    scopes.push("identity.avatar")
                }
                q(
                    "INSERT INTO identity_login_sessions(id, kind, audience, nonce, scopes, status,
                     expires_at, created_at, updated_at) VALUES($1, 'wallet', $2, $3, $4, 'pending',
                     $5, now(), now())",
                )
                .bind(&sid)
                .bind(&origin)
                .bind(&nonce)
                .bind(json!(scopes))
                .bind(end)
                .execute(pg)
                .await?;
                return Ok(response(json!({
                    "code": 0,
                    "message": "ok",
                    "data": {"session_id":sid,"nonce":nonce,"audience":origin,"scopes":scopes,"expires_at":end,"poll_interval":2}
                })));
            }
            let verifier = random(64);
            let callback = a
                .get(
                    "IDENTITY_REDIRECT_URI",
                    &format!("{origin}/api/v1/public/auth/passport/callback"),
                )
                .to_owned();
            let v = node(
                a,
                "request",
                json!({
                    "appId": app_id,
                    "redirectUri": callback,
                    "state": nonce,
                    "codeChallenge": B64.encode(Sha256::digest(&verifier)),
                    "codeChallengeMethod": "S256",
                    "scopes": scopes,
                    "requestTtlMs": 300000
                }),
            )
            .await?;
            let mut url = text(&v["verifyUrl"]).to_owned();
            let rid = text(&v["requestId"]);
            check(
                !url.is_empty() && !rid.is_empty(),
                503,
                "invalid Node response",
            )?;
            if !url.starts_with("http") {
                url = format!(
                    "{}/{}",
                    a.get("IDENTITY_NODE_URL", "").trim_end_matches('/'),
                    url.trim_start_matches('/')
                );
            }
            check(secure_url(&url), 503, "invalid verify URL")?;
            if let Ok(t) = date(&v["expiresAt"]) {
                end = t.min(end)
            }
            q(
                "INSERT INTO identity_login_sessions(id, kind, request_id, state, code_verifier,
                 redirect_uri, scopes, status, expires_at, created_at, updated_at) VALUES($1,
                 'passkey', $2, $3, $4, $5, $6, 'pending', $7, now(), now())",
            )
            .bind(&sid)
            .bind(rid)
            .bind(nonce)
            .bind(verifier)
            .bind(callback)
            .bind(json!(scopes))
            .bind(end)
            .execute(pg)
            .await?;
            return Ok(response(
                json!({"session_id":sid,"request_id":rid,"verify_url":url,"status":"pending","expires_at":end,"poll_interval":2}),
            ));
        }
        ["passport", "callback"] => {
            let code = r
                .query
                .get("code")
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?;
            let state = r.query.get("state").ok_or_else(invalid)?;
            check(
                q(
                    "UPDATE identity_login_sessions
                     SET status= 'approved', authorization_code=$1, updated_at=now()
                     WHERE state=$2 AND status= 'pending' AND kind= 'passkey' AND expires_at>now()",
                )
                .bind(code)
                .bind(state)
                .execute(pg)
                .await?
                .rows_affected()
                    == 1,
                410,
                "登录会话无效或已过期",
            )?;
            return Ok(axum::response::Html(
                "<meta charset=utf-8>登录已确认，请返回应用。<script>window.close()</script>",
            )
            .into_response());
        }
        _ => {}
    }
    let sid = if pass { p[2] } else { text(&b["session_id"]) };
    let mut tx = pg.begin().await?;
    let row: V = scalar(
        "SELECT to_jsonb(s) FROM identity_login_sessions s
         WHERE id=$1 AND kind=$2 FOR UPDATE",
    )
    .bind(sid)
    .bind(if pass { "passkey" } else { "wallet" })
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    let status = text(&row["status"]);
    if date(&row["expires_at"])? <= Utc::now() {
        return if pass {
            Ok(response(json!({"status":"expired"})))
        } else {
            Err(invalid())
        };
    }
    if pass {
        if r.method == Method::DELETE {
            let new = if matches!(status, "approved" | "pending" | "exchanging") {
                "cancelled"
            } else {
                status
            };
            q("UPDATE identity_login_sessions
                 SET status=$2, authorization_code=NULL, code_verifier=NULL, updated_at=now()
                 WHERE id=$1")
            .bind(sid)
            .bind(new)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(response(json!({"status":new})));
        }
        if status == "completed" {
            return Ok(login(
                r,
                "passport",
                text(&row["wallet_address"]),
                &row["did"],
                &row["username"],
            ));
        }
        if status != "approved" {
            return Ok(response(
                json!({"status":if status=="exchanging"{"pending"}else{status},"message":row["error_message"]}),
            ));
        }
    } else {
        check(status == "pending", 401, "登录会话无效或已使用")?;
    }
    q("UPDATE identity_login_sessions
         SET status= 'exchanging', updated_at=now()
         WHERE id=$1")
    .bind(sid)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let result = if pass {
        node(
            a,
            "exchange",
            json!({
                "code": row["authorization_code"],
                "appId": app_id,
                "redirectUri": row["redirect_uri"],
                "codeVerifier": row["code_verifier"],
                "requestId": row["request_id"]
            }),
        )
        .await
        .and_then(|v| credentials(a, &v, &row, true))
    } else {
        credentials(a, &b["presentation"], &row, false)
    };
    let (state, did, wallet, username) = match &result {
        Ok((d, w, u)) => ("completed", Some(d), Some(w), Some(u)),
        Err(_) => ("failed", None, None, None),
    };
    let n = q("UPDATE identity_login_sessions
         SET status=$2, did=$3, wallet_address=$4, username=$5, authorization_code=NULL,
         code_verifier=NULL, updated_at=now()
         WHERE id=$1 AND status= 'exchanging' AND expires_at>now()")
    .bind(sid)
    .bind(state)
    .bind(did)
    .bind(wallet)
    .bind(username)
    .execute(pg)
    .await?
    .rows_affected();
    if pass && n == 0 {
        return Ok(response(json!({"status":"cancelled"})));
    }
    check(n == 1, 401, "登录会话无效")?;
    match result {
        Ok((d, w, u)) => Ok(login(
            r,
            if pass { "passport" } else { "wallet_identity" },
            &w,
            &json!(d),
            &json!(u),
        )),
        Err(e) if pass => Ok(response(json!({"status":"failed","message":e.1}))),
        Err(e) => Err(e),
    }
}
