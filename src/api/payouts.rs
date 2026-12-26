//! Мультирасчёты: выплаты получателям (`e2c/v2`, протокол A2C_V2 1.4).
//!
//! Выплаты идут через отдельный терминал (его ключ обычно оканчивается на
//! `E2C`), поэтому для них нужен свой [`Client`](crate::Client).
//!
//! * **СБП:** достаточно [`InitPayout`], итог — `COMPLETED` или `REJECTED`.
//! * **Карта и партнёр:** [`InitPayout`] возвращает `CHECKED`, затем деньги
//!   отправляет [`PayPayout`].
//!
//! Банк подписывает выплаты по `Token` или по сертификату (`DigestValue`,
//! `SignatureValue`, `X509SerialNumber`). Библиотека поддерживает `Token`;
//! попросите банк отключить на терминале проверку подписи сертификатом.
//!
//! ```no_run
//! use tinkoff_acquiring::{Client, InitPayout, PayoutStatus};
//!
//! # async fn run() -> tinkoff_acquiring::Result<()> {
//! let payouts = Client::new("TerminalKeyE2C", "password")?;
//! let payout = payouts
//!     .init_payout(
//!         &InitPayout::to_phone(95_000, "payout-42", "9043456", "79998887766", "100000000004")
//!             .payment_recipient_id("+79998887766"),
//!     )
//!     .await?;
//! assert_ne!(payout.status, PayoutStatus::Rejected);
//! # Ok(()) }
//! ```

use crate::api::customers::{
    AddCard, AddCustomer, AttachCard, GetCardList, GetCustomer, RemoveCard, RemoveCustomer,
};
use crate::api::deals::{check_deal_id, check_recipient};
use crate::api::payments::{check_data, check_len};
use crate::enums::{LevelOfConfidence, PayoutStatus};
use crate::request::{Encoding, Request, Signing};
use crate::Amount;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// Минимальная выплата, копейки.
pub const PAYOUT_MIN_AMOUNT: Amount = 100;
/// Минимальная выплата по СБП, копейки.
pub const PAYOUT_SBP_MIN_AMOUNT: Amount = 1_000;

// ---------------------------------------------------------------- Init

/// Создать выплату из сделки (`e2c/v2/Init`).
///
/// Способ выплаты ровно один, поэтому его задаёт конструктор:
/// [`to_phone`](Self::to_phone), [`to_card`](Self::to_card),
/// [`to_card_data`](Self::to_card_data) или [`to_partner`](Self::to_partner).
///
/// Клиент не повторяет этот запрос при таймауте: по протоколу у него нет
/// ключа идемпотентности, и повтор может заплатить дважды.
#[derive(Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct InitPayout {
    /// Сумма в копейках.
    pub amount: Amount,
    /// Идентификатор выплаты в системе площадки.
    pub order_id: String,
    /// Номер сделки, из которой платим.
    pub deal_id: String,
    /// Получатель выплаты, тот же, что в платеже. Обязателен для карты.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_recipient_id: Option<String>,
    /// Карта получателя, привязанная через `ForPayouts<AddCard>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    /// Данные карты, зашифрованные ключом терминала, в Base64 (PCI DSS).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_data: Option<String>,
    /// СБП: телефон получателя, 11 цифр.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    /// СБП: банк получателя из [`GetSbpMembers`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sbp_member_id: Option<String>,
    /// Партнёр, зарегистрированный в банке.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partner_id: Option<String>,
    /// `true` — закрыть сделку после выплаты. Остаток уйдёт площадке, вернуть
    /// деньги покупателю станет нельзя.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_payout: Option<bool>,
    /// Уровень проверки получателя.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_of_confidence: Option<LevelOfConfidence>,
    /// Покупатель, к которому привязать карту.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_key: Option<String>,
    /// IP-адрес запроса.
    #[serde(rename = "IP", skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    /// Дополнительные параметры `DATA`.
    #[serde(rename = "DATA", skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
}

masked_debug!(InitPayout);

impl InitPayout {
    fn base(amount: Amount, order_id: impl Into<String>, deal_id: impl Into<String>) -> Self {
        Self {
            amount,
            order_id: order_id.into(),
            deal_id: deal_id.into(),
            payment_recipient_id: None,
            card_id: None,
            card_data: None,
            phone: None,
            sbp_member_id: None,
            partner_id: None,
            final_payout: None,
            level_of_confidence: None,
            customer_key: None,
            ip: None,
            data: Map::new(),
        }
    }

    /// Выплата по СБП на телефон `phone` в банк `sbp_member_id`.
    pub fn to_phone(
        amount: Amount,
        order_id: impl Into<String>,
        deal_id: impl Into<String>,
        phone: impl Into<String>,
        sbp_member_id: impl Into<String>,
    ) -> Self {
        Self {
            phone: Some(phone.into()),
            sbp_member_id: Some(sbp_member_id.into()),
            ..Self::base(amount, order_id, deal_id)
        }
    }

