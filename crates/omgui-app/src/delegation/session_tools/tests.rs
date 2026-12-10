use super::*;

#[tokio::test]
async fn wait_rechecks_state_when_notified_and_times_out_with_the_current_states() {
    for completes in [false, true] {
        let (send, mut requests) = mpsc::channel(1);
        let timeout_ms = if completes { 1_000 } else { 0 };
        let waiting = tokio::spawn(wait(send, "parent".into(), WaitArgs { ids: vec!["child".into()], timeout_ms }));
        let events = watch::Sender::default();
        let request = requests.recv().await.unwrap();
        assert!(matches!(&request.operation, super::super::Operation::Session(Operation::Wait(ids)) if ids == &["child"]));
        request.reply(Reply::Session(Ok(Answer::Wait(vec![working("child")], events.subscribe()))));
        if completes {
            events.send(()).unwrap();
            let request = requests.recv().await.unwrap();
            request.reply(Reply::Session(Ok(Answer::Wait(vec![json!({"id":"child","status":"done"})], events.subscribe()))));
        }
        let output = waiting.await.unwrap();
        let value: Json = serde_json::from_str(&output.joined_text()).unwrap();
        assert_eq!(value["timed_out"], !completes);
        assert_eq!(value["sessions"][0]["status"], if completes { "done" } else { "working" });
    }
}
