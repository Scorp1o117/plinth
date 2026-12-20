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
