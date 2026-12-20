use super::*;

async fn check(gw: &Gateway, prefix: &str, model: &str, expected: &str) {
    let c = client();
    let url = format!("http://{}{prefix}/v1/rerank?trace=a%2Bb", gw.addr());
    let body = json!({"model":model,"query":"找猫","documents":["cat","dog","猫"],"top_n":2});
    let v = response(
        c.post(&url)
            .bearer_auth(ACCESS)
            .header("cookie", "fake=1")
            .json(&body),
        200,
    )
    .await;
    assert_eq!(
        v["probe"],
        json!({"body":body,"alias":expected,"query":"trace=a%2Bb","credential":false})
    );
    assert_eq!(v["model"], model);
    assert_eq!(
        v["results"],
        json!([{"index":2,"relevance_score":0.875},{"index":0,"relevance_score":0.25}])
    );
    let invalid = json!({"model":model,"query":"q","documents":[]});
    let err = response(c.post(&url).header("x-api-key", ACCESS).json(&invalid), 400).await;
    assert_eq!(
        err,
        json!({"error":{"message":"empty documents","type":"invalid_request_error","code":400}})
    );
    for req in [c.post(&url), c.post(&url).bearer_auth(ADMIN)] {
        assert_eq!(
            response(req.json(&body), 401).await["error"]["code"],
            "key_required"
        );
    }
}

async fn missing(gw: &Gateway, prefix: &str, code: &str) {
    let v = response(
        client()
            .post(format!("http://{}{prefix}/v1/rerank", gw.addr()))
            .bearer_auth(ACCESS)
            .json(&json!({"model":"missing","query":"q","documents":["a"]})),
        404,
    )
    .await;
    assert_eq!(v["error"]["code"], code);
}