    /// Выплата на привязанную карту. `recipient` — тот же получатель, что в
    /// платеже.
    pub fn to_card(
        amount: Amount,
        order_id: impl Into<String>,
        deal_id: impl Into<String>,
        card_id: impl Into<String>,
        recipient: impl Into<String>,
    ) -> Self {
        Self {
            card_id: Some(card_id.into()),
            payment_recipient_id: Some(recipient.into()),
            ..Self::base(amount, order_id, deal_id)
        }
    }

    /// Выплата по зашифрованным данным карты (нужен PCI DSS).
    pub fn to_card_data(
        amount: Amount,
        order_id: impl Into<String>,
        deal_id: impl Into<String>,
        card_data: impl Into<String>,
        recipient: impl Into<String>,
    ) -> Self {
        Self {
            card_data: Some(card_data.into()),
            payment_recipient_id: Some(recipient.into()),
            ..Self::base(amount, order_id, deal_id)
        }
    }

    /// Выплата партнёру, зарегистрированному в банке.
    pub fn to_partner(
        amount: Amount,
        order_id: impl Into<String>,
        deal_id: impl Into<String>,
        partner_id: impl Into<String>,
    ) -> Self {
        Self {
            partner_id: Some(partner_id.into()),
            ..Self::base(amount, order_id, deal_id)
        }
    }

    /// Добавить пару в `DATA`.
    #[must_use]
    pub fn data(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }
}

setters!(InitPayout {
    /// Получатель выплаты.
    payment_recipient_id: String,
    /// Закрыть сделку после выплаты.
    final_payout: bool,
    /// Уровень проверки получателя.
    level_of_confidence: LevelOfConfidence,
    /// Покупатель, к которому привязать карту.
    customer_key: String,
    /// IP-адрес запроса.
    ip: String,
});

impl_request!(InitPayout => PayoutResponse, "e2c/v2/Init", {
    fn validate(&self) -> Result<(), String> {
        if self.order_id.is_empty() {
            return Err("OrderId пустой".into());
        }
        check_len("OrderId", &self.order_id, 50)?;
        check_deal_id("DealId", &self.deal_id)?;
        if let Some(id) = &self.payment_recipient_id {
            check_recipient(id)?;
        }
        let ways = [
            self.card_id.is_some(),
            self.card_data.is_some(),
            self.phone.is_some() || self.sbp_member_id.is_some(),
            self.partner_id.is_some(),
        ];
        if ways.iter().filter(|set| **set).count() != 1 {
            return Err("нужен ровно один способ выплаты".into());
        }
        let mut min = PAYOUT_MIN_AMOUNT;
        if self.phone.is_some() || self.sbp_member_id.is_some() {
            min = PAYOUT_SBP_MIN_AMOUNT;
            let phone = self.phone.as_deref().unwrap_or_default();
            if phone.len() != 11 || !phone.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Phone: нужно 11 цифр, например 79998887766".into());
            }
            if self.sbp_member_id.as_deref().unwrap_or_default().is_empty() {
                return Err("SbpMemberId пустой".into());
            }
        } else if self.partner_id.is_none() && self.payment_recipient_id.is_none() {
            return Err("для выплаты на карту нужен PaymentRecipientId".into());
        }
        if self.amount < min {
            return Err(format!("Amount: {} коп., минимум {min}", self.amount));
        }
        check_data(&self.data)
    }
});

response! {
    /// Ответ методов выплаты: `Init`, `Payment`, `GetState`, `CancelPayment`.
    pub struct PayoutResponse {
        /// Идентификатор терминала.
        #[serde(default)]
        pub terminal_key: String,
        /// Идентификатор выплаты в системе площадки.
        #[serde(default, deserialize_with = "crate::de::string")]
        pub order_id: String,
        /// Статус выплаты.
        pub status: PayoutStatus,
        /// Идентификатор выплаты в банке. В примерах банка встречается и
        /// `Payment_Id`.
        #[serde(default, alias = "Payment_Id", deserialize_with = "crate::de::string")]
        pub payment_id: String,
        /// Сумма в копейках.
        #[serde(default, deserialize_with = "crate::de::opt_u64")]
        pub amount: Option<Amount>,
        /// Карта получателя.
        #[serde(default, deserialize_with = "crate::de::opt_string")]
        pub card_id: Option<String>,
        /// СБП: имя получателя, скрытое банком («Иван И.»).
        #[serde(default, deserialize_with = "crate::de::opt_string")]
        pub masked_fio: Option<String>,
    }
}

// ---------------------------------------------------------------- Payment

/// Отправить деньги по проверенной выплате на карту или партнёру
/// (`e2c/v2/Payment`). Для СБП не нужен.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct PayPayout {
    /// Идентификатор выплаты в банке из ответа [`InitPayout`].
    pub payment_id: String,
}

impl PayPayout {
    /// Провести выплату `payment_id`.
    pub fn new(payment_id: impl Into<String>) -> Self {
        Self {
            payment_id: payment_id.into(),
        }
    }
}

