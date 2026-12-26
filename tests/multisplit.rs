//! Мультирасчёты: сделка, выплаты и карты получателей на мок-сервере.
//! Тела ответов — из примеров протоколов банка.

use serde_json::{json, Map, Value};
use std::time::Duration;
use tinkoff_acquiring::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TK: &str = "TerminalKeyE2C";
const PASSWORD: &str = "secret";

fn client(server: &MockServer) -> Client {
    Client::builder(TK, PASSWORD)
        .base_url(server.uri())
        .retry(RetryPolicy::new(
            2,
            Duration::from_millis(1),
            Duration::from_millis(5),
        ))
        .build()
        .unwrap()
}

async fn answer(server: &MockServer, at: &str, body: Value) {
    Mock::given(method("POST"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn bodies(server: &MockServer) -> Vec<Map<String, Value>> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

fn signed(body: &Map<String, Value>) -> bool {
    body["Token"] == token::sign(PASSWORD, body)
}

#[tokio::test]
async fn deal_fields_are_sent_at_the_root_and_signed() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/v2/Init",
        json!({"Success": true, "ErrorCode": "0", "Status": "NEW", "PaymentId": "1",
               "OrderId": "o", "Amount": 100_000, "PaymentURL": "https://pay.tbank.ru/new/x"}),
    )
    .await;
    let c = client(&server);
    c.init(
        &Init::new(100_000, "deal-1")
            .payment_recipient_id("+79998887766")
            .level_of_confidence(LevelOfConfidence::Moderate)
            .new_deal(),
    )
    .await
    .unwrap();
    c.init(
        &Init::new(100_000, "deal-2")
            .payment_recipient_id("+79998887766")
            .new_deal()
            .in_deal("91954170"),
    )
    .await
    .unwrap();

    let sent = bodies(&server).await;
    assert_eq!(sent[0]["CreateDealWithType"], "NN");
    assert_eq!(sent[0]["PaymentRecipientId"], "+79998887766");
    assert_eq!(sent[0]["LevelOfConfidence"], "moderate");
    assert!(!sent[0].contains_key("DealId"));
    assert_eq!(sent[1]["DealId"], "91954170");
    assert!(!sent[1].contains_key("CreateDealWithType"));
    assert!(sent.iter().all(signed));
}

#[tokio::test]
async fn ordinary_init_has_no_deal_fields() {
    let body = serde_json::to_value(Init::new(100, "o")).unwrap();
    for key in [
        "DealId",
        "CreateDealWithType",
        "PaymentRecipientId",
        "LevelOfConfidence",
    ] {
        assert!(body.get(key).is_none(), "{key}");
    }
}

#[test]
fn deal_ids_and_recipients_are_checked_locally() {
    let bad = |init: Init| init.validate().is_err();
    assert!(bad(Init::new(100, "o").in_deal("order-guid")));
    assert!(bad(Init::new(100, "o").in_deal("")));
    assert!(bad(
        Init::new(100, "o").payment_recipient_id("12345678901234567")
    ));
    assert!(bad(Init::new(100, "o").payment_recipient_id("  ")));
    assert!(CloseSpDeal::new("deal").validate().is_err());
    assert!(CancelPayout::new("1", "deal").validate().is_err());
    assert!(CloseSpDeal::new("91954170").validate().is_ok());
}

#[tokio::test]
async fn deal_opens_and_closes() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/v2/createSpDeal",
        json!({"Success": true, "ErrorCode": "0", "TerminalKey": TK, "SpAccumulationId": 91954170}),
    )
    .await;
    answer(
        &server,
        "/v2/closeSpDeal",
        json!({"Success": true, "ErrorCode": "0", "TerminalKey": TK}),
    )
    .await;
    let c = client(&server);
    let deal = c.create_sp_deal(&CreateSpDeal::new()).await.unwrap();
    assert_eq!(deal.sp_accumulation_id, "91954170");
    let closed = c
        .close_sp_deal(&CloseSpDeal::new(&deal.sp_accumulation_id))
        .await
        .unwrap();
    assert_eq!(closed.platform_reward, None);
    let sent = bodies(&server).await;
    assert_eq!(sent[0]["SpDealType"], "NN");
    assert_eq!(sent[1]["SpAccumulationId"], "91954170");
    assert!(sent.iter().all(signed));
}

