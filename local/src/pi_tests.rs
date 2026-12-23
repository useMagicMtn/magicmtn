//! End-to-end local orchestration using a real guest supervisor and a fake
//! provider boundary. No network service, account credential or VM is needed.
use super::*;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use magicmtn_provider_framework::host::Release;
use tower::ServiceExt;

#[test]
fn retries_back_off_to_a_bound_and_reset_after_recovery() {
    for interval in [200, 250, 1000] {
        let mut retry = Retry::new(Duration::from_millis(interval));
        let mut prior = Duration::ZERO;
        for _ in 0..40 {
            let delay = retry.delay(
                Err(anyhow::anyhow!("private provider response")),
                Some(Uuid::nil()),
                "sandbox_transport",
            );
            assert!(delay > Duration::from_millis(interval));
            assert!(delay >= prior);
            assert!(delay <= Duration::from_secs(30));
            prior = delay;
        }
        assert_eq!(prior, Duration::from_secs(30));
        assert_eq!(
            retry.delay(Ok(()), Some(Uuid::nil()), "sandbox_transport"),
            Duration::from_millis(interval)
        );
        assert_eq!(
            retry.delay(
                Err(anyhow::anyhow!("another failure")),
                Some(Uuid::nil()),
                "sandbox_transport"
            ),
            Duration::from_millis(interval * 2)
        );
    }
}

#[test]
fn diagnostics_classify_wrapped_errors_without_including_their_contents() {
    let database = anyhow::Error::from(sqlx::Error::Protocol("secret database details".into()))
        .context("private context");
    assert_eq!(error_category(&database, "sandbox_transport"), "database");
    let protocol = serde_json::from_str::<Value>("secret payload").unwrap_err();
    assert_eq!(
        error_category(&protocol.into(), "inference_relay"),
        "protocol"
    );
    assert_eq!(
        error_category(
            &anyhow::anyhow!("token=secret prompt=private"),
            "sandbox_transport"
        ),
        "sandbox_transport"
    );
}

#[test]
fn retry_logs_include_session_and_category_but_exclude_error_text() {
    #[derive(Clone)]
    struct Writer(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let output = Arc::new(std::sync::Mutex::new(Vec::new()));
    let writer = Writer(output.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .with_writer(move || writer.clone())
        .finish();
    let id = Uuid::new_v4();
    tracing::subscriber::with_default(subscriber, || {
        let mut retry = Retry::new(Duration::from_millis(200));
        retry.delay(
            Err(
                anyhow::Error::from(sqlx::Error::Protocol("token=secret prompt=private".into()))
                    .context("private context"),
            ),
            Some(id),
            "sandbox_transport",
        );
        retry.delay(Ok(()), Some(id), "sandbox_transport");
    });
    let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
    assert!(log.contains(&id.to_string()), "{log}");
    assert!(log.contains("database"), "{log}");
    assert!(log.contains("sandbox_transport"), "{log}");
    assert!(log.contains("recovered"), "{log}");
    for private in ["secret", "private", "token=", "prompt="] {
        assert!(!log.contains(private), "{log}");
    }
}

#[tokio::test]
async fn failed_inventory_read_preserves_workers_and_successful_empty_read_cancels_them(
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(&dir.path().join("local.sqlite3")).await?;
    let service = Service::new(db, Registry::from_releases(vec![])?, 3600);
    let id = Uuid::new_v4();
    let (sender, mut receiver) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _sender = sender;
        std::future::pending::<()>().await;
    });
    let task_id = task.id();
    let mut workers = HashMap::from([(id, AbortOnDrop(task))]);
    tokio::task::yield_now().await;
    let model = Uuid::new_v4();
    sqlx::query("INSERT INTO local_models(id,binding,model) VALUES(?,'{}','{}')")
        .bind(model.to_string())
        .execute(&service.db.pool)
        .await?;
    sqlx::query("INSERT INTO local_pi_sessions(id,model_id,provider) VALUES(?,?,'test')")
        .bind(id.to_string())
        .bind(model.to_string())
        .execute(&service.db.pool)
        .await?;
    service.refresh_workers(&mut workers).await?;
    assert_eq!(workers[&id].0.id(), task_id);
    sqlx::query("ALTER TABLE local_pi_sessions RENAME TO unavailable_sessions")
        .execute(&service.db.pool)
        .await?;
    let error = service.refresh_workers(&mut workers).await.unwrap_err();
    assert_eq!(error_category(&error, "session_inventory"), "database");
    assert_eq!(workers[&id].0.id(), task_id);
    assert!(!workers[&id].0.is_finished());
    assert_eq!(
        receiver.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    );

    sqlx::query("ALTER TABLE unavailable_sessions RENAME TO local_pi_sessions")
        .execute(&service.db.pool)
        .await?;
    service.refresh_workers(&mut workers).await?;
    assert_eq!(workers[&id].0.id(), task_id);
    sqlx::query("UPDATE local_pi_sessions SET desired='terminated' WHERE id=?")
        .bind(id.to_string())
        .execute(&service.db.pool)
        .await?;
    service.refresh_workers(&mut workers).await?;
    assert!(workers.is_empty());
    assert!(tokio::time::timeout(Duration::from_secs(1), receiver)
        .await?
        .is_err());
    Ok(())
}

