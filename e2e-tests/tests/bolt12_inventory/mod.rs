// This file is Copyright its original authors, visible in version control
// history.
//
// This file is licensed under the Apache License, Version 2.0 <LICENSE-APACHE
// or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// You may not use this file except in accordance with one or both of these
// licenses.

use std::time::{Duration, Instant};

use e2e_tests::{setup_funded_channel, wait_for_event, LdkServerHandle, TestBitcoind};
use ldk_server_client::client::{EventStream, LdkServerClient};
use ldk_server_client::error::LdkServerErrorCode::InvalidRequestError;
use ldk_server_grpc::api::{
	unified_send_response::PaymentResult, AbandonBolt12InvoiceRequest, Bolt12FetchInvoiceRequest,
	Bolt12FindRouteRequest, Bolt12PayInvoiceRequest, Bolt12ReceiveRequest,
	GetFinancialInventoryRequest, GetFinancialInventoryResponse, PaymentDeltaRequest,
	UnifiedSendRequest,
};
use ldk_server_grpc::events::event_envelope::Event;

async fn fetch_routable_invoice(
	payer: &LdkServerClient, events: &mut EventStream, offer: &str, amount_msat: u64,
) -> String {
	let payment_id = payer
		.bolt12_fetch_invoice(Bolt12FetchInvoiceRequest {
			offer: offer.to_owned(),
			amount_msat: Some(amount_msat),
			..Default::default()
		})
		.await
		.unwrap()
		.payment_id;
	wait_for_event(events, |e| {
		matches!(e, Event::Bolt12InvoiceReceived(i) if i.payment_id == payment_id && i.amount_msat == amount_msat)
	})
	.await;
	let route = payer
		.bolt12_find_route(Bolt12FindRouteRequest {
			payment_id: payment_id.clone(),
			route_parameters: None,
		})
		.await
		.unwrap();
	assert!(route.route_found);
	payment_id
}

async fn inventory(
	client: &LdkServerClient, payment_delta: Option<PaymentDeltaRequest>,
) -> GetFinancialInventoryResponse {
	let start = Instant::now();
	loop {
		let snapshot = client
			.get_financial_inventory(GetFinancialInventoryRequest {
				payment_delta: payment_delta.clone(),
			})
			.await
			.unwrap();
		if snapshot.atomic && snapshot.gaps.is_empty() {
			return snapshot;
		}
		// In-flight channel updates can contend with the coordinated snapshot.
		assert!(start.elapsed() < Duration::from_secs(10), "Inventory gaps: {:?}", snapshot.gaps);
		tokio::time::sleep(Duration::from_millis(100)).await;
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn manual_bolt12_decisions_and_financial_inventory() {
	let bitcoind = TestBitcoind::new();
	let sender = LdkServerHandle::start(&bitcoind).await;
	let receiver = LdkServerHandle::start(&bitcoind).await;
	setup_funded_channel(&bitcoind, &sender, &receiver, 100_000).await;
	let payer = sender.client();
	let mut events = payer.subscribe_payment_events().await.unwrap();
	let offer = receiver
		.client()
		.bolt12_receive(Bolt12ReceiveRequest {
			description: "manual payment".to_owned(),
			..Default::default()
		})
		.await
		.unwrap()
		.offer;

	// Issue both requests for the same offer and amount. Only the UnifiedSend ID may settle.
	let mut unified_events = payer.subscribe_payment_events().await.unwrap();
	let (abandoned, unified) = tokio::join!(
		fetch_routable_invoice(payer, &mut events, &offer, 31_000),
		payer.unified_send(UnifiedSendRequest {
			uri: offer.clone(),
			amount_msat: Some(31_000),
			route_parameters: None,
		})
	);
	let Some(PaymentResult::Bolt12PaymentId(authorized)) = unified.unwrap().payment_result else {
		panic!("Expected UnifiedSend to select BOLT12");
	};
	assert_ne!(authorized, abandoned);
	let event = wait_for_event(&mut unified_events, |e| match e {
		Event::PaymentSuccessful(p) => p.payment_id == authorized || p.payment_id == abandoned,
		Event::Bolt12InvoiceReceived(i) => i.payment_id == authorized,
		_ => false,
	})
	.await;
	assert!(matches!(event.event, Some(Event::PaymentSuccessful(p)) if p.payment_id == authorized));
	payer
		.abandon_bolt12_invoice(AbandonBolt12InvoiceRequest { payment_id: abandoned.clone() })
		.await
		.unwrap();
	let error = payer
		.bolt12_pay_invoice(Bolt12PayInvoiceRequest { payment_id: abandoned })
		.await
		.unwrap_err();
	assert_eq!(error.error_code, InvalidRequestError);

	let amount_msat = 72_000;
	let paid = fetch_routable_invoice(payer, &mut events, &offer, amount_msat).await;
	let full = inventory(payer, None).await;
	assert!(full.payment_delta.is_none());
	assert_eq!(full.channels.len(), 1);
	assert!(full.channels[0].accounting_balance_msat.is_some());
	let pending = full.payments.iter().find(|p| p.payment_id == paid).unwrap();
	assert_eq!(pending.status, "pending");

	let head = inventory(payer, Some(PaymentDeltaRequest { page_budget: 1, ..Default::default() }))
		.await
		.payment_delta
		.unwrap()
		.head
		.expect("a durable history with a pending payment has a head");
	let sent = payer
		.bolt12_pay_invoice(Bolt12PayInvoiceRequest { payment_id: paid.clone() })
		.await
		.unwrap();
	assert_eq!(sent.payment_id, paid);
	wait_for_event(
		&mut events,
		|e| matches!(e, Event::PaymentSuccessful(p) if p.payment_id == paid),
	)
	.await;

	let delta = inventory(
		payer,
		Some(PaymentDeltaRequest {
			since: Some(head.clone()),
			reread: vec![paid.clone()],
			page_budget: 1,
			..Default::default()
		}),
	)
	.await;
	let metadata = delta.payment_delta.unwrap();
	assert!(metadata.since_found);
	assert_eq!(metadata.since, Some(head));
	assert!(metadata.missing.is_empty());
	let settled = delta.payments.iter().find(|p| p.payment_id == paid).unwrap();
	assert_eq!(settled.status, "succeeded");
	assert_eq!(settled.amount_msat, Some(amount_msat));
}