#[tokio::test]
async fn payout_by_phone_uses_the_protocol_answer() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/e2c/v2/Init",
        json!({"TerminalKey": TK, "OrderId": "p-1", "PaymentId": "4443333222211",
               "Amount": "10000", "Success": "true", "Status": "COMPLITING",
               "ErrorCode": "0", "MaskedFio": "Иван И."}),
    )
    .await;
    let r = client(&server)
        .init_payout(
            &InitPayout::to_phone(10_000, "p-1", "9043456", "79998887766", "100000000004")
                .payment_recipient_id("79066589133")
                .final_payout(true),
        )
        .await
        .unwrap();
    assert_eq!(r.status, PayoutStatus::Completing);
    assert!(!r.status.is_final());
    assert_eq!(r.amount, Some(10_000));
    assert_eq!(r.masked_fio.as_deref(), Some("Иван И."));

    let sent = &bodies(&server).await[0];
    assert_eq!(sent["Phone"], "79998887766");
    assert_eq!(sent["SbpMemberId"], "100000000004");
    assert_eq!(sent["DealId"], "9043456");
    assert_eq!(sent["FinalPayout"], true);
    assert!(!sent.contains_key("CardId") && !sent.contains_key("PartnerId"));
    assert!(signed(sent));
}

#[tokio::test]
async fn payout_to_card_is_checked_and_then_paid() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/e2c/v2/Init",
        json!({"Success": true, "ErrorCode": "0", "TerminalKey": TK, "Status": "CHECKED",
               "PaymentId": "2353039", "OrderId": "p-2", "Amount": 100_000}),
    )
    .await;
    answer(
        &server,
        "/e2c/v2/Payment",
        json!({"Success": "true", "ErrorCode": "0", "TerminalKey": TK, "Status": "COMPLETED",
               "Payment_Id": "2353039", "OrderId": "p-2"}),
    )
    .await;
    let c = client(&server);
    let checked = c
        .init_payout(&InitPayout::to_card(
            100_000,
            "p-2",
            "112233",
            "11111",
            "+79991234567",
        ))
        .await
        .unwrap();
    assert_eq!(checked.status, PayoutStatus::Checked);
    let paid = c
        .pay_payout(&PayPayout::new(&checked.payment_id))
        .await
        .unwrap();
    assert_eq!(paid.payment_id, "2353039");
    assert!(paid.status.is_final());
}

#[tokio::test]
async fn payouts_are_never_repeated_but_their_state_is() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let c = client(&server);
    let payout = InitPayout::to_partner(1_751, "p", "112233", "523456");
    assert!(c.init_payout(&payout).await.unwrap_err().is_transient());
    assert!(c.pay_payout(&PayPayout::new("1")).await.is_err());
    assert!(c.create_sp_deal(&CreateSpDeal::new()).await.is_err());
    assert!(c.close_sp_deal(&CloseSpDeal::new("1")).await.is_err());
    assert!(c.cancel_payout(&CancelPayout::new("1", "2")).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 5);
    assert!(c.get_payout_state(&GetPayoutState::new("1")).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 8);
}

#[test]
fn payout_needs_exactly_one_way_and_a_valid_amount() {
    let ok = |p: &InitPayout| p.validate().is_ok();
    let phone =
        |amount, phone: &str, bank: &str| InitPayout::to_phone(amount, "p", "1", phone, bank);
    assert!(ok(&phone(1_000, "79998887766", "100000000004")));
    assert!(!ok(&phone(999, "79998887766", "100000000004")));
    assert!(!ok(&phone(1_000, "+79998887766", "100000000004")));
    assert!(!ok(&phone(1_000, "79998887766", "")));

    let mut two_ways = InitPayout::to_partner(100, "p", "1", "523456");
    assert!(ok(&two_ways));
    two_ways.card_id = Some("1".into());
    assert!(!ok(&two_ways));

    let mut card = InitPayout::to_card(100, "p", "1", "11111", "+79991234567");
    assert!(ok(&card));
    card.payment_recipient_id = None;
    assert!(!ok(&card));
    assert!(!ok(&InitPayout::to_partner(99, "p", "1", "523456")));
    assert!(!ok(&InitPayout::to_partner(
        100,
        "p",
        "our-order",
        "523456"
    )));
}