async fn request(app: &Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"error":String::from_utf8_lossy(&bytes)})),
    )
}

async fn fixture() -> Result<(tempfile::TempDir, Service)> {
    fixture_with_discovery(false).await
}

async fn fixture_with_discovery(discovery: bool) -> Result<(tempfile::TempDir, Service)> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let guest = dir.path().join("guest");
    std::fs::create_dir_all(guest.join("home"))?;
    std::fs::create_dir_all(guest.join("bin"))?;
    let pi = guest.join("bin/pi");
    std::fs::write(
        &pi,
        r#"#!/usr/bin/env python3
import json,os,pathlib,sys,urllib.request
root=pathlib.Path(os.environ['PI_CODING_AGENT_DIR'])
model=json.loads((root/'models.json').read_text())['providers']['magicmtn']
print('PI_READY',flush=True)
for line in sys.stdin:
    if line.strip()=='infer':
        body={'model':model['models'][0]['id'],'messages':[{'role':'user','content':[{'type':'text','text':'hel'},{'type':'text','text':'lo'}]}],'store':False,'stream':True,'max_tokens':32}
        request=urllib.request.Request(model['baseUrl']+'/chat/completions',json.dumps(body).encode(),{'Authorization':'Bearer '+model['apiKey'],'Content-Type':'application/json'})
        with urllib.request.urlopen(request,timeout=20) as response:
            print('INFERENCE '+response.read().decode(),flush=True)
    else:
        print('INPUT '+line.strip(),flush=True)
"#,
    )?;
    std::fs::set_permissions(&pi, std::fs::Permissions::from_mode(0o700))?;
    let mut caps = json!({"inference_tasks":["chat"],"inference_models":[{"id":"model-alpha","name":"Alpha","context_window":32768,"max_tokens":4096},{"id":"model-beta","name":"Beta","context_window":65536,"max_tokens":8192}],"inference_deployment_operations":["create","status","start","delete"],"egress":true,"sandbox_operations":["prepare_image","create","status","exec_bounded","terminate"],"editable_surfaces":[],"observe":false,"evaluate":false,"deploy":false});
    caps["inference_model_discovery"] = json!(discovery);
    let catalog_source = dir.path().join("catalog-source.json");
    let entries: Vec<_> = caps["inference_models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| json!({"model":model,"deployment_required":false}))
        .collect();
    std::fs::write(&catalog_source, serde_json::to_vec(&entries)?)?;
    let manifest = json!({"manifest_version":1,"provider_version":"0.1.0","capabilities":caps});
    let script = dir.path().join("provider");
    let source = format!(
        r#"#!/usr/bin/env python3
import base64,json,os,pathlib,signal,sqlite3,subprocess,sys
manifest=json.loads({manifest})
guest={guest}
for line in sys.stdin:
    rpc=json.loads(line); op=rpc['operation']; name=op['name']
    with open({events},'a') as log: log.write(json.dumps(dict(op,pid=os.getpid()))+'\n')
    op=op.get('arguments',{{}})
    if name=='describe': result={{'kind':'description','value':manifest}}
    elif name=='inference_models_list': result={{'kind':'inference_models','value':json.loads(pathlib.Path({catalog_source}).read_text())}}
    elif name=='inference_deployment_create':
        assert len(op['spec']['name'])<=64
        result={{'kind':'inference_deployment','value':{{'resource':{{'provider_id':'endpoint-test'}},'model':op['spec']['model'],'inference_model':'endpoint:test','state':'ready','ready_replicas':1}}}}
    elif name in ('inference_deployment_start','inference_deployment_status'):
        assert op['resource']['provider_id']=='endpoint-test'
        result={{'kind':'inference_deployment','value':{{'resource':op['resource'],'model':'model-beta','inference_model':'endpoint:test','state':'ready','ready_replicas':1}}}}
    elif name=='infer':
        assert op['request']['input']['messages'][0]['content']=='hello'
        assert op['request']['model']['model']=='endpoint:test'
        assert op['request']['model']['parameters']=={{'max_tokens':32}}
        assert set(op['request']['input'])=={{'messages'}}
        result={{'kind':'inference','value':{{'model':'model-beta','output':{{'message':{{'role':'assistant','content':'ANSWER_FROM_SELECTED_ENDPOINT'}},'usage':{{'prompt_tokens':2,'completion_tokens':3,'total_tokens':5}},'finish_reason':'stop'}}}}}}
    elif name=='sandbox_create': result={{'kind':'sandbox','value':{{'provider_id':'test-guest','status':'running','create_time_ms':1,'metadata':{{}}}}}}
    elif name=='sandbox_status': result={{'kind':'sandbox_status','value':'running'}}
    elif name=='sandbox_exec_bounded' and pathlib.Path({transport_failure}).exists():
        result={{'kind':'exec','value':{{'stdout':'','stderr':'private provider diagnostic','exit_code':1,'elapsed_ms':1,'timed_out':False,'truncated':False}}}}
    elif name=='sandbox_exec_bounded':
        assert len(op['args'])<=32 and all(len(a.encode())<=2048 for a in op['args'])
        args=[a.replace('/computer',guest) for a in op['args']]
        if len(args)>=4 and args[1]=='start':
            config=json.loads(base64.b64decode(''.join(args[3:]))); config['workspace']=guest
            encoded=base64.b64encode(json.dumps(config).encode()).decode()
            args[3:]=[encoded[i:i+1600] for i in range(0,len(encoded),1600)]
        env=dict(os.environ,HOME=guest+'/home',PATH=guest+'/bin:'+os.environ['PATH'],PYTHONPATH={runtime})
        proc=subprocess.run([op['command']]+args,capture_output=True,text=True,env=env,timeout=10)
        if proc.returncode: print(proc.stderr,file=sys.stderr)
        result={{'kind':'exec','value':{{'stdout':proc.stdout,'stderr':proc.stderr,'exit_code':proc.returncode,'elapsed_ms':1,'timed_out':False,'truncated':False}}}}
    elif name=='sandbox_terminate':
        for state in pathlib.Path(guest+'/home/.magicmtn/local-pi').glob('*/state.sqlite3'):
            with sqlite3.connect(state) as db:
                db.execute("INSERT OR REPLACE INTO state VALUES ('desired','\"stopped\"')")
        result={{'kind':'done'}}
    else: result={{'kind':'done'}}
    print(json.dumps({{'id':rpc['id'],'protocol_version':1,'provider':rpc['provider'],'outcome':{{'ok':result}}}}),flush=True)
    if name=='shutdown': break
"#,
        manifest = serde_json::to_string(&manifest.to_string())?,
        guest = serde_json::to_string(&guest.to_string_lossy())?,
        catalog_source = serde_json::to_string(&catalog_source.to_string_lossy())?,
        events = serde_json::to_string(&dir.path().join("events").to_string_lossy())?,
        transport_failure =
            serde_json::to_string(&dir.path().join("transport-failure").to_string_lossy())?,
        runtime = serde_json::to_string(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../runtime")
                .to_string_lossy()
        )?
    );
    std::fs::write(&script, &source)?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
    let release: Release = serde_json::from_value(
        json!({"package":{"name":"test-local","version":"0.1.0","protocol_version":1,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"sha256":hex::encode(Sha256::digest(source.as_bytes()))},"manifest":manifest,"active":true,"executable":script}),
    )?;
    let registry = Registry::from_releases(vec![release])?
        .with_model_catalog_directory(dir.path().join("model-catalogs"));
    let db = Database::open(&dir.path().join("local.sqlite3")).await?;
    db.bootstrap(&registry).await?;
    magicmtn_engine::sandbox_images::seed(&db).await?;
    let binding = db.binding(None, None, "test-local").await?;
    let images = magicmtn_engine::sandbox_images::manifests(&db, "canonical").await?;
    magicmtn_engine::sandbox_images::save(
        &db,
        "canonical",
        &binding,
        &magicmtn_sdk::image_registry::PreparedImage {
            image: images["linux/arm64"].clone(),
            platform: "linux/arm64".into(),
            artifact: "prepared-test".into(),
            configuration: Default::default(),
        },
    )
    .await?;
    Ok((dir, Service::new(db, registry, 3600)))
}

