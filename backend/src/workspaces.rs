use super::*;
fn io(_: std::io::Error) -> Error {
    err(502, "workspace I/O failed")
}
fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}
fn load(p: &Path) -> V {
    db::read(p, json!({})).unwrap_or_else(|_| json!({}))
}
fn pick(v: &V, keys: &str) -> V {
    keys.split_whitespace()
        .find_map(|k| v.get(k).filter(|x| !x.is_null()))
        .cloned()
        .unwrap_or_default()
}
fn recent(path: &Path) -> Vec<V> {
    let mut items: Vec<_> = read(path)
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<V>(l).ok().filter(V::is_object))
        .take(8)
        .collect();
    items.reverse();
    items
}
fn artifact(root: &Path, v: &mut V) {
    let mut runs = vec![];
    for file in fs::read_dir(root.join("runs"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = file.path();
        let path = dir.join("summary.json");
        if !path.is_file() {
            continue;
        }
        let raw = load(&path);
        let mut item = select(
            &raw,
            "run_id run_started_at run_finished_at strategy_count signal_count order_plan_count order_count suppressed_order_count error_count",
        );
        item["summary_path"] = json!(path);
        item["run_dir"] = json!(dir);
        if item["run_id"].is_null() {
            item["run_id"] = json!(file.file_name().to_string_lossy())
        }
        if item["strategy_count"].is_null() {
            item["strategy_count"] = raw["strategyCount"].clone()
        }
        runs.push(item);
    }
    runs.sort_by_cached_key(|x| {
        std::cmp::Reverse(pick(x, "run_finished_at run_started_at run_id").to_string())
    });
    for run in runs.iter().take(256) {
        let dir = Path::new(text(&run["run_dir"]));
        if dir.join("market_observation.json").is_file()
            || dir.join("watchlist_candidates.json").is_file()
        {
            for k in [
                "market_observation",
                "watchlist_candidates",
                "candidate_review",
                "candidate_reviews",
            ] {
                let data = load(&dir.join(format!("{k}.json")));
                if data.is_array() == k.ends_with('s') {
                    v[k] = data
                }
            }
            break;
        }
    }
    runs.truncate(8);
    v["recent_runs"] = json!(runs);
}
fn stats(v: &mut V) {
    let mut ledger = vec![];
    for (day, l) in v["state"]["order_ledgers"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for (key, o) in l["orders"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, o)| o.is_object())
        {
            let mut e = o.clone();
            e["trading_day"] = json!(day);
            e["order_key"] = json!(key);
            e["guard_active"] = json!(o["guard_active"] != false);
            e["retry_allowed"] = json!(o["retry_allowed"] == true);
            ledger.push(e);
        }
    }
    ledger.sort_by_cached_key(|e| {
        std::cmp::Reverse(
            pick(
                e,
                "recorded_at submitted_at filled_at unlocked_at trading_day",
            )
            .to_string(),
        )
    });
    ledger.truncate(24);
    v["order_ledger_entries"] = json!(ledger);
    let mut qty = 0;
    let mut snapshots = vec![];
    for s in list(&v["strategies"]).iter().filter(|s| s.is_object()) {
        let state = &v["state"]["strategies"][text(&s["id"])];
        let n = [
            &state["strategyState"]["remaining_quantity"],
            &state["position_quantity"],
            &s["position_quantity"],
        ]
        .into_iter()
        .filter_map(V::as_i64)
        .max()
        .unwrap_or_default()
        .max(0);
        qty += n;
        let mut row = json!({
            "id": s["id"],
            "name": s["name"].as_str().unwrap_or(text(&s["id"])),
            "symbol": s["symbol"],
            "strategy": s["strategy"],
            "timeframe": s["timeframe"],
            "enabled": s["enabled"]!=false,
            "lastAction": pick(state,"lastAction last_action"),
            "lastReason": pick(state,"lastReason last_reason"),
            "latestPrice": pick(state,"latestPrice latest_price"),
            "observedAt": pick(state,"observedAt observed_at"),
            "riskOk": state["riskOk"],
            "riskReason": pick(state,"riskReason risk_reason"),
            "positionQuantity": n,
            "snapshotPath": state["snapshotPath"]
        });
        for k in [
            "lastAction",
            "lastReason",
            "symbol",
            "strategy",
            "timeframe",
        ] {
            if row[k].is_null() {
                row[k] = json!("-")
            }
        }
        snapshots.push(row);
    }
    if let Some(x) = snapshots
        .iter()
        .filter(|x| x["observedAt"].is_string())
        .max_by_key(|x| text(&x["observedAt"]))
    {
        for (to, from) in [
            ("last_run_at", "observedAt"),
            ("last_action", "lastAction"),
            ("last_reason", "lastReason"),
            ("last_snapshot_path", "snapshotPath"),
        ] {
            v[to] = x[from].clone()
        }
    }
    v["active_position_quantity"] = json!(qty);
    v["strategy_count"] = json!(snapshots.len());
    v["strategy_snapshots"] = json!(snapshots);
}
fn unlock(path: &Path, b: &V, wallet: &str) -> Result<V> {
    let _guard = db::lock(path)?;
    let mut state = db::read(path, json!({}))?;
    let side = text(&b["side"]).to_lowercase();
    check(
        matches!(side.as_str(), "buy" | "sell")
            && ["strategy_id", "symbol", "reason", "trading_day"]
                .iter()
                .all(|k| !text(&b[k]).trim().is_empty()),
        400,
        "invalid order",
    )?;
    let key = format!("{}|{}|{side}", text(&b["strategy_id"]), text(&b["symbol"]));
    let day = text(&b["trading_day"]);
    let order = &mut state["order_ledgers"][day]["orders"][&key];
    check(order.is_object(), 404, "order not found")?;
    let now = Utc::now();
    let mut history = list(&order["guard_history"]).to_vec();
    history.push(json!({
        "event": "order_guard_unlocked",
        "strategy_id": b["strategy_id"],
        "symbol": b["symbol"],
        "side": side,
        "reason": b["reason"],
        "actor": wallet,
        "ts": now
    }));
    order["guard_history"] = json!(history);
    order["previous_lifecycle_status"] = order["lifecycle_status"].take();
    order["lifecycle_status"] = json!("unlocked");
    order["guard_active"] = json!(false);
    order["retry_allowed"] = json!(true);
    order["unlock_reason"] = b["reason"].clone();
    order["unlocked_at"] = json!(now);
    order["unlocked_by"] = json!(wallet);
    let result = json!({"unlocked":true,"trading_day":day,"order_key":key,"entry":order});
    db::save(path, &state)?;
    Ok(result)
}
pub(super) async fn handle(r: &Request, p: &[&str], wallet: &str) -> Result<Response> {
    let a = &r.app;
    let root = a.root.join("agents/custom");
    let default = a.get("HUB_DEFAULT_MODEL", "gpt-5.3-codex");
    let data = || async {
        if a.pool.is_some() {
            catalog::rows(a, Some(wallet), None).await
        } else {
            Ok(vec![])
        }
    };
    match p {
        ["agents"] => {
            let items = [("trader", "交易员"), ("messenger", "信使")].map(|(k, name)| {
                let path = root.join(k);
                json!({
                    "key": k,
                    "display_name": name,
                    "category": "custom",
                    "path": path,
                    "available": path.is_dir()
                })
            });
            return Ok(response(json!({"items":items})));
        }
        ["agent", "types"] => {
            return Ok(response(
                json!({"agentTypes":[{"id":"whatsapp","name":"WhatsApp eCommerce","requires":["manual_pairing"]},{"id":"dingtalk","name":"DingTalk","requires":["client_id","client_secret"]}]}),
            ));
        }
        ["router", "models"] => {
            let mut models = vec![default.to_owned()];
            for v in data().await? {
                if let Some(m) = v["config_json"]["model"].as_str() {
                    models.push(m.to_owned())
                }
            }
            models.sort();
            models.dedup();
            return Ok(response(json!({"models":models})));
        }
        ["agents", "trader" | "messenger", ..] => {}
        _ => return Err(err(404, "unknown workspace")),
    }
    let dir = root.join(p[1]);
    let mut v = json!({
        "available": dir.exists(),
        "broker": "unavailable",
        "running": false,
        "pid": null,
        "runtime_dir": a.runtime(),
        "strategy_file": "",
        "state_file": a.runtime().join("state.json"),
        "service_log_path": "",
        "strategies": [],
        "state": {},
        "recent_signals": [],
        "recent_orders": [],
        "recent_runs": [],
        "order_ledger_entries": [],
        "diagnostics": {},
        "market_observation": {},
        "watchlist_candidates": [],
        "candidate_review": {},
        "candidate_reviews": [],
        "service_log_tail": "",
        "strategy_count": 0,
        "signal_count": 0,
        "order_count": 0,
        "last_signal_at": null,
        "last_order_at": null,
        "last_run_at": null,
        "last_action": null,
        "last_reason": null,
        "active_position_quantity": 0,
        "strategy_snapshots": [],
        "last_cycle_strategy_count": 0,
        "last_cycle_request_count": 0,
        "last_snapshot_path": null
    });
    if p[1] == "messenger" {
        check(r.method == Method::GET, 405, "unsupported workspace action")?;
        let items: Vec<_> = data()
            .await?
            .iter()
            .filter(|x| x["runtime_type"] == "openclaw")
            .map(|x| catalog::view(x, true))
            .collect();
        let count = items.iter().filter(|x| x["status"] == "running").count();
        v["state"] = json!({"defaultModel":default,"instanceCount":items.len(),"runningCount":count,"items":items});
        v["running"] = json!(count > 0);
        v["broker"] = json!("multi-channel");
        return Ok(response(v));
    }
    if !dir.exists() {
        check(r.method == Method::GET, 404, "agent not found")?;
        return Ok(response(v));
    }
    let config = dir.join("config/trader.env");
    let template = dir.join("config/trader.env.template");
    let raw = read(if config.exists() { &config } else { &template });
    let vars: HashMap<_, _> = raw
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim().trim_matches(['\'', '"'])))
        .collect();
    let get = |k: &str| vars.get(k).copied().unwrap_or("");
    let runtime = dir.join(vars.get("TRADER_RUNTIME_DIR").copied().unwrap_or("runtime"));
    let path = dir.join(
        vars.get("TRADER_STRATEGY_FILE")
            .copied()
            .unwrap_or("config/strategies.yaml"),
    );
    let state = runtime.join("state.json");
    let broker = vars.get("TRADER_BROKER").copied().unwrap_or("paper");
    let b = &r.body;
    let _guard = if r.method == Method::PUT {
        Some(db::lock(&path)?)
    } else {
        None
    };
    let yaml: V = if path.exists() {
        serde_yaml::from_str(&read(&path)).map_err(|_| err(422, "invalid strategy file"))?
    } else {
        json!({})
    };
    let mut strategies = list(&yaml["strategies"]).to_vec();
    if r.method == Method::PUT {
        let next = text(&b["broker"]).trim().to_lowercase();
        let s = &b["strategy"];
        let id = text(&s["id"]);
        check(
            matches!(next.as_str(), "paper" | "eastmoney_stub")
                && !id.trim().is_empty()
                && !text(&s["symbol"]).trim().is_empty(),
            400,
            "invalid broker or strategy",
        )?;
        if let Some(item) = strategies
            .iter_mut()
            .find(|x| x["id"] == b["strategy_id"].as_str().unwrap_or(id))
        {
            *item = s.clone()
        } else {
            strategies.push(s.clone())
        }
        let mut body: Vec<_> = raw
            .lines()
            .filter(|l| !l.trim().starts_with("TRADER_BROKER="))
            .collect();
        let line = format!("TRADER_BROKER={next}\n");
        body.push(&line);
        let y = serde_yaml::to_string(&json!({"strategies":strategies}))
            .map_err(|_| err(400, "invalid strategy"))?;
        write_private(&path, y.as_bytes()).map_err(io)?;
        write_private(&config, body.join("\n").as_bytes()).map_err(io)?;
        return Ok(response(
            json!({"saved":true,"broker":next,"strategyCount":strategies.len()}),
        ));
    }
    let mut errors = vec![];
    let mut warnings = vec![];
    let access = !get("IFIND_ACCESS_TOKEN").is_empty();
    let refresh = !get("IFIND_REFRESH_TOKEN").is_empty();
    if !access && !refresh {
        errors
            .push("IFIND_ACCESS_TOKEN or IFIND_REFRESH_TOKEN is required for live data".to_owned())
    }
    if access && !refresh {
        warnings.push("IFIND_REFRESH_TOKEN is not configured")
    }
    if !path.exists() {
        errors.push("strategy file not found".into())
    }
    let mut ids = vec![];
    let mut symbols = vec![];
    let mut enabled = 0;
    for (i, s) in strategies.iter().enumerate() {
        for k in ["id", "symbol", "strategy"] {
            if text(&s[k]).trim().is_empty() {
                errors.push(format!("strategy[{i}] missing {k}"))
            }
        }
        if ids.contains(&&s["id"]) {
            errors.push(format!("duplicate strategy id: {}", text(&s["id"])))
        }
        ids.push(&s["id"]);
        symbols.push(text(&s["symbol"]));
        enabled += usize::from(s["enabled"] != false);
    }
    symbols.sort();
    symbols.dedup();
    if !strategies.is_empty() && enabled == 0 {
        warnings.push("no enabled strategy")
    }
    let supported = matches!(broker, "paper" | "eastmoney_stub");
    if !supported {
        errors.push("unsupported broker".into())
    }
    let diag = json!({
        "ok": errors.is_empty(),
        "errors": errors,
        "warnings": warnings,
        "broker": {"provider":broker,"supported":supported,"status":{"provider":broker,"configured":broker=="paper"||!get("TRADER_EASTMONEY_ACCOUNT_ID").is_empty(),"liveTradingEnabled":false}},
        "ifind": {"access_token_configured":access,"refresh_token_configured":refresh},
        "runtime": {"runtime_dir":{"path":runtime,"exists":runtime.exists(),"is_dir":runtime.is_dir()},"state_file":{"path":state,"exists":state.exists()}},
        "strategies": {"count":strategies.len(),"ids":ids,"enabled_count":enabled,"disabled_count":strategies.len()-enabled,"symbols":symbols}
    });
    if let [_, _, "actions", name] = p {
        let action = name.replace('-', "_");
        let result = match *name {
            "diagnose" => diag,
            "unlock-order" => unlock(&state, b, wallet)?,
            "init-config" => {
                let mut files = vec![];
                let mut errors = vec![];
                for (kind, src, dst) in [
                    ("env", template, config),
                    (
                        "strategy",
                        dir.join("config/strategies.yaml.template"),
                        path,
                    ),
                ] {
                    let status = if dst.exists() {
                        "exists"
                    } else if !src.exists() {
                        errors.push("missing template");
                        "missing_template"
                    } else {
                        fs::create_dir_all(dst.parent().unwrap()).map_err(io)?;
                        let mut f = fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(&dst)
                            .map_err(io)?;
                        f.write_all(&fs::read(&src).map_err(io)?).map_err(io)?;
                        "created"
                    };
                    files.push(json!({"kind":kind,"source":src,"target":dst,"status":status}));
                }
                json!({"ok":errors.is_empty(),"errors":errors,"files":files})
            }
            _ => {
                let script = match *name {
                    "run-once" => "run_once.sh",
                    "start" => "start_bot.sh",
                    "stop" => "stop_bot.sh",
                    _ => return Err(err(405, "unsupported action")),
                };
                let out = tokio::process::Command::new(dir.join("scripts").join(script))
                    .current_dir(dir)
                    .kill_on_drop(true)
                    .output()
                    .await
                    .map_err(io)?;
                check(out.status.success(), 502, "trader action failed")?;
                return Ok(response(
                    json!({"executed":true,"action":action,"stdout":String::from_utf8_lossy(&out.stdout).trim()}),
                ));
            }
        };
        return Ok(response(
            json!({"executed":*name!="init-config"||result["ok"]==true,"action":action,"stdout":result.to_string()}),
        ));
    }
    let log = runtime.join("logs/service.log");
    let content = read(&log);
    let pid = read(&runtime.join("trader.pid"))
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|n| *n > 1 && nix::sys::signal::kill(nix::unistd::Pid::from_raw(*n), None).is_ok());
    v["running"] = json!(pid.is_some());
    v["pid"] = json!(pid);
    v["broker"] = json!(broker);
    v["runtime_dir"] = json!(runtime);
    v["strategy_file"] = json!(path);
    v["state_file"] = json!(state);
    v["service_log_path"] = json!(log);
    v["strategies"] = json!(strategies);
    v["state"] = load(&state);
    v["diagnostics"] = diag;
    for k in ["signal", "order"] {
        let items = recent(&runtime.join(format!("{k}s.jsonl")));
        v[format!("{k}_count")] = json!(items.len());
        v[format!("last_{k}_at")] = items
            .last()
            .map(|x| pick(x, "ts timestamp created_at time"))
            .unwrap_or_default();
        v[format!("recent_{k}s")] = json!(items);
    }
    v["service_log_tail"] = json!(
        content
            .lines()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    );
    let n = content
        .lines()
        .rev()
        .find_map(|l| l.split_once("cycle result="))
        .and_then(|(_, s)| serde_json::from_str::<V>(s).ok())
        .and_then(|x| x["strategyCount"].as_u64())
        .unwrap_or(0);
    v["last_cycle_strategy_count"] = json!(n);
    v["last_cycle_request_count"] = json!(n * 2);
    stats(&mut v);
    artifact(&runtime, &mut v);
    Ok(response(v))
}