#[tokio::test]
async fn partner_payout_can_be_cancelled() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/e2c/v2/CancelPayment",
        json!({"Success": true, "ErrorCode": "0", "TerminalKey": TK, "Status": "CREDIT_CANCELED",
               "PaymentId": "4713907670", "OrderId": "2124144154"}),
    )
    .await;
    let r = client(&server)
        .cancel_payout(&CancelPayout::new("4713907670", "112233"))
        .await
        .unwrap();
    assert_eq!(r.status, PayoutStatus::CreditCanceled);
}

#[tokio::test]
async fn sbp_banks_are_listed() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/a2c/sbp/GetSbpMembers",
        json!({"Success": true, "ErrorCode": "0", "Members": [
            {"MemberId": "100000000004", "MemberName": "T-Bank", "MemberNameRus": "Т-Банк"},
            {"MemberId": 100000000111u64, "MemberNameRus": "Сбербанк"}]}),
    )
    .await;
    let banks = client(&server)
        .get_sbp_members(&GetSbpMembers::new())
        .await
        .unwrap()
        .members;
    assert_eq!(banks[0].member_name_rus, "Т-Банк");
    assert_eq!(banks[1].member_id, "100000000111");
    let sent = &bodies(&server).await[0];
    assert_eq!(sent.len(), 2, "только TerminalKey и Token");
    assert!(signed(sent));
}

#[tokio::test]
async fn recipient_cards_live_on_the_payout_terminal() {
    let server = MockServer::start().await;
    answer(
        &server,
        "/e2c/v2/AddCard",
        json!({"Success": "true", "ErrorCode": "0", "TerminalKey": TK, "CustomerKey": "seller-7",
               "PaymentURL": "https://securepay.tinkoff.ru/e2c/x", "RequestKey": "8de92934"}),
    )
    .await;
    answer(
        &server,
        "/e2c/v2/GetCardList",
        json!([{"CardId": "894952", "Pan": "532130******5598", "Status": "A",
                "RebillId": "130802844", "CardType": 0, "ExpDate": "0423"}]),
    )
    .await;
    let c = client(&server);
    let page = c
        .execute(&ForPayouts(AddCard::new("seller-7")))
        .await
        .unwrap();
    assert_eq!(page.request_key, "8de92934");
    let cards = c
        .execute(&ForPayouts(GetCardList::new("seller-7")))
        .await
        .unwrap();
    assert_eq!(cards[0].card_id, "894952");
    let sent = bodies(&server).await;
    assert_eq!(sent[0]["CustomerKey"], "seller-7");
    assert!(sent.iter().all(signed));
}

#[test]
fn payout_errors_keep_the_bank_code() {
    let printed = format!(
        "{:?}",
        InitPayout::to_card_data(100, "p", "1", "SECRET-CARD-DATA", "+79991234567")
    );
    assert!(!printed.contains("SECRET-CARD-DATA"), "{printed}");
}

#[test]
fn notification_gives_the_deal_number() {
    let notify = |mut body: Value| {
        let sign = token::sign(PASSWORD, body.as_object().unwrap());
        body["Token"] = sign.into();
        let v = NotificationVerifier::new(TK, PASSWORD);
        match v.verify(body.to_string().as_bytes()).unwrap() {
            Notification::Payment(p) => p,
            other => panic!("{other:?}"),
        }
    };
    let base = json!({"TerminalKey": TK, "OrderId": "o", "Success": true, "Status": "CONFIRMED",
                      "PaymentId": 10063, "ErrorCode": "0", "Amount": 100_000});
    assert_eq!(notify(base.clone()).deal_id(), None);

    let mut root = base.clone();
    root["SpAccumulationId"] = 91954170.into();
    root["Data"] = json!({"SpAccumulationId": "1"});
    assert_eq!(notify(root).deal_id().as_deref(), Some("91954170"));

    // Подписанное поле важнее неподписанного, как бы оно ни называлось.
    let mut signed = base.clone();
    signed["DealId"] = 91954170.into();
    signed["Data"] = json!({"SpAccumulationId": "1"});
    assert_eq!(notify(signed).deal_id().as_deref(), Some("91954170"));

    let mut text = base.clone();
    text["DATA"] = "Phone=+79991234567|SpAccumulationId=2332112".into();
    let n = notify(text);
    assert_eq!(n.deal_id().as_deref(), Some("2332112"));
    assert_eq!(n.data["Phone"], "+79991234567");

    let mut inside = base;
    inside["DATA"] = r#"{"SpAccumulationId":"2332113"}"#.into();
    assert_eq!(notify(inside).deal_id().as_deref(), Some("2332113"));
}