async fn wait_tick(service: &Service, id: Uuid, expected: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        service.tick(id).await?;
        let chunks: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT data FROM local_pi_output WHERE session_id=? ORDER BY start",
        )
        .bind(id.to_string())
        .fetch_all(&service.db.pool)
        .await?;
        let output = String::from_utf8_lossy(&chunks.concat()).into_owned();
        if output.contains(expected) {
            return Ok(());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "missing terminal output: {expected}; got {output}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn ready_workspace(service: &Service) -> Result<Uuid> {
    let models = service.models().await?;
    service
        .select(models[1]["id"].as_str().unwrap().parse()?)
        .await?;
    let id = Uuid::new_v4();
    let (status, _) = request(
        &service.clone().router(),
        "POST",
        "/v1/pi/workspaces",
        json!({"provider":"test-local","idempotency_key":id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    wait_tick(service, id, "PI_READY").await?;
    Ok(id)
}

/// Samples processes as the dashboard does. The sampler reads /proc, so its
/// result depends on the test host and is ignored.
async fn sample(service: Service, id: Uuid) {
    let _ = crate::dashboard::computer_processes(
        State((service.db.clone(), service.registry.clone())),
        Path(id),
    )
    .await;
}

/// Provider processes that ran an exec whose second argument starts with `prefix`.
fn provider_pids(dir: &tempfile::TempDir, prefix: &str) -> Vec<u64> {
    let events = std::fs::read_to_string(dir.path().join("events")).unwrap();
    let mut pids: Vec<u64> = events
        .lines()
        // The last line can still be in the middle of being written.
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| {
            event["name"] == "sandbox_exec_bounded"
                && event["arguments"]["args"][1]
                    .as_str()
                    .is_some_and(|argument| argument.starts_with(prefix))
        })
        .map(|event| event["pid"].as_u64().unwrap())
        .collect();
    pids.dedup();
    pids
}

const SAMPLER: &str = "import base64,sys;exec(";

fn process_running(pid: u64) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

async fn stop_workspace(service: &Service, id: Uuid) -> Result<()> {
    service.exchange(id, json!({"desired":"stopped"})).await?;
    service.registry.release(&format!("sandbox:{id}")).await;
    Ok(())
}

#[tokio::test]
async fn process_samples_use_their_own_connection_even_when_abandoned() -> Result<()> {
    let (dir, service) = fixture().await?;
    let id = ready_workspace(&service).await?;
    let leaving = tokio::spawn(sample(service.clone(), id));
    let first = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(pid) = provider_pids(&dir, SAMPLER).first() {
                break *pid;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await?;
    leaving.abort();
    let left_early = leaving.await.is_err();
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        while process_running(first) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .is_ok();
    sample(service.clone(), id).await;
    let sampler = provider_pids(&dir, SAMPLER);
    service.tick(id).await?;
    let terminal = provider_pids(&dir, "exchange");
    stop_workspace(&service, id).await?;
    assert!(left_early, "the sample finished before it was abandoned");
    assert!(
        closed,
        "the abandoned sample's provider process stayed open"
    );
    assert_eq!(sampler.len(), 2);
    assert!(
        !sampler.iter().any(|pid| terminal.contains(pid)),
        "process sampling shares the terminal's provider connection"
    );
    assert_eq!(
        terminal.len(),
        1,
        "the terminal's provider process restarted"
    );
    Ok(())
}

#[tokio::test]
async fn transport_failure_is_visible_and_recovers_without_recreating_the_agent() -> Result<()> {
    let (dir, service) = fixture().await?;
    let models = service.models().await?;
    service
        .select(models[1]["id"].as_str().unwrap().parse()?)
        .await?;
    let id = Uuid::new_v4();
    let app = service.clone().router();
    let (status, _) = request(
        &app,
        "POST",
        "/v1/pi/workspaces",
        json!({"provider":"test-local","idempotency_key":id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    wait_tick(&service, id, "PI_READY").await?;

    let fault = dir.path().join("transport-failure");
    std::fs::write(&fault, "fail sandbox transport")?;
    let worker = service.spawn_worker(id);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let session = service.session(id).await?;
            if session["transport"] == "unavailable" {
                assert_eq!(session["error_category"], "sandbox_transport");
                assert_eq!(session["generation"], 1);
                break Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    std::fs::remove_file(fault)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let session = service.session(id).await?;
            if session["transport"].is_null() {
                assert!(session["error_category"].is_null());
                assert_eq!(session["generation"], 1);
                break Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    drop(worker);
    let events: Vec<Value> = std::fs::read_to_string(dir.path().join("events"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["name"] == "sandbox_create")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["name"] == "sandbox_exec_bounded"
                && event["arguments"]["args"][1] == "start")
            .count(),
        1
    );
    assert_eq!(
        request(
            &app,
            "POST",
            &format!("/v1/pi/workspaces/{id}/terminate"),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    Ok(())
}

#[tokio::test]
async fn selected_model_endpoint_and_pi_survive_detach_and_host_restart() -> Result<()> {
    let (dir, service) = fixture().await?;
    let app = service.clone().router();
    let (_, catalog) = request(&app, "GET", "/v1/pi/catalog", json!(null)).await;
    assert!(catalog["defaults"]["model_id"].is_null());
    let selected = &catalog["models"][1]["id"];
    let (status, result) = request(
        &app,
        "POST",
        "/v1/pi/defaults",
        json!({"model_id":selected}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["deployment"]["model"], "model-beta");
    let id = Uuid::new_v4();
    let create = json!({"provider":"test-local","idempotency_key":id});
    assert_eq!(
        request(&app, "POST", "/v1/pi/workspaces", create.clone())
            .await
            .0,
        StatusCode::OK
    );
    let saved = service.db.get(id).await?.unwrap();
    assert_eq!(saved["metadata"]["_magicmtn_image_selection"], "canonical");
    wait_tick(&service, id, "PI_READY").await?;
    // Payloads cross both per-argument and per-command transport boundaries.
    let payload: Vec<u8> = (0..70_000).map(|index| (index % 251) as u8).collect();
    service.upload(id, "~/large-payload", &payload).await?;
    assert_eq!(
        std::fs::read(dir.path().join("guest/home/large-payload"))?,
        payload
    );
    let guest = dir
        .path()
        .join(format!("guest/home/.magicmtn/local-pi/{id}"));
    let pid: Value = serde_json::from_str(&std::fs::read_to_string(guest.join("config.json"))?)?;
    assert!(
        pid["token"].is_null(),
        "host configuration must not contain an account credential"
    );
    let (_, attached) = request(
        &app,
        "POST",
        &format!("/v1/pi/workspaces/{id}/terminal"),
        json!({"cols":100,"rows":30}),
    )
    .await;
    let input = json!({"client_id":attached["client_id"],"seq":1,"input":B64.encode("infer\n"),"cursor":0,"cols":100,"rows":30});
    let poll_path = format!("/v1/pi/workspaces/{id}/terminal/poll");
    assert_eq!(
        request(&app, "POST", &poll_path, input.clone()).await.0,
        StatusCode::OK
    );
    service.tick(id).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        service.tick(id).await?;
        let snapshot: Value =
            sqlx::query_scalar("SELECT snapshot FROM local_pi_sessions WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&service.db.pool)
                .await?;
        if snapshot["request"].is_object() {
            break;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "guest did not request inference"
        );
    }
    service.relay(id).await?;
    wait_tick(&service, id, "ANSWER_FROM_SELECTED_ENDPOINT").await?;
    // Simulate losing a poll response after delivery. It cannot type the turn twice.
    request(&app, "POST", &poll_path, input).await;
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM local_pi_inputs WHERE session_id=?")
        .bind(id.to_string())
        .fetch_one(&service.db.pool)
        .await?;
    assert_eq!(queued, 0);
    // Restart the host assembly, retaining its SQLite state and the live guest.
    let reopened = Database::open(&dir.path().join("local.sqlite3")).await?;
    reopened.bootstrap(&service.registry).await?;
    let recovered = Service::new(reopened, service.registry.clone(), 3600);
    let app = recovered.clone().router();
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/pi/defaults",
            json!({"model_id":selected})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(&app, "POST", "/v1/pi/workspaces", create).await.0,
        StatusCode::OK
    );
    recovered.tick(id).await?;
    let events = std::fs::read_to_string(dir.path().join("events"))?;
    let events: Vec<Value> = events
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(
        events
            .iter()
            .filter(|v| v["name"] == "inference_deployment_create")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|v| v["name"] == "sandbox_create")
            .count(),
        1
    );
    assert_eq!(events.iter().filter(|v| v["name"] == "infer").count(), 1);
    // At-most-once inference receipts fail an interrupted turn instead of replaying it.
    let interrupted = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO local_pi_inference(session_id,request_id) VALUES(?,?)")
        .bind(id.to_string())
        .bind(&interrupted)
        .execute(&recovered.db.pool)
        .await?;
    let uncertain = recovered.infer(id, &interrupted, 0).await?;
    assert_eq!(uncertain["error"]["type"], "interrupted");
    // The relay must return an error to the guest even when it cannot decode the request.
    let guest_db = sqlx::SqlitePool::connect(guest.join("state.sqlite3").to_str().unwrap()).await?;
    let malformed = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO requests(id,request) VALUES(?,'bad json')")
        .bind(&malformed)
        .execute(&guest_db)
        .await?;
    recovered.tick(id).await?;
    assert!(recovered.relay(id).await.is_err());
    let response: Value = sqlx::query_scalar("SELECT response FROM requests WHERE id=?")
        .bind(malformed)
        .fetch_one(&guest_db)
        .await?;
    assert_eq!(response["error"]["type"], "relay_error");
    assert!(!response.to_string().contains("bad json"));
    guest_db.close().await;
    let (_, stopping) = request(
        &app,
        "POST",
        &format!("/v1/pi/workspaces/{id}/stop"),
        json!({}),
    )
    .await;
    assert_eq!(stopping["desired"], "stopped");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        recovered.tick(id).await?;
        if recovered.session(id).await?["status"] == "stopped" {
            break;
        }
        ensure!(tokio::time::Instant::now() < deadline, "guest did not stop");
    }
    assert_eq!(
        request(
            &app,
            "POST",
            &format!("/v1/pi/workspaces/{id}/restart"),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(recovered.session(id).await?["exit_code"].is_null());
    recovered.tick(id).await?;
    assert!(recovered.session(id).await?["exit_code"].is_null());
    let files: Vec<_> =
        std::fs::read_dir(guest.join("pi/sessions"))?.collect::<std::io::Result<_>>()?;
    assert_eq!(
        files.len(),
        1,
        "restart must retain the existing Pi conversation"
    );
    recovered.exchange(id, json!({"desired":"stopped"})).await?;
    recovered.registry.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn runtime_catalog_is_cached_and_refreshes_without_deploying_models() -> Result<()> {
    let (directory, service) = fixture_with_discovery(true).await?;
    let source = directory.path().join("catalog-source.json");
    let app = service.clone().router();
    let (status, first) = request(&app, "GET", "/v1/pi/catalog", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["models"].as_array().unwrap().len(), 2);
    let id: Uuid = serde_json::from_value(first["models"][0]["id"].clone())?;
    service.select(id).await?;
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/pi/catalog")
                .header(
                    "magic-catalog-models",
                    first["models_revision"].as_str().unwrap(),
                )
                .body(Body::empty())?,
        )
        .await?;
    let conditional: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await?)?;
    assert_eq!(conditional["models_unchanged"], true);
    assert!(conditional.get("models").is_none());
    assert_eq!(conditional["defaults"]["model_id"], id.to_string());
    let operations = std::fs::read_to_string(directory.path().join("events"))?;
    assert_eq!(
        operations
            .lines()
            .filter(|line| line.contains("inference_models_list"))
            .count(),
        1
    );
    assert!(!operations.contains("inference_deployment_create"));
    assert_eq!(
        std::fs::read_dir(directory.path().join("model-catalogs"))?.count(),
        1
    );

    let entries: Vec<Value> = serde_json::from_slice(&std::fs::read(&source)?)?;
    std::fs::write(&source, serde_json::to_vec(&entries[1..])?)?;
    let (status, refreshed) = request(&app, "POST", "/v1/pi/catalog/refresh", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(refreshed["models"].as_array().unwrap().len(), 1);
    assert!(refreshed["defaults"]["model_id"].is_null());
    assert!(service.select(id).await.is_err());
    std::fs::write(
        &source,
        serde_json::to_vec(&vec![entries[1].clone(), entries[1].clone()])?,
    )?;
    assert_eq!(
        request(&app, "POST", "/v1/pi/catalog/refresh", Value::Null)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (_, retained) = request(&app, "GET", "/v1/pi/catalog", Value::Null).await;
    assert_eq!(retained["models"], refreshed["models"]);
    service
        .db
        .bootstrap(&Registry::from_releases(vec![])?)
        .await?;
    let (_, removed) = request(&app, "GET", "/v1/pi/catalog", Value::Null).await;
    assert_eq!(removed["models"], json!([]));
    std::fs::write(&source, serde_json::to_vec(&entries)?)?;
    service.db.bootstrap(&service.registry).await?;
    assert_eq!(service.models().await?.len(), 2);
    service.registry.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn selecting_a_saved_deployment_resumes_without_recreating_it() -> Result<()> {
    let (dir, service) = fixture().await?;
    let id = serde_json::from_value(service.models().await?[1]["id"].clone())?;
    service.select(id).await?;
    for state in ["stopped", "unknown", "failed", "deleted"] {
        sqlx::query(
            "UPDATE local_models SET deployment=json_set(deployment,'$.state',?) WHERE id=?",
        )
        .bind(state)
        .bind(id.to_string())
        .execute(&service.db.pool)
        .await?;
        let selected = service.select(id).await;
        if matches!(state, "failed" | "deleted") {
            assert!(selected
                .unwrap_err()
                .to_string()
                .contains("provisioning failed"));
        } else {
            assert_eq!(selected?["deployment"]["state"], "ready");
            let persisted: String = sqlx::query_scalar("SELECT state FROM local_models WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&service.db.pool)
                .await?;
            assert_eq!(persisted, "Ready");
        }
    }
    let events = std::fs::read_to_string(dir.path().join("events"))?;
    for op in [
        "inference_deployment_create",
        "inference_deployment_start",
        "inference_deployment_status",
    ] {
        assert_eq!(events.lines().filter(|line| line.contains(op)).count(), 1);
    }
    service.registry.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn stopped_session_skips_initialization_and_tracks_sandbox_exit() -> Result<()> {
    let (_dir, service) = fixture().await?;
    let app = service.clone().router();
    let model = serde_json::from_value(service.models().await?[1]["id"].clone())?;
    service.select(model).await?;
    let id = Uuid::new_v4();
    let path = "/v1/pi/workspaces";
    let (status, created) = request(
        &app,
        "POST",
        path,
        json!({"model_id":model,"idempotency_key":id,"provider":"test-local"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(
        request(&app, "GET", path, json!(null)).await.1["workspaces"],
        json!([created])
    );
    let status_path = format!("{path}/{id}/session");
    assert_eq!(
        request(&app, "GET", &status_path, json!(null)).await.1,
        created
    );
    assert!(service
        .exec(id, vec!["x".repeat(2049)])
        .await
        .unwrap_err()
        .to_string()
        .contains("exceeds"));
    assert!(service.exec(Uuid::new_v4(), vec![]).await.is_err());
    request(&app, "POST", &format!("{path}/{id}/stop"), json!({})).await;
    service.tick(id).await?;
    assert_eq!(service.session(id).await?["status"], "stopped");
    sqlx::query("UPDATE sandboxes SET record=json_set(record,'$.status','ended') WHERE id=?")
        .bind(id.to_string())
        .execute(&service.db.pool)
        .await?;
    service.tick(id).await?;
    service.tick(id).await?;
    let ended = service.session(id).await?;
    assert_eq!(ended["desired"], "terminated");
    assert_eq!(ended["exit_code"], 0);
    service.registry.shutdown().await;
    Ok(())
}