impl_request!(PayPayout => PayoutResponse, "e2c/v2/Payment");

// ---------------------------------------------------------------- GetState

/// Статус выплаты (`e2c/v2/GetState`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct GetPayoutState {
    /// Идентификатор выплаты в банке.
    pub payment_id: String,
    /// IP-адрес запроса.
    #[serde(rename = "IP", skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
}

impl GetPayoutState {
    /// Статус выплаты `payment_id`.
    pub fn new(payment_id: impl Into<String>) -> Self {
        Self {
            payment_id: payment_id.into(),
            ip: None,
        }
    }
}

setters!(GetPayoutState {
    /// IP-адрес запроса.
    ip: String,
});

impl_request!(GetPayoutState => PayoutResponse, "e2c/v2/GetState", {
    fn retry_safe(&self) -> bool { true }
});

// ---------------------------------------------------------------- CancelPayment

/// Отменить успешную выплату партнёру, пока сделка открыта
/// (`e2c/v2/CancelPayment`). Выплату на карту и по СБП отменить нельзя.
///
/// Статус `COMPLETED` в ответе означает, что отмена не прошла.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct CancelPayout {
    /// Идентификатор выплаты в банке.
    pub payment_id: String,
    /// Номер сделки.
    pub deal_id: String,
}

impl CancelPayout {
    /// Отменить выплату `payment_id` в сделке `deal_id`.
    pub fn new(payment_id: impl Into<String>, deal_id: impl Into<String>) -> Self {
        Self {
            payment_id: payment_id.into(),
            deal_id: deal_id.into(),
        }
    }
}

impl_request!(CancelPayout => PayoutResponse, "e2c/v2/CancelPayment", {
    fn validate(&self) -> Result<(), String> {
        check_deal_id("DealId", &self.deal_id)
    }
});

// ---------------------------------------------------------------- GetSbpMembers

/// Банки СБП для выплат (`a2c/sbp/GetSbpMembers`).
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[non_exhaustive]
pub struct GetSbpMembers {}

impl GetSbpMembers {
    /// Список банков.
    pub fn new() -> Self {
        Self {}
    }
}

impl_request!(GetSbpMembers => GetSbpMembersResponse, "a2c/sbp/GetSbpMembers", {
    fn retry_safe(&self) -> bool { true }
});

response! {
    /// Ответ `GetSbpMembers`.
    pub struct GetSbpMembersResponse {
        /// Банки.
        #[serde(default)]
        pub members: Vec<SbpMember>,
    }
}

/// Банк, участвующий в СБП.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct SbpMember {
    /// Код банка, его передают в [`InitPayout::to_phone`].
    #[serde(deserialize_with = "crate::de::string")]
    pub member_id: String,
    /// Название.
    #[serde(default, deserialize_with = "crate::de::opt_string")]
    pub member_name: Option<String>,
    /// Название на русском.
    #[serde(default, deserialize_with = "crate::de::string")]
    pub member_name_rus: String,
}

// ---------------------------------------------------------------- Карты получателей

mod sealed {
    pub trait Sealed {}
}

/// Запросы, у которых есть копия на терминале выплат, см. [`ForPayouts`].
pub trait PayoutTerminalRequest: Request + sealed::Sealed {}

macro_rules! payout_terminal_requests {
    ($($req:ty),* $(,)?) => {
        $(
            impl sealed::Sealed for $req {}
            impl PayoutTerminalRequest for $req {}
        )*
    };
}
payout_terminal_requests!(
    AddCustomer,
    GetCustomer,
    RemoveCustomer,
    AddCard,
    AttachCard,
    GetCardList,
    RemoveCard,
);

/// Тот же запрос о получателе или его карте, но на терминале выплат:
/// `e2c/v2/AddCard` вместо `v2/AddCard`.
///
/// ```no_run
/// use tinkoff_acquiring::{AddCard, AddCustomer, Client, ForPayouts};
///
/// # async fn run(payouts: Client) -> tinkoff_acquiring::Result<()> {
/// payouts.execute(&ForPayouts(AddCustomer::new("seller-7"))).await?;
/// let page = payouts.execute(&ForPayouts(AddCard::new("seller-7"))).await?;
/// println!("Отправьте получателя на {:?}", page.payment_url);
/// # Ok(()) }
/// ```
#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
pub struct ForPayouts<R>(pub R);

impl<R: PayoutTerminalRequest> Request for ForPayouts<R> {
    type Response = R::Response;
    const PATH: &'static str = R::PATH;
    const ENCODING: Encoding = R::ENCODING;
    const SIGNING: Signing = R::SIGNING;

    fn path(&self, terminal_key: &str) -> Cow<'static, str> {
        Cow::Owned(format!("e2c/{}", self.0.path(terminal_key)))
    }

    fn retry_safe(&self) -> bool {
        self.0.retry_safe()
    }

    fn validate(&self) -> Result<(), String> {
        self.0.validate()
    }
}