#[tokio::test(flavor = "multi_thread")]
async fn single_and_sole_registered_backend() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), &["alpha"]).await;
    let gw = gateway().await;
    gw.set_backend(Some(ActiveBackend {
        port: reg.published_port("alpha").await.unwrap(),
        alias: "alpha".into(),
        native_messages: false,
        engine: Some(EngineId::LlamaCpp),
    }));
    check(&gw, "", "alpha", "alpha").await;
    missing(&gw, "", "model_not_found").await;
    gw.set_registry(Some(reg.clone()));
    missing(&gw, "", "model_not_found").await;
    check(&gw, "", "alpha-model", "alpha").await;
    gw.shutdown().await;
    reg.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn published_backends() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), &["alpha", "beta"]).await;
    let gw = gateway().await;
    gw.set_registry(Some(reg.clone()));
    check(&gw, "", "beta-model", "beta").await;
    check(&gw, "/i/alpha", "beta", "alpha").await;
    missing(&gw, "", "model_not_found").await;
    missing(&gw, "/i/missing", "instance_unknown").await;

    let queue = reg.queue_handle("beta").await.unwrap();
    let mut partial = client()
        .post(format!("http://{}/v1/rerank?hold=1", gw.addr()))
        .bearer_auth(ACCESS)
        .json(&json!({"model":"beta","query":"q","documents":["a"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status().as_u16(), 200);
    assert_eq!(partial.chunk().await.unwrap().unwrap().as_ref(), b"{");
    assert_eq!(queue.snapshot().in_flight, 1);
    drop(partial);
    tokio::time::timeout(Duration::from_secs(5), async {
        while queue.snapshot().in_flight != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("disconnect releases the rerank queue slot");

    reg.stop("alpha").await.unwrap();
    let stopped = response(
        client()
            .post(format!("http://{}/v1/rerank", gw.addr()))
            .bearer_auth(ACCESS)
            .json(&json!({"model":"alpha","query":"q","documents":["a"]})),
        503,
    )
    .await;
    assert_eq!(stopped["error"]["code"], "instance_not_running");
    check(&gw, "", "beta", "beta").await;
    gw.shutdown().await;
    reg.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_discovery_tracks_only_the_current_publication() {
    discovery(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_discovery_tracks_only_the_current_publication() {
    discovery(true).await;
}

struct Catalog;

use plinth_engines::autoload::ApiModel;
use plinth_engines::manage::{BoxFut, LibraryModel, LoadOutcome, LoadRequest, ManageError, Management};

impl Management for Catalog {
    fn list_models(&self) -> BoxFut<'_, Result<Vec<LibraryModel>, ManageError>> {
        unreachable!()
    }
    fn load(&self, _: LoadRequest) -> BoxFut<'_, Result<LoadOutcome, ManageError>> {
        panic!("rerank must not load a model")
    }
    fn stop(&self) -> BoxFut<'_, Result<(), ManageError>> {
        unreachable!()
    }
    fn load_state(&self) -> Value {
        Value::Null
    }
    fn api_models(&self, _: bool, _: bool) -> BoxFut<'_, Vec<ApiModel>> {
        Box::pin(async {
            vec![ApiModel {
                id: "catalog-only".into(),
                model: "available.gguf".into(),
                loaded: false,
            }]
        })
    }
}

async fn discovery(managed: bool) {
    use axum::{
        body::Bytes,
        routing::{get, post},
        Router,
    };
    use std::sync::Mutex;

    let json_reply = |v: Value| ([("content-type", "application/json")], v.to_string());
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let advertised = Arc::new(Mutex::new("bge-reranker"));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Router::new()
        .route(
            "/v1/models",
            get({
                let calls = calls.clone();
                let advertised = advertised.clone();
                let started = started.clone();
                let release = release.clone();
                move || async move {
                    let id = *advertised.lock().unwrap();
                    calls.lock().unwrap().push(format!("GET {id}"));
                    if id == "late" {
                        started.notify_one();
                        release.notified().await;
                    }
                    json_reply(json!({"object":"list","data":[{"id":id,"object":"model"},{"id":"offline","loaded":false}]}))
                }
            }),
        )
        .route(
            "/v1/rerank",
            post({
                let calls = calls.clone();
                move |headers: axum::http::HeaderMap, raw: Bytes| async move {
                    let body: Value = serde_json::from_slice(&raw).unwrap();
                    assert!(!headers.contains_key("authorization"));
                    calls
                        .lock()
                        .unwrap()
                        .push(format!("POST {}", body["model"].as_str().unwrap()));
                    json_reply(body)
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let gw = gateway().await;
    if managed {
        gw.set_management(Some(Arc::new(Catalog)));
    }
    let attach = || {
        gw.set_backend(Some(ActiveBackend {
            port,
            alias: "model".into(),
            native_messages: false,
            engine: None,
        }))
    };
    attach();
    let c = client();
    let list = || {
        c.get(format!("http://{}/v1/models", gw.addr()))
            .bearer_auth(ACCESS)
    };
    let post = |id: &str| {
        c.post(format!("http://{}/v1/rerank", gw.addr()))
            .bearer_auth(ACCESS)
            .json(&json!({"model":id,"query":"q","documents":["two","one"]}))
    };
    let models = response(list(), 200).await;
    let id = models["data"][0]["id"].as_str().unwrap();
    assert_eq!(id, "bge-reranker");
    if managed {
        assert_eq!(models["data"][0]["loaded"], true);
        assert_eq!(models["data"][2]["id"], "catalog-only");
        assert_eq!(models["data"][2]["loaded"], false);
        assert_eq!(
            response(post("catalog-only"), 404).await["error"]["code"],
            "model_not_found"
        );
    }
    let first = post(id).send().await.unwrap();
    eprintln!(
        "managed={managed} alias=model discovered={id} status={} backend={:?}",
        first.status(),
        calls.lock().unwrap()
    );
    assert_eq!(first.status().as_u16(), 200);
    assert_eq!(
        first.json::<Value>().await.unwrap(),
        json!({"model":id,"query":"q","documents":["two","one"]})
    );
    assert_eq!(
        response(post("other"), 404).await["error"]["code"],
        "model_not_found"
    );
    assert_eq!(response(post("model"), 200).await["model"], "model");

    assert_eq!(
        response(post("offline"), 404).await["error"]["code"],
        "model_not_found"
    );
    // Hold a discovery request across replacement. Its late response belongs to the old publication.
    *advertised.lock().unwrap() = "late";
    let pending = tokio::spawn(list().send());
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    // Even an untagged replacement on exactly the same port and alias starts undiscovered.
    attach();
    assert_eq!(
        response(post(id), 404).await["error"]["code"],
        "model_not_found"
    );
    release.notify_one();
    let late = pending
        .await
        .unwrap()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(late["data"][0]["id"], "late");
    assert_eq!(
        response(post("late"), 404).await["error"]["code"],
        "model_not_found"
    );
    *advertised.lock().unwrap() = "second";
    assert_eq!(response(list(), 200).await["data"][0]["id"], "second");
    assert_eq!(response(post("second"), 200).await["model"], "second");
    *advertised.lock().unwrap() = "third";
    assert_eq!(response(list(), 200).await["data"][0]["id"], "third");
    assert_eq!(
        response(post("second"), 404).await["error"]["code"],
        "model_not_found"
    );
    assert_eq!(response(post("third"), 200).await["model"], "third");

    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), &["alpha"]).await;
    gw.set_registry(Some(reg.clone()));
    assert_eq!(
        response(post("third"), 404).await["error"]["code"],
        "model_not_found"
    );
    eprintln!("standalone calls={:?}", calls.lock().unwrap());
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "GET bge-reranker",
            "POST bge-reranker",
            "POST model",
            "GET late",
            "GET second",
            "POST second",
            "GET third",
            "POST third"
        ]
    );
    gw.shutdown().await;
    reg.shutdown().await;
    server.abort();
}
